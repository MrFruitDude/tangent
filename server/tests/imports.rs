//! Imports (IMP-09 … IMP-20): every source runs against recorded API responses
//! (tests/fixtures/import/<source>/) served by a local stand-in server; nothing calls out.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use http_body_util::BodyExt;
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex};
use tangent_server::imports::{self, Options};
use tangent_server::store::{Mutation, read_row};
use tangent_server::{Store, router_with, schema, seed};
use tower::ServiceExt;

#[path = "shared/alone.rs"]
mod alone;

const NOW: &str = "2026-12-01T12:00:00.000Z";

fn fixture_dir(source: &str) -> String {
    format!("{}/tests/fixtures/import/{source}", env!("CARGO_MANIFEST_DIR"))
}

/// A recorded source API: routes.json maps requests to fixture files. `{BASE}` in a fixture
/// becomes the stand-in's own address. Every request is kept for assertions.
struct Recorded {
    base: String,
    seen: Arc<Mutex<Vec<String>>>,
}

async fn recorded(source: &str) -> Recorded {
    recorded_with(source, |_, _| {}).await
}

async fn recorded_with(source: &str, edit: fn(&str, &mut Value)) -> Recorded {
    let source_is_linear = source.starts_with("linear");
    let dir = fixture_dir(source);
    let routes: Vec<Value> = serde_json::from_slice(&std::fs::read(format!("{dir}/routes.json")).unwrap()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(vec![]));
    let (b, s) = (base.clone(), seen.clone());
    let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
        let (routes, dir, base, seen) = (routes.clone(), dir.clone(), b.clone(), s.clone());
        async move {
            let query = uri.query().unwrap_or("").to_string();
            let body = String::from_utf8_lossy(&body).to_string();
            let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            seen.lock().unwrap().push(format!("{method} {}?{query} auth={auth}", uri.path()));
            for r in &routes {
                if r["method"] != method.as_str() || r["path"] != uri.path() {
                    continue;
                }
                if let Some(mtch) = r["match"].as_str()
                    && !query.contains(mtch)
                    && !body.contains(mtch)
                {
                    continue;
                }
                // A second string the request must carry too (one team's or one page's answer).
                if let Some(also) = r["match_also"].as_str()
                    && !query.contains(also)
                    && !body.contains(also)
                {
                    continue;
                }
                if let Some(a) = r["auth"].as_str()
                    && !auth.starts_with(a)
                {
                    return (StatusCode::UNAUTHORIZED, "bad credentials").into_response();
                }
                if let Some((k, v)) = r["header"].as_str().and_then(|h| h.split_once(": "))
                    && headers.get(k).and_then(|x| x.to_str().ok()) != Some(v)
                {
                    return (StatusCode::UNAUTHORIZED, "bad token").into_response();
                }
                let bytes = std::fs::read(format!("{dir}/{}", r["file"].as_str().unwrap())).unwrap();
                let ct = r["content_type"].as_str().unwrap_or("application/json").to_string();
                let bytes = if ct == "application/json" {
                    let text = String::from_utf8(bytes).unwrap().replace("{BASE}", &base);
                    if source_is_linear {
                        let mut data = serde_json::from_str(&text).unwrap();
                        edit(r["file"].as_str().unwrap(), &mut data);
                        serde_json::to_vec(&data).unwrap()
                    } else { text.into_bytes() }
                } else { bytes };
                return Response::builder().header("content-type", ct).body(Body::from(bytes)).unwrap();
            }
            (StatusCode::NOT_FOUND, format!("no recorded response for {method} {}", uri.path())).into_response()
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Recorded { base, seen }
}

struct App {
    store: Arc<Store>,
    router: Router,
    admin: String,
    admin_token: String,
    member: String,
    member_token: String,
    cleo: String,
    _files: tempdir::Dir,
}

mod tempdir {
    pub struct Dir(pub std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    pub fn new() -> Dir {
        let p = std::env::temp_dir().join(format!("tangent-import-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        Dir(p)
    }
}

fn mm(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

/// A workspace: Ada (owner, ada@example.com), Max (member), Cleo (member, not in any team),
/// team CORE with one issue. Files go to a temporary folder.
fn app() -> App {
    let store = Store::open_memory().unwrap();
    let files = tempdir::new();
    store.set_files_dir(Some(files.0.clone()));
    store.set_now(Some(tangent_server::time::parse_ts(NOW).unwrap()));
    // The recorded sources run on loopback: these tests are an operator who allows that.
    store.set_allow_private_outbound(true);
    let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123456").unwrap();
    tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
    let member = store.create_user("Max Member", Some("max@example.com"), "#654321").unwrap();
    tangent_server::auth::set_role(&store, &member, "member").unwrap();
    let cleo = store.create_user("Cleo Coder", Some("cleo@example.com"), "#999999").unwrap();
    tangent_server::auth::set_role(&store, &cleo, "member").unwrap();
    let (team, _) = seed::create_team(&store, &admin, "CORE", "Core", "#000").unwrap();
    store.mutate(&admin, None, &[mm("issues", "core-1", "create", json!({"team_id": team, "title": "Existing work"}))]).unwrap();
    let admin_token = store.create_token(&admin, "test").unwrap();
    let member_token = store.create_token(&member, "test").unwrap();
    let store = Arc::new(store);
    let router = router_with(store.clone(), tangent_server::compat::Config::new("http://tangent.test"));
    App { store, router, admin, admin_token, member, member_token, cleo, _files: files }
}

impl App {
    async fn call(&self, method: &str, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path).header("authorization", format!("Bearer {token}"));
        if body.is_some() {
            req = req.header("content-type", "application/json");
        }
        let res = self.router.clone().oneshot(req.body(body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty)).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn q(&self, sql: &str) -> Vec<Vec<Value>> {
        self.store.with_conn(|c| {
            let mut s = c.prepare(sql).unwrap();
            let n = s.column_count();
            let rows = s
                .query_map([], |r| {
                    Ok((0..n)
                        .map(|i| match r.get_ref(i).unwrap() {
                            rusqlite::types::ValueRef::Null => Value::Null,
                            rusqlite::types::ValueRef::Integer(v) => json!(v),
                            rusqlite::types::ValueRef::Real(v) => json!(v),
                            rusqlite::types::ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                            rusqlite::types::ValueRef::Blob(_) => Value::Null,
                        })
                        .collect())
                })
                .unwrap();
            rows.map(Result::unwrap).collect()
        })
    }

    fn one(&self, sql: &str) -> Value {
        self.q(sql).first().and_then(|r| r.first().cloned()).unwrap_or(Value::Null)
    }

    /// The imported issue with this title, as the store has it.
    fn issue(&self, title: &str) -> Value {
        let id = self.one(&format!("SELECT id FROM issues WHERE title = '{}'", title.replace('\'', "''")));
        let id = id.as_str().unwrap_or_else(|| panic!("no issue titled {title}"));
        self.store.with_conn(|c| read_row(c, &schema::ISSUES, id).unwrap().unwrap())
    }

    fn label_names(&self, issue: &Value) -> Vec<String> {
        let mut out: Vec<String> = issue["label_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| self.one(&format!("SELECT name FROM labels WHERE id = '{}'", l.as_str().unwrap())).as_str().unwrap().to_string())
            .collect();
        out.sort();
        out
    }

    fn identifier(&self, issue: &Value) -> String {
        let key = self.one(&format!("SELECT key FROM teams WHERE id = '{}'", issue["team_id"].as_str().unwrap()));
        format!("{}-{}", key.as_str().unwrap(), issue["number"])
    }

    fn state(&self, issue: &Value) -> String {
        self.one(&format!("SELECT name FROM workflow_states WHERE id = '{}'", issue["state_id"].as_str().unwrap())).as_str().unwrap().to_string()
    }
}

fn input(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

/// Run a fetched bundle into a new team with these choices.
fn run_new(app: &App, bundle: &imports::model::Bundle, key: &str, extra: Value) -> Value {
    let id = imports::save(&app.store, &app.admin, bundle).unwrap();
    let mut o = json!({ "new_team": { "name": bundle.team_name.clone().unwrap_or(key.into()), "key": key } });
    for (k, v) in extra.as_object().unwrap() {
        o[k] = v.clone();
    }
    let opts = Options::parse(o.as_object().unwrap()).unwrap();
    imports::run(&app.store, &id, &app.admin, &opts).unwrap_or_else(|e| panic!("run failed: {e:?}"))
}

// ---- IMP-20 Generic CSV + CLI --------------------------------------------------------------

#[test]
fn generic_csv_template_imports_every_column_and_reruns_skip() {
    let app = app();
    let template = imports::csv::template();
    assert!(template.starts_with("Title,Description,Status,Priority,Assignee,Labels,Estimate,Due Date,Created,Completed\n"));
    // The template itself parses (its example rows).
    assert_eq!(imports::csv::generic(&template, None).unwrap().issues.len(), 2);

    let text = std::fs::read_to_string(format!("{}/issues.csv", fixture_dir("csv"))).unwrap();
    let out = imports::import_csv(&app.store, &app.admin, "OPS", &text, "issues.csv", false).unwrap();
    assert_eq!(out["status"], "done");
    assert_eq!(out["summary"]["issues"], 3);
    assert_eq!(out["team"]["key"], "OPS");

    let a = app.issue("Set up the staging database");
    assert_eq!(app.state(&a), "Todo");
    assert_eq!(a["priority"], 2);
    assert_eq!(a["assignee_id"], app.admin, "assignee matched by email");
    assert_eq!(a["estimate"], 3);
    assert_eq!(a["due_date"], "2026-12-31");
    assert_eq!(a["created_at"], "2026-11-02T00:00:00.000Z", "the sheet's creation date is kept");
    assert_eq!(a["description"], "Provision it and seed **sample data**.");
    assert_eq!(a["source"], "import");
    assert_eq!(app.label_names(&a), vec!["Backend", "Imported", "Infra"]);
    let b = app.issue("Write the onboarding guide");
    assert_eq!(app.state(&b), "Done");
    assert!(b["completed_at"].is_string());
    let c = app.issue("Fix flaky login test");
    assert_eq!(c["priority"], 1);
    assert_eq!(app.state(&c), "In Progress");
    assert!(c["assignee_id"].is_null(), "Hank is not a member");
    assert_eq!(c["description"], "Fails about 1 in 20 runs, with \"timeout\".");

    // The same file again: nothing new.
    let again = imports::import_csv(&app.store, &app.admin, "OPS", &text, "issues.csv", false).unwrap();
    assert_eq!(again["summary"]["issues"], 0);
    assert_eq!(again["summary"]["skipped_existing"], 3);
    assert_eq!(app.one("SELECT COUNT(*) FROM issues i JOIN teams t ON t.id = i.team_id WHERE t.key = 'OPS'"), 3);
}

#[test]
fn import_csv_cli_reads_a_file_into_a_team() {
    let dir = std::env::temp_dir().join(format!("tangent-cli-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("t.db");
    let bin = env!("CARGO_BIN_EXE_tangent-server");
    // A workspace: the first-run path creates the admin and team TEAM; `token` does nothing else.
    {
        let store = Store::open(db.to_str().unwrap()).unwrap();
        let admin = store.create_user("Ada Admin", Some("ada@example.com"), "#123").unwrap();
        tangent_server::auth::set_role(&store, &admin, "owner").unwrap();
        seed::create_team(&store, &admin, "TEAM", "My Team", "#000").unwrap();
    }
    let template = std::process::Command::new(bin).args(["import-csv", "--template"]).output().unwrap();
    assert!(String::from_utf8_lossy(&template.stdout).starts_with("Title,Description,Status"));
    let csv = format!("{}/issues.csv", fixture_dir("csv"));
    let out = std::process::Command::new(bin).args(["import-csv", &csv, "--team", "TEAM", "--db", db.to_str().unwrap()]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(text.starts_with("Imported 3 issues into TEAM"), "{text}");
    let store = Store::open(db.to_str().unwrap()).unwrap();
    let n: i64 = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issues WHERE source = 'import'", [], |r| r.get(0))).unwrap();
    assert_eq!(n, 3);
    let _ = std::fs::remove_dir_all(dir);
}

// ---- IMP-13 Jira API, IMP-15 numbering and migration label --------------------------------

#[tokio::test]
async fn jira_api_import_brings_epics_labels_comments_estimates_and_files() {
    let app = app();
    let src = recorded("jira").await;
    let b = imports::fetch(&app.store, &app.admin, &input(json!({"source": "jira", "site": src.base, "email": "ada@example.com", "token": "atl-token", "project": "eng", "jql": "status != Draft"})))
        .await
        .unwrap();
    let seen = src.seen.lock().unwrap().clone();
    assert!(seen[0].contains("jql=project+%3D+%22ENG%22+AND+%28status+%21%3D+Draft%29"), "JQL narrows the search: {}", seen[0]);
    assert!(seen[0].contains("auth=Basic "), "API token as basic auth");
    assert!(seen.iter().any(|s| s.contains("nextPageToken=CAEaAggD")), "second page fetched");
    assert_eq!(b.team_key.as_deref(), Some("ENG"));
    assert_eq!(b.team_name.as_deref(), Some("Engineering"));
    assert_eq!(b.issues.len(), 5, "the epic became a project, not an issue");
    assert_eq!(b.projects.len(), 1);

    let out = run_new(&app, &b, "ENG", json!({ "keep_numbers": true, "stale": "keep" }));
    let s = &out["summary"];
    assert_eq!(s["issues"], 5);
    assert_eq!(s["projects"], 1);
    assert_eq!(s["files"], 1);
    assert_eq!(s["comments"], 1);
    assert_eq!(s["sub_issues"], 1);

    let story = app.issue("Add retry to sync");
    assert_eq!(app.identifier(&story), "ENG-2", "source numbering kept in the new team");
    assert_eq!(app.state(&story), "In Progress");
    assert_eq!(story["priority"], 2);
    assert_eq!(story["estimate"], 3);
    assert_eq!(story["due_date"], "2026-12-20");
    assert_eq!(story["assignee_id"], app.admin);
    assert_eq!(story["created_at"], "2026-11-01T09:00:00.000Z");
    assert_eq!(app.label_names(&story), vec!["API", "Imported", "Story", "backend"]);
    assert!(story["description"].as_str().unwrap().starts_with("## Why\nRequests **fail** on flaky networks.\n- back off\n- give up after `5` tries"));
    let project = app.one(&format!("SELECT name FROM projects WHERE id = '{}'", story["project_id"].as_str().unwrap()));
    assert_eq!(project, "Sync engine", "an epic is a project");
    // The attachment was copied into Tangent's storage; the backlink points at Jira.
    let atts = app.q(&format!("SELECT kind, title, url, file_id FROM attachments WHERE issue_id = '{}' ORDER BY kind", story["id"].as_str().unwrap()));
    assert_eq!(atts[0][0], "file");
    assert_eq!(atts[0][1], "log.txt");
    let size = app.one(&format!("SELECT size FROM files WHERE id = '{}'", atts[0][3].as_str().unwrap()));
    assert_eq!(size, 34);
    assert_eq!(atts[1][0], "link");
    assert_eq!(atts[1][1], "Jira ENG-2");
    assert_eq!(atts[1][2], format!("{}/browse/ENG-2", src.base));
    // Bob is not a member: his comment keeps his name as an outside author.
    let c = app.q(&format!("SELECT body, user_id, created_as, created_at FROM comments WHERE issue_id = '{}'", story["id"].as_str().unwrap()));
    assert_eq!(c[0][0], "Repro: see [the log](https://example.com/log)");
    assert!(c[0][1].is_null());
    assert_eq!(serde_json::from_str::<Value>(c[0][2].as_str().unwrap()).unwrap()["name"], "Bob Builder");
    assert_eq!(c[0][3], "2026-11-02T08:30:00.000Z");
    assert_eq!(story["created_as"]["name"], "Bob Builder", "reporter kept as the outside author");

    let sub = app.issue("Write retry test");
    assert_eq!(sub["parent_id"], story["id"], "sub-task under its story");
    assert_eq!(sub["estimate"], 2, "two hours of original estimate");
    assert_eq!(app.identifier(&sub), "ENG-4");
    let bug = app.issue("Crash on launch");
    assert_eq!(app.state(&bug), "Done");
    assert_eq!(bug["priority"], 1);
    let wont = app.issue("Won't fix: IE support");
    assert_eq!(app.state(&wont), "Canceled");
    let rel = app.q("SELECT type FROM issue_relations");
    assert_eq!(rel, vec![vec![json!("blocks")]]);
    // The next new issue continues after the highest imported number.
    let team = story["team_id"].as_str().unwrap();
    app.store.mutate(&app.admin, None, &[mm("issues", "next", "create", json!({"team_id": team, "title": "After import"}))]).unwrap();
    assert_eq!(app.identifier(&app.issue("After import")), "ENG-7");
    // Estimates were switched on for the new team.
    assert_eq!(app.one(&format!("SELECT estimates_enabled FROM teams WHERE id = '{team}'")), 1);
}

#[tokio::test]
async fn keeping_numbers_needs_an_empty_team_and_the_label_can_be_off() {
    let app = app();
    let src = recorded("jira").await;
    let b = imports::fetch(&app.store, &app.admin, &input(json!({"source": "jira", "site": src.base, "email": "a@b.c", "token": "t", "project": "ENG"}))).await.unwrap();
    let core = app.one("SELECT id FROM teams WHERE key = 'CORE'").as_str().unwrap().to_string();
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let opts = Options::parse(&input(json!({"team_id": core, "keep_numbers": true}))).unwrap();
    let err = imports::run(&app.store, &id, &app.admin, &opts).unwrap_err();
    assert!(err.1.contains("new team or a team without issues"), "{}", err.1);
    let opts = Options::parse(&input(json!({"team_id": core, "migration_label": false}))).unwrap();
    imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    assert_eq!(app.one("SELECT COUNT(*) FROM labels WHERE name = 'Imported'"), 0);
    assert_eq!(app.identifier(&app.issue("Add retry to sync")), "CORE-2", "numbered after the team's own issues");
}

// ---- IMP-14 Jira CSV -----------------------------------------------------------------------

#[test]
fn jira_csv_import_is_a_static_copy_with_backlinks() {
    let app = app();
    let text = std::fs::read_to_string(format!("{}/export.csv", fixture_dir("jira_csv"))).unwrap();
    let b = imports::csv::jira(&text, Some("https://acme.atlassian.net")).unwrap();
    assert_eq!(b.source, "jira_csv");
    assert_eq!(b.team_key.as_deref(), Some("SHOP"));
    assert!(b.warnings.iter().any(|w| w.contains("Attachments arrive as links")));
    let out = run_new(&app, &b, "SHOP", json!({ "keep_numbers": true }));
    assert_eq!(out["summary"]["issues"], 3);
    assert_eq!(out["summary"]["file_links"], 1);
    let pay = app.issue("Apple Pay button");
    assert_eq!(app.identifier(&pay), "SHOP-2");
    assert_eq!(app.state(&pay), "In Review", "a status with the same name is used");
    assert_eq!(pay["estimate"], 5);
    assert_eq!(pay["due_date"], "2026-12-24");
    assert_eq!(pay["created_at"], "2026-11-02T10:15:00.000Z");
    assert_eq!(pay["description"], "Show the **Apple Pay** button when available.");
    assert_eq!(app.label_names(&pay), vec!["Imported", "Story", "Web", "frontend", "payments"]);
    assert_eq!(app.one(&format!("SELECT name FROM projects WHERE id = '{}'", pay["project_id"].as_str().unwrap())), "Checkout redesign");
    let links = app.q(&format!("SELECT title, url FROM attachments WHERE issue_id = '{}' ORDER BY title", pay["id"].as_str().unwrap()));
    assert_eq!(links, vec![vec![json!("Jira SHOP-2"), json!("https://acme.atlassian.net/browse/SHOP-2")], vec![json!("mock.png"), json!("https://acme.atlassian.net/secure/attachment/50001/mock.png")]]);
    let comment = app.q(&format!("SELECT body, created_as FROM comments WHERE issue_id = '{}'", pay["id"].as_str().unwrap()));
    assert_eq!(comment[0][0], "Works on Safari only.");
    let sub = app.issue("Test Apple Pay sandbox");
    assert_eq!(sub["parent_id"], pay["id"]);
    // Nothing syncs back: the import stored no connection.
    assert_eq!(app.one("SELECT COUNT(*) FROM integration_connections"), 0);
}

// ---- IMP-16 GitHub Issues ------------------------------------------------------------------

#[tokio::test]
async fn github_import_uses_the_installed_app_and_brings_sub_issues_and_projects() {
    if alone::again(module_path!(), "github_import_uses_the_installed_app_and_brings_sub_issues_and_projects") {
        return;
    }
    let app = app();
    let src = recorded("github").await;
    // The GitHub App covers acme/api (kept by the webhook connector).
    app.store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO github_installations (id, installation_id, account_login, account_type, repository_selection, repositories, created_at, updated_at) VALUES ('gi', 77, 'acme', 'Organization', 'selected', ?1, ?2, ?2)",
                rusqlite::params![json!([{"id": 1, "full_name": "acme/api", "private": false}]).to_string(), NOW],
            )
        })
        .unwrap();
    // SAFETY: this test has a process of its own.
    unsafe {
        std::env::set_var("TANGENT_GITHUB_APP_ID", "12345");
        std::env::set_var("TANGENT_GITHUB_APP_PRIVATE_KEY_FILE", format!("{}/app-key.pem", fixture_dir("github")));
    }
    let b = imports::fetch(&app.store, &app.admin, &input(json!({"source": "github", "base_url": src.base, "repos": ["acme/api"]}))).await.unwrap();
    let seen = src.seen.lock().unwrap().clone();
    assert!(seen[0].starts_with("POST /app/installations/77/access_tokens"), "{seen:?}");
    assert!(seen[0].contains("auth=Bearer ey"), "a signed App JWT");
    assert!(seen[1].contains("auth=Bearer ghs_recordedInstallationToken"), "then the installation token");
    assert_eq!(b.issues.len(), 4, "the pull request is not an issue");

    // octocat is Cleo here; hubot has no account.
    let out = run_new(&app, &b, "API", json!({ "users": { "octocat": { "action": "member", "user_id": app.cleo } }, "stale": "archive" }));
    let s = &out["summary"];
    assert_eq!(s["issues"], 4);
    assert_eq!(s["sub_issues"], 1);
    assert_eq!(s["projects"], 1);
    assert_eq!(s["joined_team"], 1, "Cleo contributed, so she joins the team");
    assert_eq!(s["archived"], 1, "the stale issue went to the archive");
    let login = app.issue("Login fails on Safari");
    assert_eq!(login["assignee_id"], app.cleo);
    assert_eq!(app.state(&login), "Todo");
    assert_eq!(login["created_as"]["name"], "hubot");
    assert_eq!(app.label_names(&login), vec!["Imported", "bug"]);
    assert_eq!(app.one("SELECT color FROM labels WHERE name = 'bug'"), "#d73a4a");
    let child = app.issue("Reproduce on iOS 18");
    assert_eq!(child["parent_id"], login["id"]);
    let dark = app.issue("Add dark mode");
    assert_eq!(app.state(&dark), "Done");
    assert_eq!(dark["project_id"], login["project_id"]);
    assert_eq!(app.one(&format!("SELECT name FROM projects WHERE id = '{}'", login["project_id"].as_str().unwrap())), "Q1 Roadmap");
    let comment = app.q(&format!("SELECT body, user_id FROM comments WHERE issue_id = '{}'", login["id"].as_str().unwrap()));
    assert_eq!(comment[0][0], "I can reproduce this on Safari 18.");
    assert_eq!(comment[0][1], app.cleo);
    assert!(app.issue("Stale: rewrite in Rust")["archived_at"].is_string());
    let team = login["team_id"].as_str().unwrap();
    assert_eq!(app.one(&format!("SELECT COUNT(*) FROM team_members WHERE team_id = '{team}' AND user_id = '{}'", app.cleo)), 1);
}

// ---- IMP-17 Asana --------------------------------------------------------------------------

#[tokio::test]
async fn asana_import_brings_tags_projects_comments_subtasks_and_blocking() {
    let app = app();
    let src = recorded("asana").await;
    let b = imports::fetch(&app.store, &app.admin, &input(json!({"source": "asana", "base_url": src.base, "token": "2/recorded"}))).await.unwrap();
    assert_eq!(b.scope, "asana:1000");
    assert_eq!(b.issues.len(), 3);
    let out = run_new(&app, &b, "WEB", json!({}));
    assert_eq!(out["summary"]["relations"], 1);
    let hero = app.issue("Design the hero section");
    assert_eq!(app.state(&hero), "In Progress", "the section name is the status");
    assert_eq!(hero["due_date"], "2026-12-15");
    assert_eq!(hero["description"], "Two variants for review.");
    assert_eq!(app.label_names(&hero), vec!["Design", "Imported"]);
    assert_eq!(app.one(&format!("SELECT name FROM projects WHERE id = '{}'", hero["project_id"].as_str().unwrap())), "Website relaunch");
    let sub = app.issue("Export hero assets");
    assert_eq!(sub["parent_id"], hero["id"]);
    assert_eq!(sub["project_id"], hero["project_id"], "a subtask stays in its parent's project");
    assert_eq!(sub["assignee_id"], app.admin);
    let font = app.issue("Pick a font");
    assert_eq!(app.state(&font), "Done");
    let rel = app.q("SELECT issue_id, related_issue_id, type FROM issue_relations");
    assert_eq!(rel, vec![vec![font["id"].clone(), hero["id"].clone(), json!("blocks")]], "the dependency blocks the task");
    let comments = app.q(&format!("SELECT body, user_id FROM comments WHERE issue_id = '{}'", hero["id"].as_str().unwrap()));
    assert_eq!(comments, vec![vec![json!("Variant B looks great."), json!(app.admin)]], "only comments, not system stories");
}

// ---- IMP-18 Shortcut -----------------------------------------------------------------------

#[tokio::test]
async fn shortcut_import_brings_epics_states_types_estimates_and_deadlines() {
    let app = app();
    let src = recorded("shortcut").await;
    let b = imports::fetch(&app.store, &app.admin, &input(json!({"source": "shortcut", "base_url": src.base, "token": "recorded-token"}))).await.unwrap();
    assert_eq!(b.scope, "shortcut:acme");
    let out = run_new(&app, &b, "MOB", json!({ "keep_numbers": true }));
    assert_eq!(out["summary"]["issues"], 3);
    let push = app.issue("Push notifications");
    assert_eq!(app.identifier(&push), "MOB-101");
    assert_eq!(app.state(&push), "In Progress", "a started workflow state maps to the started status");
    assert_eq!(push["estimate"], 3);
    assert_eq!(push["due_date"], "2026-12-24");
    assert_eq!(push["assignee_id"], app.admin);
    assert_eq!(app.label_names(&push), vec!["Feature", "Imported", "mobile"]);
    assert_eq!(app.one(&format!("SELECT name FROM projects WHERE id = '{}'", push["project_id"].as_str().unwrap())), "Mobile app");
    assert_eq!(push["created_as"]["name"], "Finn Founder");
    let crash = app.issue("Crash when offline");
    assert_eq!(app.state(&crash), "Done");
    assert_eq!(app.label_names(&crash), vec!["Bug", "Imported"]);
    assert!(app.issue("Update the readme")["archived_at"].is_string(), "archived stories land in the archive");
    assert_eq!(app.q("SELECT type FROM issue_relations"), vec![vec![json!("blocks")]]);
}

// ---- IMP-19 Linear workspace ---------------------------------------------------------------

#[tokio::test]
async fn linear_import_brings_history_relations_cycles_projects_docs_views_and_files() {
    let app = app();
    let src = recorded("linear").await;
    app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    let i = input(json!({"source": "linear", "base_url": src.base, "uploads_url": format!("{}/uploads", src.base), "token": "lin_api_recorded"}));
    let err = imports::fetch(&app.store, &app.admin, &i).await.unwrap_err();
    assert!(err.1.contains("pick a team to import: PLT, WEB"), "{}", err.1);
    let mut i = i;
    i.insert("team".into(), json!("plt"));
    let b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    assert_eq!(b.issues.len(), 3);
    assert_eq!(b.relations.len(), 1, "the relation to another team's issue is dropped");
    assert_eq!(b.docs.len(), 2, "the project's page and the initiative's page");
    assert_eq!(b.views.len(), 2, "shared views of this team only");
    // Eve is not a member yet: invite her.
    let out = run_new(&app, &b, "PLT", json!({ "users": { "u-eve": { "action": "invite", "email": "eve@example.com" } }, "keep_numbers": true }));
    let s = &out["summary"];
    assert_eq!(s["cycles"], 2);
    assert_eq!(app.q("SELECT number FROM cycles ORDER BY number"), vec![vec![json!(9)], vec![json!(12)]]);
    assert_eq!(b.docs.iter().find(|d| d.id == "d-1").unwrap().revisions.len(), 0);
    assert!(b.warnings.iter().any(|w| w.contains("Rate limit design") && w.contains("2 earlier")));
    assert_eq!(s["documents"], 2);
    assert_eq!(s["views"], 2);
    assert_eq!(s["initiatives"], 1);
    assert_eq!(s["relations"], 1);
    assert_eq!(s["invited"], json!(["eve@example.com"]));
    let rl = app.issue("Rate limit the API");
    assert_eq!(app.identifier(&rl), "PLT-7");
    assert_eq!(app.state(&rl), "In Progress");
    assert_eq!(rl["priority"], 2);
    assert_eq!(rl["estimate"], 3);
    assert_eq!(rl["pending_assignee_email"], "eve@example.com", "assigned once Eve joins");
    assert!(rl["cycle_id"].is_string());
    assert_eq!(app.one(&format!("SELECT number FROM cycles WHERE id = '{}'", rl["cycle_id"].as_str().unwrap())), 12);
    assert_eq!(app.one(&format!("SELECT starts_at FROM cycles WHERE id = '{}'", rl["cycle_id"].as_str().unwrap())), "2026-11-16T00:00:00.000Z");
    assert_eq!(app.one(&format!("SELECT name FROM projects WHERE id = '{}'", rl["project_id"].as_str().unwrap())), "API v2");
    assert_eq!(app.one("SELECT name FROM initiatives"), "Scale the platform");
    assert_eq!(app.one("SELECT COUNT(*) FROM initiative_projects"), 1);
    // The upload in the description was copied and the text points at the copy.
    let desc = rl["description"].as_str().unwrap();
    assert!(desc.contains("![chart](/api/files/") && !desc.contains("/uploads/abc"), "{desc}");
    assert_eq!(app.one(&format!("SELECT kind FROM attachments WHERE issue_id = '{}' AND title = 'Design spec'", rl["id"].as_str().unwrap())), "link");
    // History from the source, kept beside the issue.
    let h = imports::history(&app.store, rl["id"].as_str().unwrap()).unwrap();
    assert_eq!(h.iter().map(|e| e["text"].as_str().unwrap()).collect::<Vec<_>>(), vec!["Status: Todo → In Progress", "Assignee: nobody → Eve Engineer", "Labels: added Feature",
        "Estimate: none → 3", "Due date: none → 2026-11-30", "Cycle: Warmup → Cycle 12", "Project: none → API v2",
        "Updated the description", "Blocks PLT-8"]);
    assert_eq!(h[0]["actor"], "Ada Admin");
    // Replies stay replies.
    let replies = app.q(&format!("SELECT COUNT(*) FROM comments WHERE issue_id = '{}' AND parent_id IS NOT NULL", rl["id"].as_str().unwrap()));
    assert_eq!(replies[0][0], 1);
    let spike = app.issue("Spike: leaky bucket");
    assert_eq!(spike["parent_id"], rl["id"]);
    assert!(spike["archived_at"].is_string(), "archived in the source, archived here");
    let doc = app.q("SELECT title, body, project_id FROM documents WHERE project_id IS NOT NULL");
    assert_eq!(doc[0][0], "Rate limit design");
    assert!(doc[0][1].as_str().unwrap().contains("/api/files/"));
    assert_eq!(doc[0][2], rl["project_id"]);
    let raw = app.one("SELECT filters FROM views WHERE name = 'Platform features'");
    let filter: Value = serde_json::from_str(raw.as_str().unwrap()).unwrap();
    let conditions = filter["conditions"].as_array().unwrap();
    let label = app.one("SELECT id FROM labels WHERE name = 'Feature'");
    assert!(label.is_string());
    assert!(conditions.contains(&json!({"field":"label", "op":"in", "values":[label]})), "{filter}");
    assert!(conditions.contains(&json!({"field":"statusType", "op":"notIn", "values":["completed", "canceled"]})));
    assert_eq!(filter["groups"][0]["match"], "any");
    assert_eq!(filter["groups"][0]["conditions"], json!([
        {"field":"priority", "op":"in", "values":["1","2"]},
        {"field":"cycle", "op":"empty", "values":[]}
    ]));
    // Milestones and project updates come with their project.
    assert_eq!(app.one(&format!("SELECT name FROM milestones WHERE id = '{}'", rl["milestone_id"].as_str().unwrap())), "Beta");
    let ups = app.q("SELECT body, health, created_at, user_id FROM project_updates ORDER BY created_at");
    assert_eq!(ups.len(), 2);
    assert_eq!(ups[0][0], "Kicked off.");
    assert_eq!(ups[1][1], "at_risk");
    assert_eq!(ups[1][2], "2026-11-27T10:00:00.000Z");
    assert_eq!(ups[1][3], json!(app.admin), "Ada's update is hers");
    assert_eq!(app.one("SELECT role FROM users WHERE email = 'ada@example.com'"), "owner");
    assert_eq!(app.one("SELECT COUNT(*) FROM notifications"), 0, "imports notify nobody");
    assert_eq!(app.one("SELECT COUNT(*) FROM invites WHERE email = 'eve@example.com' AND revoked_at IS NULL"), 1);
    // Undo takes everything back, Eve's invite included.
    imports::undo(&app.store, out["id"].as_str().unwrap(), &app.admin).unwrap();
    for table in ["projects", "milestones", "project_updates", "cycles", "documents", "initiatives", "import_history"] {
        assert_eq!(app.one(&format!("SELECT COUNT(*) FROM {table}")), 0, "{table} after undo");
    }
    assert_eq!(app.one("SELECT COUNT(*) FROM views WHERE name IN ('Platform features','Large tasks')"), 0);
    assert_eq!(app.one("SELECT COUNT(*) FROM invites WHERE email = 'eve@example.com' AND revoked_at IS NULL"), 0);
}

#[tokio::test]
async fn linear_cycle_numbers_respect_existing_slots_and_reruns() {
    let app = app();
    let team = app.one("SELECT id FROM teams WHERE key = 'CORE'");
    let create = |id, n| mm("cycles", id, "create", json!({"team_id": team, "number": n,
        "starts_at": "2026-09-01T00:00:00.000Z", "ends_at": "2026-09-14T00:00:00.000Z"}));
    // A public sync client cannot grant itself importer privileges.
    let err = app.store.mutate(&app.admin, Some(imports::CLIENT_ID), &[create("fake", 9)]).unwrap_err();
    assert!(err.message.contains("read-only"), "{err:?}");
    app.store.mutate_connector(&app.admin, imports::CLIENT_ID, &[create("old", 9)]).unwrap();
    let src = recorded("linear").await;
    let i = input(json!({"source":"linear", "base_url":src.base, "uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded", "team":"PLT", "revision_bodies":"{\"dh-2\":\"second draft\"}"}));
    let b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    assert!(b.warnings.iter().any(|w| w.contains("1 earlier version.")));
    assert_eq!(b.docs.iter().find(|d| d.id == "d-1").unwrap().revisions[0].body, "second draft");
    let opts = Options::parse(&input(json!({"team_id":team}))).unwrap();
    for expected in [2, 0] {
        let id = imports::save(&app.store, &app.admin, &b).unwrap();
        let result = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
        assert_eq!(result["summary"]["cycles"], expected);
        assert_eq!(app.one("SELECT number FROM cycles WHERE id='old'"), 9);
        assert_eq!(app.one("SELECT number FROM cycles WHERE name='Warmup'"), 10);
        assert_eq!(app.one("SELECT number FROM cycles WHERE name IS NULL AND id!='old'"), 12);
        assert_eq!(app.one("SELECT COUNT(*) FROM import_history"), 9);
    }
}

/// IMP-19: pages bring their earlier versions and comments, projects and initiatives their
/// discussions, initiatives their updates, people their source role for review, and one
/// run can bring several teams with the relations between them.
#[tokio::test]
async fn linear_import_brings_page_history_discussions_initiative_updates_roles_and_several_teams() {
    let app = app();
    let src = recorded("linear").await;
    app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    let i = input(json!({"source": "linear", "base_url": src.base, "uploads_url": format!("{}/uploads", src.base), "token": "lin_api_recorded", "team": "PLT, WEB",
        "revision_bodies": include_str!("fixtures/import/linear/revision-bodies.json")}));
    let b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    assert_eq!(b.team_key.as_deref(), Some("PLT"));
    assert_eq!(b.more_teams.len(), 1, "WEB comes in the same run");
    assert_eq!(b.more_teams[0].team_key.as_deref(), Some("WEB"));
    assert_eq!(b.more_teams[0].issues.len(), 1);
    assert_eq!(b.more_teams[0].templates.len(), 1, "WEB cannot borrow a PLT status with the same name");
    assert!(b.warnings.iter().any(|w| w.contains("Foreign workflow")));
    assert_eq!(b.relations.len(), 2, "the relation to WEB's issue is kept when WEB comes too");
    let role = |id: &str| b.people.iter().find(|p| p.id == id).and_then(|p| p.role.clone());
    assert_eq!((role("u-ada").as_deref(), role("u-eve").as_deref(), role("u-gus").as_deref()), (Some("admin"), Some("owner"), Some("guest")));
    let d1 = b.docs.iter().find(|d| d.id == "d-1").unwrap();
    assert_eq!(d1.revisions.len(), 2);
    assert_eq!(d1.revisions[0].body, "## Buckets\n\nDraft.");
    assert_eq!(d1.comments.len(), 2);
    assert_eq!(b.docs.len(), 3, "pages of both teams' projects and of the initiative");

    // The native wizard sends only the issue IDs listed in its review.
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let review = imports::review(&app.store, &id, None).unwrap();
    assert_eq!(review["counts"]["issues"], 4);
    assert!(review["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("Unsupported mix")));
    assert_eq!(review["counts"]["projects"], 2);
    let selected: Vec<_> = review["issues"].as_array().unwrap().iter().map(|i| i["id"].clone()).collect();
    assert_eq!(selected.len(), 4);
    let opts = Options::parse(&input(json!({
        "new_team": {"name": "Platform", "key": "PLT"},
        "issue_ids": selected,
        "users": {
            "u-eve": { "action": "invite", "email": "eve@example.com" },
            "u-gus": { "action": "invite", "email": "gus@example.com" },
        }
    }))).unwrap();
    let out = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    let s = &out["summary"];
    assert_eq!(s["teams"].as_array().map(|t| t.iter().map(|x| x["key"].as_str().unwrap().to_string()).collect::<Vec<_>>()), Some(vec!["PLT".to_string(), "WEB".to_string()]), "{s}");
    assert_eq!(s["issues"], 4, "{s}");
    let web = app.issue("Show rate limit errors");
    assert_eq!(s["views"], 3);
    let large = app.one("SELECT filters FROM views WHERE name = 'Large tasks'");
    let filters: Value = serde_json::from_str(large.as_str().unwrap()).unwrap();
    assert!(filters["conditions"].as_array().unwrap().contains(&json!({"field":"estimate","op":"gte","values":["3"]})));
    assert!(s["warning"].as_str().unwrap().contains("Former project"));
    assert_eq!(app.one("SELECT COUNT(*) FROM views WHERE name IN ('Mine','Former project','Unsupported mix')"), 0);
    let boot = app.store.bootstrap_for(&app.admin).unwrap();
    let snap = tangent_server::viewfilter::Snapshot::from_entities(&boot["entities"], Some(&app.admin));
    let view = tangent_server::viewfilter::ViewFilter::parse(&filters).unwrap();
    let matches = snap.matching(&view, tangent_server::time::system_ms(), &jiff::tz::TimeZone::UTC);
    assert_eq!(matches, vec![app.issue("Rate limit the API")["id"].as_str().unwrap()]);
    let raw = app.one("SELECT filters FROM views WHERE name = 'Web board'");
    let filter: Value = serde_json::from_str(raw.as_str().unwrap()).unwrap();
    let conditions = filter["conditions"].as_array().unwrap();
    assert!(conditions.contains(&json!({"field":"project","op":"in","values":[web["project_id"]]})));
    assert!(conditions.contains(&json!({"field":"status","op":"in","values":[web["state_id"]]})));
    // WEB is its own team, and PLT-7's relation to its issue came over.
    assert_eq!(app.identifier(&web).split('-').next(), Some("WEB"));
    let rl = app.issue("Rate limit the API");
    assert_eq!(app.one(&format!("SELECT type FROM issue_relations WHERE (issue_id = '{0}' AND related_issue_id = '{1}') OR (issue_id = '{1}' AND related_issue_id = '{0}')", rl["id"].as_str().unwrap(), web["id"].as_str().unwrap())), "related");
    assert_eq!(app.one("SELECT COUNT(*) FROM initiative_projects"), 2, "the initiative spans both teams' projects");

    // The page's versions: two earlier ones and the current body, with their authors.
    let doc = app.one("SELECT id FROM documents WHERE title = 'Rate limit design'");
    let doc = doc.as_str().unwrap();
    let revs = app.q(&format!("SELECT revision, body, actor_id, created_at FROM document_revisions WHERE document_id = '{doc}' ORDER BY revision"));
    assert_eq!(revs.len(), 3, "{revs:?}");
    assert_eq!(revs[0][1], "## Buckets\n\nDraft.");
    assert_eq!(revs[0][2], json!(app.admin));
    assert_eq!(revs[0][3], "2026-11-10T09:00:00.000Z");
    assert_eq!(revs[1][1], "## Buckets\n\nOne per key, refilled each second.");
    assert!(revs[2][1].as_str().unwrap().starts_with("## Buckets\nOne per key."));
    assert_eq!(app.one(&format!("SELECT revision FROM documents WHERE id = '{doc}'")), 2);
    let history = app.store.with_conn(|c| tangent_server::doc_collab::revisions(c, doc, &app.admin)).unwrap();
    assert_eq!(history.len(), 3, "listed as three versions");
    // Its comments, with the outside author's name and the reply kept a reply.
    let dc = app.q(&format!("SELECT body, user_id, json_extract(created_as, '$.name'), parent_id IS NOT NULL, created_at FROM comments WHERE document_id = '{doc}' ORDER BY created_at"));
    assert_eq!(dc.len(), 2);
    assert_eq!((dc[0][0].clone(), dc[0][1].clone(), dc[0][2].clone()), (json!("Should buckets refill per second?"), Value::Null, json!("Gus Guest")));
    assert_eq!((dc[1][1].clone(), dc[1][3].clone(), dc[1][4].clone()), (json!(app.admin), json!(1), json!("2026-11-20T10:00:00.000Z")));
    let init = app.one("SELECT id FROM initiatives WHERE name = 'Scale the platform'");
    let init = init.as_str().unwrap();
    assert_eq!(app.one("SELECT initiative_id FROM documents WHERE title = 'Platform strategy'"), json!(init));
    assert!(app.one("SELECT project_id FROM documents WHERE title = 'Another team''s page'").is_string());

    // Project discussion and a comment on a project update.
    let pid = rl["project_id"].as_str().unwrap();
    let pc = app.q(&format!("SELECT body, parent_id IS NOT NULL FROM comments WHERE project_id = '{pid}' ORDER BY created_at"));
    assert_eq!(pc, vec![vec![json!("Do we need a migration guide?"), json!(0)], vec![json!("Yes, before beta."), json!(1)]]);
    assert_eq!(app.one("SELECT c.body FROM comments c JOIN project_updates u ON u.id = c.project_update_id WHERE u.body = 'Buckets shipped to staging.'"), "Which keys are in staging?");
    // Initiative discussion, its update and the update's comment.
    assert_eq!(app.one(&format!("SELECT body FROM comments WHERE initiative_id = '{init}'")), "Is EU in scope for H1?");
    let iu = app.q(&format!("SELECT id, body, health, created_at, user_id FROM initiative_updates WHERE initiative_id = '{init}'"));
    assert_eq!(iu.len(), 1);
    assert_eq!((iu[0][1].clone(), iu[0][2].clone(), iu[0][3].clone(), iu[0][4].clone()), (json!("Two of three projects started."), json!("off_track"), json!("2026-11-25T08:00:00.000Z"), json!(app.admin)));
    assert_eq!(app.one(&format!("SELECT body FROM comments WHERE initiative_update_id = '{}'", iu[0][0].as_str().unwrap())), "What is blocking the third?");
    // Imported admins join as members. Guests stay guests. Existing accounts keep their roles.
    assert_eq!(app.one("SELECT role FROM invites WHERE email = 'eve@example.com'"), "member");
    assert_eq!(app.one("SELECT role FROM invites WHERE email = 'gus@example.com'"), "guest");
    assert_eq!(app.one("SELECT COUNT(*) FROM notifications"), 0, "imports notify nobody");

    // Archiving an imported initiative must not strand its discussions during undo.
    let archive = serde_json::from_value(json!({"entity":"initiatives", "id":init, "kind":"update", "data":{"archived_at":"now"}})).unwrap();
    app.store.mutate(&app.admin, None, &[archive]).unwrap();
    // Undo takes all of it back, the second team's work included.
    imports::undo(&app.store, out["id"].as_str().unwrap(), &app.admin).unwrap();
    assert_eq!(app.one("SELECT COUNT(*) FROM comments WHERE document_id IS NOT NULL OR project_id IS NOT NULL OR initiative_id IS NOT NULL OR initiative_update_id IS NOT NULL OR project_update_id IS NOT NULL"), 0);
    for table in ["initiative_updates", "documents", "initiatives", "projects"] {
        assert_eq!(app.one(&format!("SELECT COUNT(*) FROM {table}")), 0, "{table} after undo");
    }
    assert_eq!(app.one("SELECT COUNT(*) FROM issues WHERE title = 'Show rate limit errors'"), 0);
    assert_eq!(app.one("SELECT COUNT(*) FROM invites WHERE email IN ('eve@example.com', 'gus@example.com') AND revoked_at IS NULL"), 0);
}

#[tokio::test]
async fn linear_history_preserves_all_changes_and_authors_on_overlapping_pages() {
    let app = app();
    let src = recorded("linear").await;
    let i = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),"token":"lin_api_recorded","team":"WEB"}));
    let b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    let out = run_new(&app, &b, "WEB", json!({"keep_numbers":true}));
    let web = app.issue("Show rate limit errors");
    let path = format!("/api/issues/{}/imported-history", web["id"].as_str().unwrap());
    let (status, body) = app.call("GET", &path, &app.admin_token, None).await;
    assert_eq!(status, StatusCode::OK);
    let changes = body["entries"].as_array().unwrap();
    let pairs: Vec<_> = changes.iter().map(|c| (c["actor"].as_str(), c["text"].as_str().unwrap())).collect();
    assert_eq!(pairs, vec![
        (Some("Triage"), "Web automatically assigned the issue"),
        (Some("Triage"), "Notified Eve Engineer"),
        (Some("Ada Admin"), "SLA deadline: none → 2026-11-20 10:00:00 UTC"),
        (Some("Ada Admin"), "SLA calendar: All days → Business days"),
        (Some("Former teammate"), "Labels: removed 1 unavailable label"),
        (Some("Ada Admin"), "Attachment changed: Response headers"),
        (Some("SLA monitor"), "SLA breached"),
        (Some("Ada Admin"), "Priority: Urgent → Medium"),
        (Some("Eve Engineer, Ada Admin"), "Updated the description"),
        (Some("Release bot"), "Added to release Web 3.1"),
        (Some("Release bot"), "Removed from release Web 3.0"),
    ]);
    assert!(!body.to_string().contains("deleted-label"));
    assert_eq!(changes[0]["at"], "2026-11-14T10:00:00.000Z");
    assert_eq!(changes.last().unwrap()["at"], "2026-11-24T10:00:00.000Z");
    assert_eq!(app.one("SELECT COUNT(*) FROM notifications"), 0);
    imports::undo(&app.store, out["id"].as_str().unwrap(), &app.admin).unwrap();
    assert_eq!(app.one("SELECT COUNT(*) FROM import_history"), 0);
    assert_eq!(app.call("GET", &path, &app.admin_token, None).await.0, StatusCode::NOT_FOUND);
}

// ---- IMP-09 wizard over HTTP, IMP-10 user mapping, IMP-11 scope and stale -------------------

#[tokio::test]
async fn wizard_connect_review_choose_and_confirm_over_http() {
    let app = app();
    let src = recorded("jira").await;
    let connect = json!({"source": "jira", "site": src.base, "email": "ada@example.com", "token": "atl", "project": "ENG"});
    let (st, _) = app.call("POST", "/api/imports", &app.member_token, Some(connect.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "only admins import");
    let (st, review) = app.call("POST", "/api/imports", &app.admin_token, Some(connect)).await;
    assert_eq!(st, StatusCode::CREATED, "{review}");
    assert_eq!(review["status"], "review");
    assert_eq!(review["source_name"], "Jira");
    assert_eq!(review["suggested_team"], json!({"name": "Engineering", "key": "ENG"}));
    assert_eq!(review["counts"]["issues"], 5);
    assert_eq!(review["counts"]["closed"], 2);
    assert_eq!(review["counts"]["stale"], 1);
    assert_eq!(review["counts"]["projects"], 1);
    // People: Ada matches by email; Bob has an email (invite); Carl has none (skip).
    let people = review["people"].as_array().unwrap();
    let by = |n: &str| people.iter().find(|p| p["name"] == n).unwrap().clone();
    assert_eq!(by("Ada Admin")["suggestion"], json!({"action": "member", "user_id": app.admin}));
    assert_eq!(by("Bob Builder")["suggestion"], json!({"action": "invite", "email": "bob@example.com"}));
    assert_eq!(by("Carl Contractor")["suggestion"], json!({"action": "skip"}));
    let id = review["id"].as_str().unwrap().to_string();
    let issues = review["issues"].as_array().unwrap();
    assert_eq!(issues.iter().find(|i| i["key"] == "ENG-5").unwrap()["stale"], true);

    // Choose: skip ENG-3, open issues only, stale ones archived; Bob is Max, Carl skipped.
    let chosen: Vec<&str> = issues.iter().filter(|i| i["key"] != "ENG-3").map(|i| i["id"].as_str().unwrap()).collect();
    let bob = by("Bob Builder")["id"].clone();
    let carl = by("Carl Contractor")["id"].clone();
    let body = json!({
        "new_team": {"name": "Engineering", "key": "ENG"}, "issue_ids": chosen, "include": "open", "stale": "archive",
        "users": { bob.as_str().unwrap(): {"action": "member", "user_id": app.member}, carl.as_str().unwrap(): {"action": "skip"} },
    });
    let (st, _) = app.call("POST", &format!("/api/imports/{id}/run"), &app.member_token, Some(body.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, done) = app.call("POST", &format!("/api/imports/{id}/run"), &app.admin_token, Some(body.clone())).await;
    assert_eq!(st, StatusCode::OK, "{done}");
    assert_eq!(done["status"], "done");
    assert_eq!(done["team"]["key"], "ENG");
    assert_eq!(done["created_team"], true);
    assert_eq!(done["summary"]["issues"], 3, "ENG-2, ENG-4 and the stale ENG-5; ENG-3 unchosen, ENG-6 closed");
    assert_eq!(done["summary"]["skipped_closed"], 1);
    assert_eq!(done["summary"]["archived"], 1);
    assert_eq!(done["can_undo"], true);
    assert_eq!(done["undo_until"], "2026-12-08T12:00:00.000Z");
    assert!(app.issue("Old idea: offline mode")["archived_at"].is_string(), "stale goes straight to the archive");
    assert!(app.issue("Add retry to sync")["archived_at"].is_null());
    assert_eq!(app.issue("Add retry to sync")["creator_id"], app.member, "Bob's work is Max's");
    assert_eq!(app.one("SELECT COUNT(*) FROM issues WHERE title = 'Crash on launch'"), 0);
    // A second run of the same import is refused; the list shows it.
    let (st, _) = app.call("POST", &format!("/api/imports/{id}/run"), &app.admin_token, Some(body)).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (_, list) = app.call("GET", "/api/imports", &app.admin_token, None).await;
    assert_eq!(list["imports"][0]["id"], id.as_str());
    assert_eq!(list["undo_days"], 7);
    assert!(list["sources"].as_array().unwrap().iter().any(|s| s["id"] == "linear"));
    // The template downloads.
    let res = app.router.clone().oneshot(Request::get("/api/imports/template.csv").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.headers()["content-type"], "text/csv; charset=utf-8");
    // The audit log has it.
    assert_eq!(app.one("SELECT COUNT(*) FROM audit_events WHERE type = 'workspace.import'"), 1);
}

#[tokio::test]
async fn user_mapping_member_invite_skip_and_unmatched_kept_as_outside_authors() {
    let app = app();
    let src = recorded("jira").await;
    let b = imports::fetch(&app.store, &app.admin, &input(json!({"source": "jira", "site": src.base, "email": "a", "token": "t", "project": "ENG"}))).await.unwrap();
    let bob = b.people.iter().find(|p| p.name == "Bob Builder").unwrap().id.clone();
        let ada = b.people.iter().find(|p| p.name == "Ada Admin").unwrap().id.clone();
    // Ada skipped on purpose, Bob invited under another address, Carl left unmapped.
    run_new(&app, &b, "ENG", json!({ "users": { ada: {"action": "skip"}, bob: {"action": "invite", "email": "robert@example.com"} } }));
    let story = app.issue("Add retry to sync");
    assert!(story["assignee_id"].is_null(), "skipped: not assigned");
    assert!(story["pending_assignee_email"].is_null());
    assert_eq!(story["created_as"]["name"], "Bob Builder", "an invited author is named until they join");
    let invite = app.q("SELECT role, team_ids FROM invites WHERE email = 'robert@example.com'");
    assert_eq!(invite[0][0], "member");
    assert!(invite[0][1].as_str().unwrap().contains(story["team_id"].as_str().unwrap()), "the invite joins the imported team");
    let crash = app.issue("Crash on launch");
    assert!(crash["assignee_id"].is_null());
    assert_eq!(crash["created_as"]["name"], "Carl Contractor", "unmatched: kept as an outside author");
    assert!(crash["creator_id"].is_null());
    // A sub-task Ada reported: skipped people are kept as outside authors too.
    let sub = app.issue("Write retry test");
    assert_eq!(sub["created_as"]["name"], "Ada Admin");
    // Nobody was notified by the import.
    assert_eq!(app.one("SELECT COUNT(*) FROM notifications"), 0);
}

#[tokio::test]
async fn scope_open_only_and_stale_skip() {
    let app = app();
    let src = recorded("jira").await;
    let b = imports::fetch(&app.store, &app.admin, &input(json!({"source": "jira", "site": src.base, "email": "a", "token": "t", "project": "ENG"}))).await.unwrap();
    let out = run_new(&app, &b, "ENG", json!({ "include": "open", "stale": "skip", "closed": "archive" }));
    assert_eq!(out["summary"]["issues"], 2);
    assert_eq!(out["summary"]["skipped_stale"], 1);
    assert_eq!(out["summary"]["skipped_closed"], 2);
    let app2 = self::app();
    let b2 = imports::fetch(&app2.store, &app2.admin, &input(json!({"source": "jira", "site": src.base, "email": "a", "token": "t", "project": "ENG"}))).await.unwrap();
    run_new(&app2, &b2, "ENG", json!({ "include": "all", "stale": "keep", "closed": "archive" }));
    assert!(app2.issue("Crash on launch")["archived_at"].is_string(), "closed issues can go to the archive");
    assert!(app2.issue("Old idea: offline mode")["archived_at"].is_null(), "stale kept open on request");
}

// ---- IMP-12 undo and re-run ----------------------------------------------------------------

#[tokio::test]
async fn undo_within_the_window_and_reruns_skip_what_is_there() {
    let app = app();
    let src = recorded("jira").await;
    let connect = input(json!({"source": "jira", "site": src.base, "email": "a", "token": "t", "project": "ENG"}));
    let b = imports::fetch(&app.store, &app.admin, &connect).await.unwrap();
    let first = run_new(&app, &b, "ENG", json!({ "include": "open", "stale": "keep" }));
    assert_eq!(first["summary"]["issues"], 3);
    let team = first["team_id"].as_str().unwrap().to_string();
    let base_ops = app.one("SELECT MAX(seq) FROM ops").as_i64().unwrap();

    // Re-run into the same team: the review marks what is there, the run adds only the rest.
    let again = imports::fetch(&app.store, &app.admin, &connect).await.unwrap();
    let id2 = imports::save(&app.store, &app.admin, &again).unwrap();
    let review = imports::review(&app.store, &id2, Some(&team)).unwrap();
    assert_eq!(review["counts"]["already_imported"], 3);
    let second = imports::run(&app.store, &id2, &app.admin, &Options::parse(&input(json!({"team_id": team, "stale": "keep"}))).unwrap()).unwrap();
    assert_eq!(second["summary"]["issues"], 2, "only the closed ones are new");
    assert_eq!(second["summary"]["skipped_existing"], 3);
    assert_eq!(second["summary"]["projects"], 0, "the epic's project is reused");
    assert_eq!(app.one(&format!("SELECT COUNT(*) FROM issues WHERE team_id = '{team}'")), 5);
    assert_eq!(app.one("SELECT COUNT(*) FROM projects"), 1);
    // The relation to an issue brought in earlier is made now.
    assert_eq!(app.one("SELECT COUNT(*) FROM issue_relations"), 1);

    // Undo the second: its issues go, the first import's stay.
    let undone = imports::undo(&app.store, &id2, &app.admin).unwrap();
    assert_eq!(undone["status"], "undone");
    assert_eq!(app.one(&format!("SELECT COUNT(*) FROM issues WHERE team_id = '{team}'")), 3);
    assert_eq!(app.one("SELECT COUNT(*) FROM issue_relations"), 0);
    // The deletes went through the op log, so every client sees them.
    let deletes = app.one(&format!("SELECT COUNT(*) FROM ops WHERE seq > {base_ops} AND kind = 'delete' AND entity = 'issues'"));
    assert_eq!(deletes, 2);

    // Undo the first within the window: issues, labels it made and its project go.
    let first_id = first["id"].as_str().unwrap();
    let late = tangent_server::time::parse_ts(NOW).unwrap() + 6 * 86_400_000;
    app.store.set_now(Some(late));
    imports::undo(&app.store, first_id, &app.admin).unwrap();
    assert_eq!(app.one(&format!("SELECT COUNT(*) FROM issues WHERE team_id = '{team}'")), 0);
    assert_eq!(app.one("SELECT COUNT(*) FROM labels WHERE name IN ('Imported', 'backend', 'API')"), 0);
    assert_eq!(app.one("SELECT COUNT(*) FROM projects"), 0);
    assert_eq!(app.one("SELECT COUNT(*) FROM comments WHERE body LIKE 'Repro%'"), 0);
    // After undo, the same source imports afresh.
    let third = imports::fetch(&app.store, &app.admin, &connect).await.unwrap();
    let id3 = imports::save(&app.store, &app.admin, &third).unwrap();
    let r3 = imports::run(&app.store, &id3, &app.admin, &Options::parse(&input(json!({"team_id": team, "include": "all", "stale": "keep"}))).unwrap()).unwrap();
    assert_eq!(r3["summary"]["issues"], 5);
    // Past the window, undo is refused.
    app.store.set_now(Some(late + 8 * 86_400_000));
    let err = imports::undo(&app.store, &id3, &app.admin).unwrap_err();
    assert_eq!(err.0, StatusCode::CONFLICT);
    assert!(err.1.contains("7 days"));
}

#[tokio::test]
async fn imported_rows_reach_clients_through_the_op_log() {
    let app = app();
    let text = std::fs::read_to_string(format!("{}/issues.csv", fixture_dir("csv"))).unwrap();
    let before = app.one("SELECT MAX(seq) FROM ops").as_i64().unwrap();
    let mut rx = app.store.events.subscribe();
    imports::import_csv(&app.store, &app.admin, "OPS", &text, "issues.csv", false).unwrap();
    let ops = app.store.ops_for(before, 1000, &app.member).unwrap();
    let issue_ops: Vec<_> = ops.iter().filter(|o| o.entity == "issues").collect();
    assert!(issue_ops.len() >= 3);
    assert!(issue_ops.iter().all(|o| o.client_id.as_deref() == Some("import") || o.client_id.as_deref() == Some("server")));
    // The last op for each issue carries the source dates (stamped after the write).
    let last = issue_ops.iter().rev().find(|o| o.data.as_ref().is_some_and(|d| d["title"] == "Write the onboarding guide")).unwrap();
    assert_eq!(last.data.as_ref().unwrap()["created_at"], "2026-10-15T00:00:00.000Z");
    assert!(rx.try_recv().is_ok(), "broadcast to connected clients");
    let _ = &app.router;
    let _ = &app.member_token;
    let _ = &app.admin_token;
}

// ---- wave 8 verifier defects ---------------------------------------------------------------

/// Import invites are real invites: one per invited person the chosen issues name (nobody
/// else), emailed with an acceptable link and listed as pending; when the person accepts,
/// what the import attributed to them (issues they reported, comments) becomes theirs.
#[tokio::test]
async fn import_invites_are_emailed_acceptable_and_reattribute_on_join() {
    let app = app();
    let (mailer, sent) = tangent_server::auth::Mailer::capture();
    let auth = tangent_server::auth::AuthConfig::new(Some("https://tangent.example".into()), "http://tangent.test", mailer);
    let router = tangent_server::router_full(app.store.clone(), tangent_server::compat::Config::new("http://tangent.test"), auth);
    let call = |method: &str, path: &str, token: Option<&str>, body: Option<Value>| {
        let mut req = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let req = req.body(body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty)).unwrap();
        let r = router.clone();
        async move {
            let res = r.oneshot(req).await.unwrap();
            let st = res.status();
            let bytes = res.into_body().collect().await.unwrap().to_bytes();
            (st, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
        }
    };
    let src = recorded("jira").await;
    let (st, review) = call("POST", "/api/imports", Some(&app.admin_token), Some(json!({"source": "jira", "site": src.base, "email": "ada@example.com", "token": "atl", "project": "ENG"}))).await;
    assert_eq!(st, StatusCode::CREATED, "{review}");
    let people = review["people"].as_array().unwrap();
    let pid = |n: &str| people.iter().find(|p| p["name"] == n).unwrap()["id"].as_str().unwrap().to_string();
    let id = review["id"].as_str().unwrap().to_string();
    // Carl appears only on ENG-3, which is left out: he is not invited.
    let chosen: Vec<&str> = review["issues"].as_array().unwrap().iter().filter(|i| i["key"] != "ENG-3").map(|i| i["id"].as_str().unwrap()).collect();
    let body = json!({
        "new_team": {"name": "Engineering", "key": "ENG"}, "issue_ids": chosen, "stale": "keep",
        "users": { pid("Bob Builder"): {"action": "invite", "email": "bob@example.com"}, pid("Carl Contractor"): {"action": "invite", "email": "carl@example.com"} },
    });
    let (st, done) = call("POST", &format!("/api/imports/{id}/run"), Some(&app.admin_token), Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{done}");
    assert_eq!(done["summary"]["invited"], json!(["bob@example.com"]), "{done}");
    let invites = done["invites"].as_array().unwrap_or_else(|| panic!("the run returns the invites it sent: {done}"));
    assert_eq!(invites.len(), 1);
    assert_eq!((invites[0]["email"].as_str(), invites[0]["email_sent"].as_bool()), (Some("bob@example.com"), Some(true)));
    let link = invites[0]["link"].as_str().unwrap().to_string();
    assert!(link.starts_with("https://tangent.example/invite/tangent_inv_"), "{link}");
    let mail = sent.lock().unwrap().clone();
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0].to, "bob@example.com");
    assert!(mail[0].body.contains(&link), "the email carries the link: {}", mail[0].body);
    assert_eq!(app.one("SELECT COUNT(*) FROM invites WHERE email = 'carl@example.com'"), 0);
    let (_, pending) = call("GET", "/api/invites", Some(&app.admin_token), None).await;
    let emails: Vec<&str> = pending["invites"].as_array().unwrap().iter().map(|i| i["email"].as_str().unwrap()).collect();
    assert_eq!(emails, ["bob@example.com"], "listed under pending invites");
    let story = app.issue("Add retry to sync");
    assert_eq!(story["created_as"]["name"], "Bob Builder");

    // Bob accepts: his imported issue and comment are his now.
    let code = link.rsplit('/').next().unwrap();
    let (st, joined) = call("POST", &format!("/api/invites/{code}/accept"), None, Some(json!({"name": "Bob Builder"}))).await;
    assert_eq!(st, StatusCode::OK, "{joined}");
    let bob = joined["user"]["id"].as_str().unwrap().to_string();
    let story = app.issue("Add retry to sync");
    assert_eq!(story["creator_id"], bob.as_str(), "{story}");
    assert!(story["created_as"].is_null(), "{story}");
    let c = app.q(&format!("SELECT user_id, created_as FROM comments WHERE issue_id = '{}'", story["id"].as_str().unwrap()));
    assert_eq!((c[0][0].clone(), c[0][1].clone()), (json!(bob), Value::Null));
    assert_eq!(app.one(&format!("SELECT COUNT(*) FROM team_members WHERE user_id = '{bob}' AND team_id = '{}'", story["team_id"].as_str().unwrap())), 1);
}

/// Jira credentials go only to the Jira site's own https host: an attachment elsewhere is
/// fetched without them.
#[tokio::test]
async fn jira_attachments_on_other_hosts_get_no_credentials() {
    let app = app();
    let src = recorded("jira").await;
    let text = std::fs::read_to_string(format!("{}/export.csv", fixture_dir("jira_csv")))
        .unwrap()
        .replace("https://acme.atlassian.net/secure/attachment/50001/mock.png", &format!("{}/secure/attachment/30001/log.txt", src.base));
    let i = input(json!({"source": "jira_csv", "csv": text, "site": "https://acme.atlassian.net", "email": "ada@example.com", "token": "atl-secret"}));
    let b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    let seen = src.seen.lock().unwrap().clone();
    let fetch = seen.iter().find(|s| s.contains("/secure/attachment/30001/log.txt")).expect("the attachment was fetched");
    assert!(fetch.ends_with("auth="), "no credentials to another host: {fetch}");
    let pay = b.issues.iter().find(|x| x.title == "Apple Pay button").unwrap();
    assert!(pay.files[0].file_id.is_some(), "still copied, without credentials");
}

/// Two runs of one import at the same time: exactly one imports, the other is refused.
#[test]
fn concurrent_runs_import_once() {
    let app = app();
    let text = std::fs::read_to_string(format!("{}/export.csv", fixture_dir("jira_csv"))).unwrap();
    let b = imports::csv::jira(&text, Some("https://acme.atlassian.net")).unwrap();
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let team = app.one("SELECT id FROM teams WHERE key = 'CORE'").as_str().unwrap().to_string();
    let opts = Options::parse(json!({"team_id": team, "include": "all", "stale": "keep"}).as_object().unwrap()).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let results: Vec<_> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..2)
            .map(|_| {
                s.spawn(|| {
                    barrier.wait();
                    imports::run(&app.store, &id, &app.admin, &opts)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let ok = results.iter().filter(|r| r.is_ok()).count();
    let refused: Vec<_> = results.iter().filter_map(|r| r.as_ref().err()).collect();
    assert_eq!(ok, 1, "{results:?}");
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].0, StatusCode::CONFLICT, "{:?}", refused[0]);
    assert_eq!(app.one(&format!("SELECT COUNT(*) FROM issues WHERE team_id = '{team}' AND title = 'Apple Pay button'")), 1, "imported once");
    // A failed run goes back to review and can be run again.
    let id2 = imports::save(&app.store, &app.admin, &b).unwrap();
    let bad = Options::parse(json!({"team_id": "no-such-team"}).as_object().unwrap()).unwrap();
    assert!(imports::run(&app.store, &id2, &app.admin, &bad).is_err());
    assert_eq!(app.one(&format!("SELECT status FROM imports WHERE id = '{id2}'")), "review");
}

/// One is singular in what the import command prints.
#[test]
fn the_import_summary_says_1_issue() {
    let out = json!({"id": "imp-1", "team": {"key": "ENG"}, "summary": {"issues": 1, "labels": 1, "skipped_existing": 0}});
    assert_eq!(imports::summary_line(&out, "ENG"), format!("Imported 1 issue into ENG (0 skipped as already imported, 1 label created). Undo within {} days: import imp-1", imports::UNDO_DAYS));
    let out = json!({"id": "imp-2", "team": {"key": "ENG"}, "summary": {"issues": 3, "labels": 0, "skipped_existing": 2}});
    assert!(imports::summary_line(&out, "ENG").starts_with("Imported 3 issues into ENG (2 skipped as already imported, 0 labels created)."));
}

/// An importer's source address (`base_url`, or Jira's `site`) can't point inside the server's
/// network unless the operator allows it; nothing is fetched from it.
#[tokio::test]
async fn importer_source_addresses_inside_the_network_are_refused() {
    let app = app();
    app.store.set_allow_private_outbound(false);
    let src = recorded("jira").await;
    let cases = [
        json!({"source": "jira", "site": src.base, "email": "ada@example.com", "token": "atl", "project": "ENG"}),
        json!({"source": "linear", "base_url": "http://127.0.0.1:9", "token": "lin"}),
        json!({"source": "github", "base_url": "http://10.0.0.7/api", "token": "gh", "repo": "acme/app"}),
        json!({"source": "asana", "base_url": "http://localhost:9/api/1.0", "token": "as", "project": "1"}),
        json!({"source": "shortcut", "base_url": "http://169.254.169.254/api/v3", "token": "sc"}),
        json!({"source": "jira_csv", "csv": "Summary,Issue key\nX,ENG-1\n", "site": "http://10.0.0.9", "email": "ada@example.com", "token": "atl"}),
    ];
    for c in cases {
        let (st, out) = app.call("POST", "/api/imports", &app.admin_token, Some(c.clone())).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{c}: {out}");
        assert!(out.to_string().contains("TANGENT_ALLOW_PRIVATE_OUTBOUND"), "{c}: {out}");
    }
    assert!(src.seen.lock().unwrap().is_empty(), "nothing was fetched");
}

#[tokio::test]
async fn linear_team_templates_rebind_presets_and_survive_a_repeat_then_undo() {
    let app = app();
    let src = recorded("linear").await;
    let i = input(json!({"source":"linear", "base_url":src.base, "uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded", "team":"PLT"}));
    let b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let preview = imports::review(&app.store, &id, None).unwrap();
    assert_eq!(preview["counts"]["templates"], 5);
    assert!(preview["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("Unsupported intake")));
    let opts = Options::parse(&input(json!({"team_id":app.one("SELECT id FROM teams WHERE key='CORE'")}))).unwrap();
    let result = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    assert_eq!(result["summary"]["templates"], 4);
    assert!(result["summary"]["warning"].as_str().unwrap().contains("Former assignee"));
    assert_eq!(app.one("SELECT COUNT(*) FROM templates"), 2);
    let issue = app.issue("Rate limit the API");
    let fields: Value = serde_json::from_str(app.one("SELECT fields FROM templates WHERE name='API regression'").as_str().unwrap()).unwrap();
    assert_eq!(fields["project_id"], issue["project_id"]);
    assert_eq!(fields["milestone_id"], issue["milestone_id"]);
    assert_eq!(fields["state_id"], app.one("SELECT id FROM workflow_states WHERE name='Todo'"));
    assert_eq!(fields["estimate"], 3);
    assert_eq!(fields["label_ids"], json!([app.one("SELECT id FROM labels WHERE name='Feature'"),app.one("SELECT id FROM labels WHERE name='API'")]));
    assert_eq!(app.one("SELECT json_extract(children,'$[0].fields.label_ids[0]') FROM templates WHERE name='API regression'"), fields["label_ids"][1]);
    assert_eq!(app.one("SELECT json_extract(form,'$[0].maps_to') FROM templates WHERE name='Client request' AND kind='form'"), "title");
    assert_eq!(app.one("SELECT json_extract(form,'$[1].help') FROM templates WHERE name='Client request'"), "Include the expected response.");
    assert_eq!(app.one("SELECT title FROM document_templates"), "Engineering decision");
    assert_eq!(app.one("SELECT json_extract(issues,'$[1].template_id') FROM project_templates"), app.one("SELECT id FROM templates WHERE name='API regression'"));
    let repeat = imports::save(&app.store, &app.admin, &b).unwrap();
    assert_eq!(imports::run(&app.store, &repeat, &app.admin, &opts).unwrap()["summary"]["templates"], 0);
    imports::undo(&app.store, &repeat, &app.admin).unwrap();
    assert_eq!(app.one("SELECT COUNT(*) FROM templates"), 2);
    imports::undo(&app.store, &id, &app.admin).unwrap();
    for entity in ["templates","document_templates","project_templates"] {
        assert_eq!(app.one(&format!("SELECT COUNT(*) FROM {entity}")), 0);
    }
}

#[tokio::test]
async fn linear_workspace_views_follow_destination_teams_without_widening_access() {
    let app = app();
    let src = recorded("linear").await;
    let i = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"all"}));
    let b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let preview = imports::review(&app.store, &id, None).unwrap();
    assert_eq!(preview["counts"]["workspace_views"], 4);
    assert_eq!(preview["counts"]["views"], 8);
    assert_eq!(preview["counts"]["shared_boards"], 3);
    let opts = Options::parse(&input(json!({
        "new_team":{"name":"Engineering","key":"ENG"},
        "more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}}
    }))).unwrap();
    let result = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    assert_eq!(result["summary"]["workspace_views"], 3, "{result}");
    assert_eq!(result["summary"]["views"], 6);
    assert!(result["summary"]["warning"].as_str().unwrap().contains("Outside project"));
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name IN ('Personal','Roadmap','Hidden team','Outside project','Foreign status')"), 0);
    let boot = app.store.bootstrap_for(&app.admin).unwrap();
    let views = boot["entities"]["views"].as_array().unwrap();
    let view = |name: &str| views.iter().find(|v| v["name"] == name).unwrap();
    let boards = result["summary"]["shared_boards"].as_array().unwrap();
    assert_eq!(boards.len(),2);
    assert!(boards.contains(&view("Todo across teams")["id"]) && boards.contains(&view("Web board")["id"]));
    let team = &view("Web board")["display"];
    assert_eq!(team["layout"], "board");
    assert_eq!(team["showEmptyGroups"], true);
    assert_eq!(team["showEmptyGroupsList"], false);
    assert_eq!(team["showEmptyGroupsBoard"], true);
    assert_eq!(team["ordering"], "title");
    let shared = &view("Todo across teams")["display"];
    assert_eq!(shared["subGrouping"], "team");
    assert_eq!(shared["showEmptySubGroupsBoard"],true);
    assert_eq!(shared["showEmptySubGroupsList"],false);
    assert_eq!(shared["reverse"], false);
    assert_eq!(shared["fields"],json!(["priority","identifier","status","labels","assignee","project"]));
    let list = &view("Platform features")["display"];
    assert_eq!(list["ordering"], "updated");
    assert_eq!(list["reverse"], true);
    assert_eq!(list["completed"], "none");
    assert_eq!(list["nestSubIssues"], true);
    assert_eq!(view("Launch work")["display"],json!({}));
    let snap = tangent_server::viewfilter::Snapshot::from_entities(&boot["entities"], Some(&app.admin));
    let get = |name| {
        let raw = app.one(&format!("SELECT filters FROM views WHERE name='{name}' AND team_id IS NULL AND shared=1"));
        tangent_server::viewfilter::ViewFilter::parse(&serde_json::from_str(raw.as_str().unwrap()).unwrap()).unwrap()
    };
    let matches = |name| {
        let mut found = snap.matching(&get(name), tangent_server::time::system_ms(), &jiff::tz::TimeZone::UTC);
        found.sort();
        found
    };
    let mut expected = vec![app.issue("Rate limit the API")["id"].clone(), app.issue("Show rate limit errors")["id"].clone()];
    expected.sort_by_key(|id| id.to_string());
    assert_eq!(json!(matches("Launch work")), json!(expected));
    assert_eq!(json!(matches("Client queue")), json!([app.issue("Show rate limit errors")["id"]]));
    assert_eq!(matches("Todo across teams").len(), 2);
    let mut unrelated = app.issue("Show rate limit errors");
    unrelated["team_id"] = app.one("SELECT id FROM teams WHERE key='CORE'");
    assert!(!get("Launch work").matches(&unrelated, &snap, tangent_server::time::system_ms(), &jiff::tz::TimeZone::UTC));
    let repeat = imports::save(&app.store, &app.admin, &b).unwrap();
    let opts = Options::parse(&input(json!({"team_id":app.one("SELECT id FROM teams WHERE key='ENG'"),
        "more_teams":{"WEB":{"team_id":app.one("SELECT id FROM teams WHERE key='CLI'")}}}))).unwrap();
    assert_eq!(imports::run(&app.store, &repeat, &app.admin, &opts).unwrap()["summary"]["views"], 0);
    imports::undo(&app.store, &repeat, &app.admin).unwrap();
    assert_eq!(matches("Launch work").len(), 2);
    imports::undo(&app.store, &id, &app.admin).unwrap();
    assert_eq!(app.one("SELECT COUNT(*) FROM views WHERE name IN ('Launch work','Client queue','Todo across teams')"), 0);
}

#[tokio::test]
async fn linear_invite_acceptance_covers_each_new_team_and_leaves_prior_invitations_alone() {
    for (source_role, destination_role) in [("admin", "member"), ("owner", "member"), ("guest", "guest")] {
        check_imported_membership(source_role, destination_role).await;
    }
}

async fn check_imported_membership(source_role: &str, destination_role: &str) {
    let mut app = app();
    let (mailer, _) = tangent_server::auth::Mailer::capture();
    let auth = tangent_server::auth::AuthConfig::new(None, "http://tangent.test", mailer);
    app.router = tangent_server::router_full(app.store.clone(), tangent_server::compat::Config::new("http://tangent.test"), auth);
    let src = recorded("linear").await;
    let i = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),"token":"lin_api_recorded","team":"all"}));
    let mut b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    b.people.iter_mut().find(|p| p.id == "u-eve").unwrap().role = Some(source_role.to_string());
    // A pre-existing guest invitation without Platform access cannot
    // receive a pending lead assignment, even on a public team.
    b.projects[0].lead = Some("u-gus".into());
    let (status, _) = app.call("POST", "/api/invites", &app.admin_token, Some(json!({"emails":["gus@example.com"], "role":"guest"}))).await;
    assert!(status.is_success(), "{status}");
    let before = app.one("SELECT team_ids FROM invites WHERE email='gus@example.com'");
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let opts = Options::parse(&input(json!({
        "new_team":{"name":"Platform","key":"PLT"},
        "users":{"u-eve":{"action":"invite","email":"eve@example.com"}, "u-gus":{"action":"invite","email":"gus@example.com"}}
    }))).unwrap();
    let (outcome, invited) = imports::run_inviting(&app.store, &id, &app.admin, &opts).unwrap();
    assert_eq!(invited.len(), 1);
    assert_eq!(invited[0].email, "eve@example.com");
    assert!(outcome["summary"]["warning"].as_str().unwrap().contains("left without a lead"));
    assert_eq!(app.one("SELECT team_ids FROM invites WHERE email='gus@example.com'"), before);
    assert_eq!(app.one("SELECT count(*) FROM projects WHERE pending_lead_email='gus@example.com'"), 0);
    let (status, joined) = app.call("POST", &format!("/api/invites/{}/accept", invited[0].code), "", Some(json!({"name":"Eve Engineer"}))).await;
    assert_eq!(status, StatusCode::OK, "{joined}");
    assert_eq!(joined["user"]["role"], destination_role);
    let eve = joined["user"]["id"].as_str().unwrap();
    let teams = app.q(&format!("SELECT t.key FROM teams t JOIN team_members m ON m.team_id=t.id WHERE m.user_id='{eve}' ORDER BY t.key"));
    assert_eq!(teams, vec![vec![json!("PLT")],vec![json!("WEB")]]);
    assert_eq!(app.issue("Rate limit the API")["assignee_id"], eve);
    assert_eq!(app.issue("Show rate limit errors")["creator_id"], eve);
    assert_eq!(app.one("SELECT user_id FROM comments WHERE body='We should include the retry interval.'"), eve);
}

#[tokio::test]
async fn linear_private_views_sync_only_to_the_matched_owner_and_follow_undo() {
    let app = app();
    let src = recorded("linear").await;
    let i = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"all","private_views":true}));
    let b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let preview = imports::review(&app.store, &id, None).unwrap();
    assert_eq!(preview["counts"]["private_views"], 6);
    let opts = Options::parse(&input(json!({
        "new_team":{"name":"Platform","key":"PLT"},
        "users":{"u-eve":{"action":"invite","email":"eve@example.com"},"u-gus":{"action":"invite","email":"gus@example.com"}}
    }))).unwrap();
    let (result, invited) = imports::run_inviting(&app.store, &id, &app.admin, &opts).unwrap();
    for name in ["Private escalations", "Unmapped queue", "Hidden filter", "Web follow-ups",
                 "My release checklist", "Guest notes", "Foreign filters"] {
        assert!(!preview.to_string().contains(name) && !result.to_string().contains(name), "{name}");
    }
    assert_eq!(result["summary"]["private_views"], 1);
    assert_eq!(preview["counts"]["shared_boards"],3);
    assert_eq!(result["summary"]["shared_boards"].as_array().unwrap().len(),2);
    assert_eq!(app.one("SELECT json_extract(display,'$.grouping') FROM views WHERE name='Private escalations'"),"assignee");
    let personal = app.one("SELECT id FROM views WHERE name='Private escalations'");
    assert!(!result["summary"]["shared_boards"].as_array().unwrap().contains(&personal));
    assert_eq!(result["summary"]["views"], 7);
    assert_eq!(result["summary"]["pending_private_views"], 2);
    assert_eq!(result["summary"]["skipped_private_views"], 3);
    let views = |user| app.store.bootstrap_for(user).unwrap()["entities"]["views"].to_string();
    assert!(views(&app.admin).contains("Private escalations"));
    assert!(!views(&app.member).contains("Private escalations"));
    assert_eq!(app.one("SELECT count(*) FROM ops WHERE entity='views' AND (data LIKE '%Web follow-ups%' OR data LIKE '%My release checklist%')"), 0);
    let repeat = imports::save(&app.store, &app.admin, &b).unwrap();
    let again = Options::parse(&input(json!({"team_id":app.one("SELECT id FROM teams WHERE key='PLT'"),
        "more_teams":{"WEB":{"team_id":app.one("SELECT id FROM teams WHERE key='WEB'")}},
        "users":{"u-eve":{"action":"invite","email":"eve@example.com"}}
    }))).unwrap();
    let second = imports::run(&app.store, &repeat, &app.admin, &again).unwrap();
    assert_eq!(second["summary"]["views"], 0);
    assert_eq!(second["summary"]["pending_private_views"], 0);
    imports::undo(&app.store, &repeat, &app.admin).unwrap();
    assert_eq!(app.one("SELECT count(*) FROM import_pending_views"), 2);

    let invite = invited.iter().find(|i| i.email == "eve@example.com").unwrap();
    let (status, joined) = app.call("POST", &format!("/api/invites/{}/accept", invite.code), "", Some(json!({"name":"Eve Engineer"}))).await;
    assert_eq!(status, StatusCode::OK, "{joined}");
    let eve = joined["user"]["id"].as_str().unwrap();
    assert_eq!(app.one("SELECT count(*) FROM import_pending_views"), 0);
    assert_eq!(app.one(&format!("SELECT count(*) FROM views WHERE owner_id='{eve}' AND shared=0")), 2);
    for name in ["Web follow-ups", "My release checklist"] {
        assert!(views(eve).contains(name));
        assert!(!views(&app.admin).contains(name) && !views(&app.member).contains(name));
    }
    assert!(!views(eve).contains("Private escalations"));
    let owner_boot = app.store.bootstrap_for(eve).unwrap();
    let delivered = owner_boot["entities"]["views"].as_array().unwrap().iter().find(|v| v["name"] == "Web follow-ups").unwrap();
    assert_eq!(delivered["display"]["layout"], "board");
    assert_eq!(delivered["display"]["ordering"], "dueDate");
    assert_eq!(delivered["display"]["reverse"], true);
    assert!(!delivered["display"]["fields"].as_array().unwrap().contains(&json!("labels")));
    assert!(app.one("SELECT filters FROM views WHERE name='Web follow-ups'").as_str().unwrap().contains(eve));
    imports::undo(&app.store, &id, &app.admin).unwrap();
    assert!(!views(eve).contains("Web follow-ups") && !views(eve).contains("My release checklist"));
    assert!(!views(&app.admin).contains("Private escalations"));
}

#[tokio::test]
async fn linear_private_views_reject_substitute_owners_and_cancel_pending_delivery_on_undo() {
    let app = app();
    let src = recorded("linear").await;
    let i = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"all","private_views":true}));
    let b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let opts = Options::parse(&input(json!({
        "new_team":{"name":"Platform","key":"PLT"},
        "users":{"u-ada":{"action":"member","user_id":app.member},"u-eve":{"action":"invite","email":"eve@example.com"}}
    }))).unwrap();
    let (result, _) = imports::run_inviting(&app.store, &id, &app.admin, &opts).unwrap();
    assert_eq!(result["summary"]["private_views"], 0);
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name='Private escalations'"), 0);
    assert_eq!(app.one("SELECT count(*) FROM import_pending_views"), 2);
    imports::undo(&app.store, &id, &app.admin).unwrap();
    assert_eq!(app.one("SELECT count(*) FROM import_pending_views"), 0);
}

#[tokio::test]
async fn linear_private_views_require_an_unambiguous_email_and_respect_team_selection() {
    let app = app();
    let src = recorded("linear").await;
    let i = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"PLT","private_views":true}));
    let mut b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    let mut other = b.people.iter().find(|p| p.id == "u-ada").unwrap().clone();
    other.id = "other-ada".to_owned();
    other.email = Some("ADA@example.com".to_owned());
    b.people.push(other);
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let preview = imports::review(&app.store, &id, None).unwrap();
    assert_eq!(preview["counts"]["workspace_views"], 0);
    assert_eq!(preview["counts"]["private_views"], 2);
    let opts = Options::parse(&input(json!({"new_team":{"name":"Platform","key":"PLT"}}))).unwrap();
    let result = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    assert_eq!(result["summary"]["private_views"], 0);
    assert_eq!(result["summary"]["skipped_private_views"], 2);
    assert_eq!(app.one("SELECT count(*) FROM views WHERE shared=0"), 0);
}

#[tokio::test]
async fn linear_team_picker_is_admin_only_read_only_and_checks_selected_ids_before_import() {
    let app = app();
    let src = recorded("linear").await;
    let picker = "/api/imports/linear/teams";
    let mut body = json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),"token":"lin_api_recorded"});
    let (status, _) = app.call("POST", picker, &app.member_token, Some(body.clone())).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(src.seen.lock().unwrap().is_empty());
    let (status, reply) = app.call("POST", picker, &app.admin_token, Some(body.clone())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply, json!({"teams":[{"id":"t-plat","key":"PLT","name":"Platform","visibility":"public"},{"id":"t-web","key":"WEB","name":"Web","visibility":"public"}]}));
    assert_eq!(src.seen.lock().unwrap().len(), 2);
    assert_eq!(app.one("SELECT count(*) FROM imports"), 0);

    for (selected, scope) in [(json!([]), "selected"), (json!(["t-web","t-web"]), "selected"),
                               (json!(["t-gone"]), "selected"), (json!(["t-plat"]), "all")] {
        body["team_ids"] = selected;
        body["team"] = json!(scope);
        let (status, _) = app.call("POST", "/api/imports", &app.admin_token, Some(body.clone())).await;
        assert!(!status.is_success(), "{body}");
    }
    assert_eq!(src.seen.lock().unwrap().len(), 10, "invalid selections must stop after team lookup");
    assert_eq!(app.one("SELECT count(*) FROM imports"), 0);
    body["team_ids"] = json!(["t-web"]);
    body["team"] = json!("selected");
    let (status, preview) = app.call("POST", "/api/imports", &app.admin_token, Some(body.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "{preview}");
    assert_eq!(preview["suggested_team"]["key"], "WEB");
    assert_eq!(preview["counts"]["issues"], 1);
    assert_eq!(preview["counts"]["workspace_views"], 0);
    assert_eq!(preview["more_teams"], json!([]));
    body["team_ids"] = json!(["t-plat","t-web"]);
    body["team"] = json!("all");
    let (status, preview) = app.call("POST", "/api/imports", &app.admin_token, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(preview["counts"]["workspace_views"], 4);
    assert_eq!(preview["more_teams"][0]["key"], "WEB");
    assert_eq!(app.one("SELECT count(*) FROM imports WHERE bundle LIKE '%lin_api_recorded%'"), 0);
}

#[tokio::test]
async fn linear_new_teams_preserve_custom_workflows_defaults_and_estimate_scales() {
    let app = app();
    let src = recorded("linear").await;
    let i = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"all"}));
    let mut b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    assert_eq!(b.view_names.as_ref().unwrap().states["s-verify"], "Verification");
    let issue = b.issues.iter_mut().find(|i| i.key.as_deref() == Some("PLT-7")).unwrap();
    issue.state = Some("Verification".into());
    issue.estimate = Some(4.0);
    b.views.push(imports::model::View {
        id: "custom".into(), name: "Ready for release".into(),
        filters: json!({"match":"all","conditions":[{"field":"status","op":"in","values":["Verification"]}]}),
        ..Default::default()
    });
    let output = run_new(&app, &b, "API", json!({"more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}}}));
    assert_eq!(output["workflows"][0]["default"], "Ready to build");
    assert_eq!(output["summary"]["workflow_statuses"], 14);
    assert_eq!(output["summary"]["workflows"], 2);
    let settings = app.q("SELECT t.key,s.name,t.triage_enabled,t.triage_require_priority,t.estimates_enabled,t.estimate_scale,t.estimate_extended,t.estimate_allow_zero
        FROM teams t JOIN workflow_states s ON t.default_state_id=s.id AND t.id=s.team_id ORDER BY t.key");
    assert_eq!(json!(settings), json!([["API","Ready to build",1,1,1,"linear",0,1],["CLI","Todo",0,0,1,"tshirt",1,0]]));
    assert_eq!(app.one("SELECT count(*) FROM workflow_states s JOIN teams t ON s.team_id=t.id WHERE t.key='CLI' AND s.type='triage'"), 0);
    assert_eq!(app.one("SELECT count(*) FROM workflow_states WHERE locked=1 AND name='Duplicate'"), 3);
    let stored = app.issue("Rate limit the API");
    assert_eq!(app.state(&stored), "Verification");
    assert_eq!(stored["estimate"], 4);
    assert_eq!(stored["state_id"], app.one("SELECT json_extract(filters,'$.conditions[0].values[0]') FROM views WHERE name='Ready for release'"));
    assert_eq!(app.one("SELECT description FROM workflow_states WHERE name='Verification' AND color='#bd68ed' AND position=4.5"), "Waiting for release sign-off.");
    assert_eq!(app.one("SELECT json_extract(fields,'$.state_id') FROM templates WHERE name='API regression'"),
               app.one("SELECT s.id FROM workflow_states s JOIN teams t ON s.team_id=t.id WHERE t.key='API' AND s.name='Todo'"));
    let api = stored["team_id"].as_str().unwrap();
    app.store.mutate(&app.admin, None, &[mm("issues","native-after","create",json!({"team_id":api,"title":"Started after the import"}))]).unwrap();
    assert_eq!(app.state(&app.issue("Started after the import")), "Ready to build");
    imports::undo(&app.store, output["id"].as_str().unwrap(), &app.admin).unwrap();
    assert_eq!(app.state(&app.issue("Started after the import")), "Ready to build");
}

#[tokio::test]
async fn linear_existing_teams_keep_their_workflow_and_completed_issues_stay_closed() {
    let app = app();
    let src = recorded("linear").await;
    let i = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"PLT"}));
    let mut b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    b.issues.iter_mut().find(|i| i.state_type == "completed").unwrap().state = Some("Todo".into());
    let sql = "SELECT id,name,type,position,color,description,locked FROM workflow_states ORDER BY id";
    let initial = app.q(sql);
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let opts = Options::parse(&input(json!({"team_id":app.one("SELECT id FROM teams WHERE key='CORE'")}))).unwrap();
    let out = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    assert!(out["summary"]["workflows"].is_null());
    assert_eq!(app.q(sql), initial);
    let done = b.issues.iter().find(|i| i.state_type == "completed").unwrap();
    assert_eq!(app.state(&app.issue(&done.title)), "Done");
}

/// Imports have to say what they leave out when an admin turned initiatives off.
fn initiatives_off(app: &App) {
    app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: false, updates_by_anyone: false })).unwrap();
}

async fn private_linear(app: &App) -> imports::model::Bundle {
    let src = recorded_with("linear", |file, data| {
        match file {
            "teams.json" => data["data"]["teams"]["nodes"][0]["visibility"] = json!("private"),
            "teams-next.json" => data["data"]["teams"]["nodes"][0]["visibility"] = json!("restricted"),
            "initiatives.json" => data["data"]["initiatives"]["nodes"][0]["leadTeam"] = json!({"id":"t-web","visibility":"restricted"}),
            _ => {}
        }
    }).await;
    let i = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"all"}));
    imports::fetch(&app.store, &app.admin, &i).await.unwrap()
}

#[tokio::test]
async fn linear_private_team_preflight_blocks_public_destinations_before_any_write() {
    let app = app();
    let b = private_linear(&app).await;
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let preview = imports::review(&app.store, &id, None).unwrap();
    assert_eq!(preview["workflows"][0]["member_count"], 2);
    assert_eq!(preview["workflows"][1]["visibility"], "restricted");
    let core = app.one("SELECT id FROM teams WHERE key='CORE'");
    for body in [
        json!({"team_id":core}),
        json!({"new_team":{"name":"Platform","key":"PLT"},"more_teams":{"WEB":{"team_id":core}}}),
    ] {
        let opts = Options::parse(&input(body)).unwrap();
        let (code, msg) = imports::run(&app.store, &id, &app.admin, &opts).unwrap_err();
        assert_eq!(code, StatusCode::BAD_REQUEST);
        assert!(msg.contains("private"), "{msg}");
        assert_eq!(app.one("SELECT count(*) FROM teams"), 1);
        assert_eq!(app.one("SELECT count(*) FROM import_items"), 0);
    }
    let mut old = serde_json::to_value(&b).unwrap();
    old["workflow"].as_object_mut().unwrap().remove("visibility");
    let legacy = serde_json::from_value(old).unwrap();
    let id = imports::save(&app.store, &app.admin, &legacy).unwrap();
    let opts = Options::parse(&input(json!({"new_team":{"name":"Platform","key":"PLT"}}))).unwrap();
    assert!(imports::run(&app.store, &id, &app.admin, &opts).unwrap_err().1.contains("visibility"));
}

#[tokio::test]
async fn linear_private_teams_only_add_matching_roster_members_and_keep_initiatives_scoped() {
    let app = app();
    app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    let b = private_linear(&app).await;
    let eve = app.store.create_user("Eve Engineer", Some("eve@example.com"), "#999999").unwrap();
    tangent_server::auth::set_role(&app.store, &eve, "member").unwrap();
    let out = run_new(&app, &b, "ENG", json!({
        "more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}},
        "users":{"u-ada":{"action":"member","user_id":app.member},"u-gus":{"action":"invite","email":"other@example.com"}}
    }));
    assert_eq!(app.one("SELECT count(*) FROM teams WHERE private=1 AND join_policy='invite'"), 2);
    assert_eq!(app.one("SELECT count(*) FROM invites"), 0);
    assert_eq!(app.issue("Rate limit the API")["assignee_id"], eve);
    assert_eq!(app.one("SELECT t.key FROM initiatives i JOIN teams t ON t.id=i.lead_team_id WHERE i.name='Scale the platform'"), "CLI");
    let member = app.store.bootstrap_for(&app.member).unwrap()["entities"].clone();
    let invited = app.store.bootstrap_for(&eve).unwrap()["entities"].clone();
    assert!(!member["issues"].to_string().contains("Rate limit the API"));
    assert!(!member["teams"].to_string().contains("Platform"));
    assert!(invited["issues"].to_string().contains("Rate limit the API"));
    assert!(!invited["issues"].to_string().contains("Show rate limit errors"));
    assert!(!invited["initiatives"].to_string().contains("Scale the platform"));
    assert!(!invited["documents"].to_string().contains("Platform strategy"));
    assert!(app.store.bootstrap_for(&app.admin).unwrap()["entities"]["initiatives"].to_string().contains("Scale the platform"));
    imports::undo(&app.store, out["id"].as_str().unwrap(), &app.admin).unwrap();
    assert!(!app.store.bootstrap_for(&eve).unwrap()["entities"]["issues"].to_string().contains("Rate limit the API"));
}

#[tokio::test]
async fn private_linear_review_is_not_visible_or_runnable_by_another_workspace_admin() {
    let app = app();
    tangent_server::auth::set_role(&app.store, &app.member, "admin").unwrap();
    let mut bundle = private_linear(&app).await;
    // The second team alone is sufficient to protect the complete review.
    let mut mixed = serde_json::to_value(&bundle).unwrap();
    mixed["workflow"]["visibility"] = json!("public");
    bundle = serde_json::from_value(mixed).unwrap();
    let id = imports::save(&app.store, &app.admin, &bundle).unwrap();
    let path = format!("/api/imports/{id}");
    let (status, recent) = app.call("GET", "/api/imports", &app.member_token, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(recent["imports"], json!([]));
    let (status, _) = app.call("GET", &path, &app.admin_token, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = app.call("GET", &path, &app.member_token, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let new_team = json!({"new_team":{"name":"Other","key":"OTH"}});
    for action in ["run", "undo"] {
        let (status, _) = app.call("POST", &format!("{path}/{action}"), &app.member_token, Some(new_team.clone())).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    assert_eq!(app.one("SELECT status FROM imports"), "review");
}

#[tokio::test]
async fn private_linear_import_into_an_existing_private_team_does_not_expand_its_roster() {
    let app = app();
    let b = private_linear(&app).await;
    let (team, _) = seed::create_team(&app.store, &app.admin, "PRV", "Private", "#123456").unwrap();
    app.store.mutate(&app.admin, None, &[mm("teams", &team, "update", json!({"private":true}))]).unwrap();
    let eve = app.store.create_user("Eve Engineer", Some("eve@example.com"), "#999999").unwrap();
    tangent_server::auth::set_role(&app.store, &eve, "member").unwrap();
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let opts = Options::parse(&input(json!({"team_id":team,"users":{"u-eve":{"action":"member","user_id":eve}}}))).unwrap();
    imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    assert_eq!(app.one(&format!("SELECT count(*) FROM team_members WHERE team_id='{team}'")), 1);
    assert!(app.issue("Rate limit the API")["assignee_id"].is_null());
    // The initiative belongs to a private team. It and its document exist, but not for Eve.
    assert_eq!(app.one("SELECT count(*) FROM documents WHERE title='Platform strategy'"), 1);
    assert_eq!(app.one("SELECT count(*) FROM initiatives"), 1);
    let sees = |user: &str| app.store.bootstrap_for(user).unwrap()["entities"].clone();
    assert_eq!(sees(&app.admin)["initiatives"].as_array().unwrap().len(), 1);
    assert_eq!(sees(&eve)["initiatives"], json!([]));
    assert!(!sees(&eve).to_string().contains("Platform strategy"));
    assert!(!sees(&eve)["issues"].to_string().contains("Rate limit the API"));
}

#[tokio::test]
async fn linear_team_visibility_and_members_must_be_available_before_review() {
    let app = app();
    for (source, expected) in [
        (recorded_with("linear", |file, data| {
            if file == "teams.json" {
                data["data"]["teams"]["nodes"][0]["visibility"] = Value::Null;
            }
        }).await, "visibility"),
        (recorded_with("linear", |file, data| {
            if file == "teams.json" {
                data["data"]["teams"]["nodes"][0]["visibility"] = json!("private");
            }
            if file == "team-members-plt-next.json" {
                data["data"]["team"]["members"]["nodes"][0]["id"] = Value::Null;
            }
        }).await, "member ID")
    ] {
        let body = input(json!({"source":"linear","base_url":source.base,"token":"lin_api_recorded","team":"PLT"}));
        let (_, problem) = imports::fetch(&app.store, &app.admin, &body).await.unwrap_err();
        assert!(problem.contains(expected), "{problem}");
    }
    assert_eq!(app.one("SELECT count(*) FROM imports"), 0);
}

#[tokio::test]
async fn linear_private_roster_includes_quiet_people_but_never_ambiguous_addresses() {
    let app = app();
    let mut b = private_linear(&app).await;
    let eve = app.store.create_user("Eve Engineer", Some("eve@example.com"), "#999999").unwrap();
    tangent_server::auth::set_role(&app.store, &eve, "member").unwrap();
    b.issues.clear();
    b.docs.clear();
    b.projects.clear();
    b.initiatives.clear();
    b.views.clear();
    b.templates.clear();
    b.more_teams.clear();
    run_new(&app, &b, "PRV", json!({}));
    assert_eq!(app.one(&format!("SELECT count(*) FROM team_members m JOIN teams t ON m.team_id=t.id WHERE t.key='PRV' AND m.user_id='{eve}'")), 1);
    let mut other = b.people.iter().find(|p| p.id == "u-eve").unwrap().clone();
    other.id = "duplicate".into();
    b.people.push(other);
    run_new(&app, &b, "LCK", json!({}));
    assert_eq!(app.one("SELECT count(*) FROM team_members m JOIN teams t ON m.team_id=t.id WHERE t.key='LCK'"), 1);
}

fn nested_linear(file: &str, data: &mut Value) {
    match file {
        "teams.json" => data["data"]["teams"]["nodes"][0]["visibility"] = json!("private"),
        "teams-next.json" => {
            let team = &mut data["data"]["teams"]["nodes"][0];
            team["visibility"] = json!("restricted");
            team["parent"] = json!({"id":"t-plat"});
            team["inheritWorkflowStatuses"] = json!(true);
            team["inheritIssueEstimation"] = json!(true);
            team["triageEnabled"] = json!(true);
            team["requirePriorityToLeaveTriage"] = json!(true);
            team["issueEstimationType"] = json!("linear");
            team["issueEstimationExtended"] = json!(false);
            team["issueEstimationAllowZero"] = json!(true);
        }
        "team-states-web.json" => {
            let mut states = vec![];
            for page in ["team-states-plt", "team-states-plt-next"] {
                let path = format!("{}/{page}.json", fixture_dir("linear"));
                let page: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                for mut state in page["data"]["team"]["states"]["nodes"].as_array().unwrap().iter().cloned() {
                    state["id"] = if state["name"] == "Todo" { json!("s-todo") } else { json!(format!("web-{}",state["id"].as_str().unwrap())) };
                    states.push(state);
                }
            }
            data["data"]["team"]["states"]["nodes"] = json!(states);
        }
        "team-members-plt-next.json" => data["data"]["team"]["members"]["nodes"] = json!([{"id":"u-eve"},{"id":"u-gus"}]),
        _ => {}
    }
}

async fn hierarchy_source(app: &App, selection: &str, edit: fn(&str, &mut Value)) -> Result<imports::model::Bundle, String> {
    let src = recorded_with("linear", edit).await;
    let body = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":selection}));
    imports::fetch(&app.store, &app.admin, &body).await.map_err(|(_, reason)| reason)
}

#[tokio::test]
async fn linear_nested_teams_follow_renames_and_keep_child_references() {
    let app = app();
    let b = hierarchy_source(&app, "WEB,PLT", nested_linear).await.unwrap();
    let out = run_new(&app, &b, "CLI", json!({
        "more_teams":{"PLT":{"new_team":{"name":"Engineering","key":"ENG"}}},
        "users":{"u-gus":{"action":"invite","email":"gus@example.com"}}
    }));
    assert_eq!(out["workflows"][0]["parent_key"], "PLT");
    assert_eq!(out["summary"]["subteams"], 1, "{}",out["summary"]);
    assert_eq!(json!(app.q("SELECT p.key,c.private,c.subteam_access,c.join_policy,c.inherit_workflow,c.inherit_estimates
        FROM teams c JOIN teams p ON p.id=c.parent_team_id WHERE c.key='CLI'")),json!([["ENG",1,"restricted","open",1,1]]));
    assert_eq!(app.one("SELECT json_array_length(team_ids) FROM invites WHERE email='gus@example.com'"), 2);
    let child = app.issue("Show rate limit errors");
    assert_eq!(app.state(&child), "Todo");
    assert_eq!(app.one("SELECT count(*) FROM issues i, json_each(i.label_ids) j JOIN labels l ON j.value=l.id
        WHERE i.title='Show rate limit errors' AND l.team_id=i.team_id AND l.name='Imported (CLI)'"), 1);
    let parent = app.one("SELECT s.id FROM workflow_states s JOIN teams t ON t.id=s.team_id WHERE t.key='ENG' AND s.name='Todo'");
    app.store.mutate(&app.admin, None, &[mm("workflow_states",parent.as_str().unwrap(),"update",json!({"name":"Accepted"}))]).unwrap();
    assert_eq!(app.state(&child),"Accepted");
    assert_eq!(app.one("SELECT count(*) FROM teams WHERE parent_team_id IS NOT NULL"), 1);
    imports::undo(&app.store,out["id"].as_str().unwrap(),&app.admin).unwrap();
    assert_eq!(app.one("SELECT count(*) FROM labels WHERE name LIKE 'Imported%'"),0);
}

#[tokio::test]
async fn linear_private_parent_never_gains_members_from_a_different_roster() {
    let app = app();
    let b = hierarchy_source(&app, "all", |file,data| {
        if file != "team-members-plt-next.json" { nested_linear(file,data); }
    }).await.unwrap();
    let out = run_new(&app, &b, "ENG", json!({"users":{"u-gus":{"action":"invite","email":"gus@example.com"}}}));
    assert!(out["workflows"][1]["hierarchy_note"].as_str().unwrap().contains("private parent"));
    assert_eq!(app.one("SELECT count(*) FROM teams WHERE parent_team_id IS NOT NULL"),0);
    assert_eq!(app.one("SELECT t.key FROM invites i,json_each(i.team_ids) j JOIN teams t ON t.id=j.value WHERE i.email='gus@example.com'"),"WEB");
    assert_eq!(app.one("SELECT json_array_length(team_ids) FROM invites WHERE email='gus@example.com'"),1);
    assert_eq!(app.one("SELECT join_policy FROM teams WHERE key='WEB'"),"invite");
}

#[tokio::test]
async fn linear_omitted_parent_keeps_restricted_child_private_and_cycles_fail_review() {
    let app = app();
    let b = hierarchy_source(&app,"WEB",nested_linear).await.unwrap();
    let out = run_new(&app,&b,"CLI",json!({}));
    assert_eq!(out["workflows"][0]["hierarchy_note"],"Parent outside this import");
    assert_eq!(app.one("SELECT count(*) FROM teams WHERE key='CLI' AND parent_team_id IS NULL AND private=1 AND join_policy='invite'"),1);
    let result = hierarchy_source(&app,"all",|file,data| {
        nested_linear(file,data);
        if file=="teams.json" { data["data"]["teams"]["nodes"][0]["parent"]=json!({"id":"t-web"}); }
    }).await;
    assert!(result.err().unwrap().contains("cycle"));
}

fn public_linear_child(file: &str, data: &mut Value) {
    if file == "teams-next.json" {
        data["data"]["teams"]["nodes"][0]["parent"] = json!({"id":"t-plat"});
    }
}

#[tokio::test]
async fn linear_public_parent_includes_child_invites_and_repeat_import_reuses_renamed_labels() {
    let app = app();
    // Source identity includes the endpoint. Reuse the same server for the second pull.
    let src = recorded_with("linear", public_linear_child).await;
    let request = |selection: &str| input(json!({"source":"linear","base_url":src.base,
        "uploads_url":format!("{}/uploads",src.base),"token":"lin_api_recorded","team":selection}));
    let mut b = imports::fetch(&app.store, &app.admin, &request("all")).await.unwrap();
    let mut person = b.people[0].clone();
    person.id = "child-only".into();
    person.email = Some("child@example.com".into());
    b.people.push(person);
    b.more_teams[0].issues[0].creator = Some("child-only".into());
    let out = run_new(&app,&b,"ENG",json!({"users":{"child-only":{"action":"invite","email":"child@example.com"}}}));
    assert_eq!(out["summary"]["subteams"],1, "{}",out["summary"]);
    assert_eq!(app.one("SELECT json_array_length(team_ids) FROM invites WHERE email='child@example.com'"),2);
    assert_eq!(app.one("SELECT count(*) FROM teams WHERE key='WEB' AND inherit_workflow=0 AND inherit_estimates=0 AND estimate_scale='tshirt'"),1);
    let label = app.one("SELECT id FROM labels WHERE name='Imported (WEB)'");
    assert!(!label.is_null());
    let mut more = imports::fetch(&app.store, &app.admin, &request("WEB")).await.unwrap();
    assert_eq!(b.more_teams[0].scope, more.scope);
    more.issues.push(imports::model::Issue {id:"next".into(),title:"Another web issue".into(),state_type:"unstarted".into(), ..Default::default()});
    let id = imports::save(&app.store,&app.admin,&more).unwrap();
    let opts = Options::parse(&input(json!({"team_id":app.one("SELECT id FROM teams WHERE key='WEB'")}))).unwrap();
    let repeat = imports::run(&app.store,&id,&app.admin,&opts).unwrap();
    assert_eq!(repeat["summary"]["issues"],1);
    assert_eq!(repeat["summary"]["skipped_existing"],1);
    assert_eq!(app.issue("Another web issue")["label_ids"],json!([label]));
    assert_eq!(app.one("SELECT count(*) FROM labels WHERE name LIKE 'Imported%'"),2);
}

#[tokio::test]
async fn linear_existing_parent_does_not_adopt_new_children() {
    let app = app();
    let b = hierarchy_source(&app,"all",public_linear_child).await.unwrap();
    let id = imports::save(&app.store,&app.admin,&b).unwrap();
    let opts = Options::parse(&input(json!({"team_id":app.one("SELECT id FROM teams WHERE key='CORE'")}))).unwrap();
    let result = imports::run(&app.store,&id,&app.admin,&opts).unwrap();
    assert!(result["summary"]["subteams"].is_null());
    assert_eq!(app.one("SELECT count(*) FROM teams WHERE key='WEB' AND parent_team_id IS NULL"),1);
}

#[tokio::test]
async fn linear_project_views_remap_filters_without_pinning_or_including_unrelated_projects() {
    let app = app();
    initiatives_off(&app);
    let src = recorded_with("linear", |file, data| {
        if file == "workspace-views-next.json" {
            *data = serde_json::from_str(include_str!("fixtures/import/linear/project-views.json")).unwrap();
        }
    }).await;
    let i = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"all"}));
    let b = imports::fetch(&app.store, &app.admin, &i).await.unwrap();
    // With initiatives off and no mapped lead, both dependent views
    // must be skipped. The project board and empty list remain usable.
    let without = imports::save(&app.store, &app.admin, &b).unwrap();
    let limited = Options::parse(&input(json!({
        "new_team":{"name":"Limited","key":"LIM"}, "users":{"u-ada":{"action":"skip"}},
        "more_teams":{"WEB":{"new_team":{"name":"Other","key":"OTH"}}}
    }))).unwrap();
    let partial = imports::run(&app.store, &without, &app.admin, &limited).unwrap();
    assert_eq!(partial["summary"]["project_views"].as_array().unwrap().len(), 2, "{partial}");
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name IN ('My high priorities','Release schedule')"),0);
    imports::undo(&app.store, &without, &app.admin).unwrap();
    app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let preview = imports::review(&app.store, &id, None).unwrap();
    assert_eq!(preview["counts"]["project_views"], 5);
    assert!(preview["warnings"].to_string().contains("Mixed predicates"));
    let opts = Options::parse(&input(json!({
        "new_team":{"name":"Engineering","key":"ENG"},
        "more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}},
        "users":{"u-ada":{"action":"member","user_id":app.member}}
    }))).unwrap();
    let result = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    let ids = result["summary"]["project_views"].as_array().unwrap();
    assert_eq!(ids.len(), 4, "{result}");
    assert!(result["summary"]["warning"].as_str().unwrap().contains("Foreign team"));
    let boot = app.store.bootstrap_for(&app.admin).unwrap();
    let project = |name: &str| boot["entities"]["projects"].as_array().unwrap().iter().find(|p|p["name"]==name).unwrap();
    let view = |name: &str| boot["entities"]["views"].as_array().unwrap().iter().find(|v|v["name"]==name).unwrap();
    let api = project("API v2");
    assert_eq!(api["lead_id"],app.member);
    assert_eq!(api["priority"],2);
    let initiative = app.one("SELECT id FROM initiatives WHERE name='Scale the platform'");
    let initiative_ids = [initiative.as_str().unwrap().to_owned()];
    let mut unrelated = api.clone();
    unrelated["team_ids"] = json!([app.one("SELECT id FROM teams WHERE key='CORE'")]);
    use tangent_server::project_views::{Kind, RowFilter};
    for (name, layout, expected) in [
        ("Release schedule","timeline",[true,false]),
        ("Client planning","board",[false,true]),
        ("Completed launches","list",[false,false]),
        ("My high priorities","list",[true,false]),
    ] {
        let v = view(name);
        assert!(ids.contains(&v["id"]));
        assert_eq!(v["kind"],"projects");
        assert_eq!(v["shared"],true);
        assert_ne!(v["pinned"],true);
        assert_eq!(v["display"]["layout"],layout);
        let f = RowFilter::parse(Kind::Projects,&v["filters"]).unwrap();
        assert_eq!([f.matches(api,&initiative_ids),f.matches(project("Error states"),&initiative_ids)],expected,"{v}");
        assert!(!f.matches(&unrelated,&initiative_ids));
    }
    assert_eq!(view("Release schedule")["display"]["timelineZoom"],"quarter");
    assert_eq!(view("Client planning")["filters"]["conditions"][0]["values"],project("Error states")["team_ids"]);
    assert!(!result["summary"]["shared_boards"].as_array().unwrap().contains(&view("Client planning")["id"]));
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name IN ('Mixed predicates','Private planning','Hidden planning','Foreign team')"),0);
    let second = imports::save(&app.store, &app.admin, &b).unwrap();
    let repeat = Options::parse(&input(json!({"team_id":app.one("SELECT id FROM teams WHERE key='ENG'"),
        "more_teams":{"WEB":{"team_id":app.one("SELECT id FROM teams WHERE key='CLI'")}}}))).unwrap();
    assert_eq!(imports::run(&app.store, &second, &app.admin, &repeat).unwrap()["summary"]["views"],0);
    imports::undo(&app.store, &second, &app.admin).unwrap();
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name='Release schedule'"),1);
    imports::undo(&app.store, &id, &app.admin).unwrap();
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name IN ('Release schedule','Client planning','Completed launches','My high priorities')"),0);
}

async fn private_project_bundle(app: &App) -> imports::model::Bundle {
    app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    let src = recorded_with("linear", |file, data| {
        if file == "projects-web.json" {
            data["data"]["team"]["projects"]["nodes"][0]["lead"] = json!({"id":"u-eve"});
        }
    }).await;
    let i = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"all","private_project_views":true}));
    imports::fetch(&app.store, &app.admin, &i).await.unwrap()
}

#[tokio::test]
async fn linear_private_project_views_arrive_with_the_correct_lead_only_after_acceptance() {
    let app = app();
    let b = private_project_bundle(&app).await;
    let id = imports::save(&app.store,&app.admin,&b).unwrap();
    let review = imports::review(&app.store,&id,None).unwrap();
    assert_eq!(review["counts"]["private_project_views"],5);
    assert_eq!(review["counts"]["private_views"],5);
    assert_eq!(review["counts"]["project_views"],0);
    assert_eq!(review["counts"]["shared_boards"],3);
    let opts = Options::parse(&input(json!({
        "new_team":{"name":"Engineering","key":"ENG"},
        "more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}},
        "users":{"u-eve":{"action":"invite","email":"eve@example.com"},"u-gus":{"action":"invite","email":"gus@example.com"}}
    }))).unwrap();
    let (result,invited) = imports::run_inviting(&app.store,&id,&app.admin,&opts).unwrap();
    for name in ["My project pipeline","Admin roadmap","Guest roadmap","Unsupported private view",
                 "My dated projects","Unknown lead","Hidden team plan","Mismatched public plan","Unrequested issue"] {
        assert!(!review.to_string().contains(name) && !result.to_string().contains(name),"{name}");
    }
    let summary = &result["summary"];
    assert!(summary["project_views"].is_null());
    assert_eq!(summary["private_views"],1);
    assert_eq!(summary["pending_private_views"],2);
    assert_eq!(summary["skipped_private_views"],2);
    assert_eq!(app.one("SELECT count(*) FROM import_pending_views"),2);
    assert_eq!(app.one("SELECT count(*) FROM ops WHERE entity='views' AND (data LIKE '%My project pipeline%' OR data LIKE '%My dated projects%')"),0);
    assert_eq!(app.one("SELECT pending_lead_email FROM projects WHERE name='Error states'"),"eve@example.com");
    let views = |user| app.store.bootstrap_for(user).unwrap()["entities"]["views"].to_string();
    assert!(views(&app.admin).contains("Admin roadmap"));
    assert!(!views(&app.member).contains("Admin roadmap"));
    assert!(app.one("SELECT filters FROM views WHERE name='Admin roadmap'").as_str().unwrap().contains(&app.admin));
    let invite = invited.iter().find(|i|i.email=="eve@example.com").unwrap();
    let (status,joined) = app.call("POST",&format!("/api/invites/{}/accept",invite.code),"",Some(json!({"name":"Eve Engineer"}))).await;
    assert_eq!(status,StatusCode::OK);
    let eve=joined["user"]["id"].as_str().unwrap();
    assert_eq!(app.one("SELECT count(*) FROM import_pending_views"),0);
    let boot=app.store.bootstrap_for(eve).unwrap();
    let project=boot["entities"]["projects"].as_array().unwrap().iter().find(|p|p["name"]=="Error states").unwrap();
    assert_eq!(project["lead_id"],eve);
    assert!(project["pending_lead_email"].is_null());
    for (name,layout) in [("My project pipeline","board"),("My dated projects","timeline")] {
        let view=boot["entities"]["views"].as_array().unwrap().iter().find(|v|v["name"]==name).unwrap();
        assert_eq!(view["kind"],"projects");
        assert_eq!(view["owner_id"],eve);
        assert_eq!(view["shared"],false);
        assert_eq!(view["pinned"],false);
        assert_eq!(view["display"]["layout"],layout);
        assert!(view["filters"].to_string().contains(eve));
        assert!(!view["filters"].to_string().contains(view["id"].as_str().unwrap()));
        assert!(!summary["shared_boards"].as_array().unwrap().contains(&view["id"]));
        assert!(!views(&app.admin).contains(name) && !views(&app.member).contains(name));
        use tangent_server::project_views::{Kind,RowFilter};
        let filter=RowFilter::parse(Kind::Projects,&view["filters"]).unwrap();
        assert_eq!(filter.matches(project,&[]),layout=="board");
    }
    assert!(!views(eve).contains("Admin roadmap"));
    imports::undo(&app.store,&id,&app.admin).unwrap();
    assert_eq!(app.one("SELECT count(*) FROM views WHERE kind='projects'"),0);
    assert!(!views(eve).contains("My project pipeline"));
}

#[tokio::test]
async fn linear_private_project_views_recheck_initiatives_skip_substitute_owners_and_preserve_reassignment() {
    let app=app();
    let b=private_project_bundle(&app).await;
    let id=imports::save(&app.store,&app.admin,&b).unwrap();
    let opts=Options::parse(&input(json!({
        "new_team":{"name":"Platform","key":"PLT"},
        "users":{"u-ada":{"action":"member","user_id":app.member},"u-eve":{"action":"invite","email":"eve@example.com"}}
    }))).unwrap();
    let (result,invited)=imports::run_inviting(&app.store,&id,&app.admin,&opts).unwrap();
    assert_eq!(result["summary"]["private_views"],0);
    assert_eq!(app.one("SELECT count(*) FROM import_pending_views"),2);
    app.store.with_conn(|c|{
        c.execute("UPDATE initiatives SET deleted_at=created_at WHERE name='Scale the platform'",[])?;
        c.execute("UPDATE projects SET pending_lead_email=NULL, lead_id=?1 WHERE name='Error states'",[&app.admin])
    }).unwrap();
    let invite=invited.iter().find(|i|i.email=="eve@example.com").unwrap();
    let (status,joined)=app.call("POST",&format!("/api/invites/{}/accept",invite.code),"",Some(json!({"name":"Eve Engineer"}))).await;
    assert_eq!(status,StatusCode::OK);
    assert_eq!(app.one("SELECT lead_id FROM projects WHERE name='Error states'"),app.admin);
    assert_eq!(app.one("SELECT count(*) FROM import_pending_views"),0);
    assert_eq!(app.one("SELECT count(*) FROM views WHERE kind='projects'"),1);
    assert_eq!(app.one("SELECT owner_id FROM views WHERE name='My project pipeline'"),joined["user"]["id"]);
}

#[tokio::test]
async fn linear_private_project_views_require_both_all_teams_and_a_separate_opt_in() {
    let app = app();
    for (team,projects,issues) in [("all",false,true),("PLT",true,false),("all",true,true)] {
        let src = recorded("linear").await;
        let i=input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
            "token":"lin_api_recorded","team":team,"private_views":issues,"private_project_views":projects}));
        let b=imports::fetch(&app.store,&app.admin,&i).await.unwrap();
        let count=|project| std::iter::once(&b).chain(b.more_teams.iter()).flat_map(|t|&t.views)
            .filter(|v|v.private_owner.is_some() && v.project_view==project).count();
        assert_eq!(count(true),if team=="all" && projects {5} else {0});
        assert_eq!(count(false),if issues {6} else {0});
    }
}

#[tokio::test]
async fn linear_team_project_views_keep_their_scope_across_renames_and_reimports() {
    let app = app();
    let src = recorded_with("linear", |file, data| {
        if file == "views-next.json" {
            *data = serde_json::from_str(include_str!("fixtures/import/linear/team-project-views.json")).unwrap();
        }
    }).await;
    let request = |teams: &str| input(json!({"source":"linear","base_url":src.base,
        "uploads_url":format!("{}/uploads",src.base),"token":"lin_api_recorded","team":teams}));
    let single = imports::fetch(&app.store, &app.admin, &request("PLT")).await.unwrap();
    let only = imports::save(&app.store, &app.admin, &single).unwrap();
    let review = imports::review(&app.store, &only, None).unwrap();
    assert_eq!(review["counts"]["project_views"], 1);
    assert_eq!(review["counts"]["workspace_views"], 0);
    let single_opts = Options::parse(&input(json!({"new_team":{"key":"LIM","name":"Limited"}}))).unwrap();
    let single_result = imports::run(&app.store, &only, &app.admin, &single_opts).unwrap();
    assert_eq!(single_result["summary"]["project_views"].as_array().unwrap().len(), 1);
    assert_eq!(app.one("SELECT count(*) FROM views WHERE kind='projects' AND team_id=(SELECT id FROM teams WHERE key='LIM')"),1);
    imports::undo(&app.store, &only, &app.admin).unwrap();

    app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
    let bundle = imports::fetch(&app.store, &app.admin, &request("PLT,WEB")).await.unwrap();
    let id = imports::save(&app.store, &app.admin, &bundle).unwrap();
    let review = imports::review(&app.store, &id, None).unwrap();
    assert_eq!(review["counts"]["project_views"],4);
    assert_eq!(review["counts"]["workspace_views"],0);
    let opts = Options::parse(&input(json!({
        "new_team":{"name":"Engineering","key":"ENG"},
        "more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}}
    }))).unwrap();
    let result = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    let summary = &result["summary"];
    let ids = summary["project_views"].as_array().unwrap();
    assert_eq!(ids.len(),3,"{result}");
    assert_eq!(summary["workspace_views"],0);
    assert!(summary["warning"].as_str().unwrap().contains("Former team"));
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name IN ('Former team','Hidden source','Private source')"),0);
    let eng = app.one("SELECT id FROM teams WHERE key='ENG'");
    let cli = app.one("SELECT id FROM teams WHERE key='CLI'");
    let boot = app.store.bootstrap_for(&app.admin).unwrap();
    let view = |name: &str| boot["entities"]["views"].as_array().unwrap().iter().find(|v|v["name"]==name).unwrap();
    for (name,team) in [("Platform roadmap",&eng),("Web delivery",&cli),("Combined projects",&cli)] {
        let v = view(name);
        assert!(ids.contains(&v["id"]));
        assert_eq!(v["kind"],"projects");
        assert_eq!(&v["team_id"],team);
        assert_eq!(v["shared"],true);
        assert_ne!(v["pinned"],true);
        assert!(!summary["shared_boards"].as_array().is_some_and(|boards| boards.contains(&v["id"])));
    }
    assert_eq!(view("Web delivery")["display"]["layout"],"board");
    assert_eq!(view("Web delivery")["filters"]["conditions"][0]["values"][0],app.one("SELECT id FROM initiatives WHERE name='Scale the platform'"));
    assert_eq!(view("Combined projects")["filters"]["conditions"][0]["values"][0],eng);
    let second = imports::save(&app.store, &app.admin, &bundle).unwrap();
    let repeat = Options::parse(&input(json!({"team_id":eng,"more_teams":{"WEB":{"team_id":cli}}}))).unwrap();
    assert_eq!(imports::run(&app.store, &second, &app.admin, &repeat).unwrap()["summary"]["views"],0);
    imports::undo(&app.store, &second, &app.admin).unwrap();
    assert_eq!(app.one("SELECT count(*) FROM views WHERE kind='projects'"),3);
    imports::undo(&app.store, &id, &app.admin).unwrap();
    assert_eq!(app.one("SELECT count(*) FROM views WHERE kind='projects'"),0);
}

#[tokio::test]
async fn shared_project_views_on_private_linear_teams_follow_the_destination_roster() {
    let app = app();
    let src = recorded_with("linear", |file, data| match file {
        "teams.json" => data["data"]["teams"]["nodes"][0]["visibility"] = json!("private"),
        "views-next.json" => {
            *data = serde_json::from_str(include_str!("fixtures/import/linear/team-project-views.json")).unwrap();
        }
        _ => {}
    }).await;
    let request = input(json!({"source":"linear","base_url":src.base,
        "uploads_url":format!("{}/uploads",src.base),"token":"lin_api_recorded","team":"PLT"}));
    let bundle = imports::fetch(&app.store, &app.admin, &request).await.unwrap();
    let eve = app.store.create_user("Eve Engineer", Some("eve@example.com"), "#999999").unwrap();
    tangent_server::auth::set_role(&app.store, &eve, "member").unwrap();
    let run = run_new(&app, &bundle, "ENG", json!({}));
    let visible = |user: &str| app.store.bootstrap_for(user).unwrap()["entities"]["views"]
        .as_array().unwrap().iter().any(|v| v["name"] == "Platform roadmap");
    assert!(visible(&app.admin));
    assert!(visible(&eve));
    assert!(!visible(&app.member));
    imports::undo(&app.store, run["id"].as_str().unwrap(), &app.admin).unwrap();
    assert!(!visible(&eve));
}

#[tokio::test]
async fn linear_personal_team_project_views_require_separate_consent_and_filter_both_pages() {
    let app = app();
    let src = recorded("linear").await;
    for (team,enabled,expected) in [("all",false,0),("PLT",true,1),("WEB",true,4),("PLT,WEB",true,5),("all",true,5)] {
        let request = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
            "token":"lin_api_recorded","team":team,"private_team_project_views":enabled}));
        let b=imports::fetch(&app.store,&app.admin,&request).await.unwrap();
        let id=imports::save(&app.store,&app.admin,&b).unwrap();
        let review=imports::review(&app.store,&id,None).unwrap();
        assert_eq!(review["counts"]["private_views"],expected,"{team}");
        assert_eq!(review["counts"]["private_project_views"],expected);
        assert_eq!(review["counts"]["project_views"],0);
        for secret in ["My Web board","Platform notebook","Personal guest plan","Unsupported team plan","My joint list","My Web timeline"] {
            assert!(!review.to_string().contains(secret));
        }
        assert!(std::iter::once(&b).chain(&b.more_teams).flat_map(|p|&p.views)
            .filter(|v|v.private_owner.is_some()).all(|v|v.project_view && !v.workspace));
    }
}

#[tokio::test]
async fn linear_personal_team_project_views_use_owning_roster_and_recheck_all_teams_on_acceptance() {
    for revoke in ["", "ENG", "CLI"] {
        let app=app();
        app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
        let src=recorded("linear").await;
        let request=input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
            "token":"lin_api_recorded","team":"PLT,WEB","private_team_project_views":true}));
        let b=imports::fetch(&app.store,&app.admin,&request).await.unwrap();
        let id=imports::save(&app.store,&app.admin,&b).unwrap();
        let opts=Options::parse(&input(json!({"new_team":{"name":"Engineering","key":"ENG"},
            "more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}},
            "users":{"u-eve":{"action":"invite","email":"eve@example.com"},"u-gus":{"action":"invite","email":"gus@example.com"}}
        }))).unwrap();
        let (result,invited)=imports::run_inviting(&app.store,&id,&app.admin,&opts).unwrap();
        let summary=&result["summary"];
        assert_eq!(summary["pending_private_views"],4);
        assert_eq!(summary["skipped_private_views"],1);
        assert!(summary["project_views"].is_null());
        assert!(!result.to_string().contains("My Web board"));
        assert_eq!(app.one("SELECT count(*) FROM ops WHERE entity='views' AND data LIKE '%My Web%'"),0);
        if !revoke.is_empty() {
            app.store.with_conn(|c| c.execute("UPDATE teams SET retired_at=created_at WHERE key=?1",[revoke])).unwrap();
        }
        let invite=invited.iter().find(|i|i.email=="eve@example.com").unwrap();
        let (status,joined)=app.call("POST",&format!("/api/invites/{}/accept",invite.code),"",Some(json!({"name":"Eve Engineer"}))).await;
        assert_eq!(status,StatusCode::OK,"{joined}");
        let eve=joined["user"]["id"].as_str().unwrap();
        let rows=app.store.bootstrap_for(eve).unwrap()["entities"]["views"].clone();
        let own: Vec<_>=rows.as_array().unwrap().iter().filter(|v|v["kind"]=="projects").collect();
        assert_eq!(own.len(),match revoke { "ENG"=>2, "CLI"=>1, _=>4 },"{revoke} {own:?}");
        for v in own {
            assert_eq!(v["owner_id"],eve);
            assert_eq!(v["shared"],false);
            assert_ne!(v["pinned"],true);
            let key=if v["name"]=="Platform notebook" {"ENG"} else {"CLI"};
            assert_ne!(key,revoke);
            assert_eq!(v["team_id"],app.one(&format!("SELECT id FROM teams WHERE key='{key}'")));
            if v["name"]=="My Web board" {assert_eq!(v["filters"]["conditions"][0]["values"],json!([eve]));}
            if v["name"]=="My joint list" {assert_eq!(revoke,"");}
        }
        assert_eq!(app.one("SELECT count(*) FROM import_pending_views"),0);
        for user in [&app.admin,&app.member] {
            assert!(!app.store.bootstrap_for(user).unwrap()["entities"]["views"].to_string().contains("My Web"));
        }
        if revoke.is_empty() {
            imports::undo(&app.store,&id,&app.admin).unwrap();
            assert_eq!(app.one("SELECT count(*) FROM views WHERE kind='projects'"),0);
        }
    }
}

#[tokio::test]
async fn private_team_project_views_do_not_use_another_teams_membership() {
    for private_web in [true, false] {
        let app = app();
        initiatives_off(&app);
        let src = recorded_with("linear", if private_web {
            |file, data| {
                // Web's source roster only contains Gus.
                if file == "teams-next.json" { data["data"]["teams"]["nodes"][0]["visibility"] = json!("private"); }
            }
        } else {
            |file, data| match file {
                "teams.json" => data["data"]["teams"]["nodes"][0]["visibility"] = json!("private"),
                "team-members-plt-next.json" => data["data"]["team"]["members"]["nodes"] = json!([]),
                _ => {}
            }
        }).await;
        let eve = app.store.create_user("Eve Engineer",Some("eve@example.com"),"#999999").unwrap();
        tangent_server::auth::set_role(&app.store,&eve,"member").unwrap();
        let request = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
            "token":"lin_api_recorded","team":"PLT,WEB","private_team_project_views":true}));
        let b = imports::fetch(&app.store,&app.admin,&request).await.unwrap();
        let out = run_new(&app,&b,"ENG",json!({"more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}}}));
        // Initiatives are off. Neither the initiative view nor the cross-team
        // view is safe to deliver. Eve gets precisely the public team's view.
        assert_eq!(out["summary"]["private_views"],1,"{out}");
        let expected = if private_web { "Platform notebook" } else { "My Web board" };
        assert_eq!(app.one("SELECT name FROM views WHERE kind='projects'"),expected);
        assert_eq!(app.one("SELECT owner_id FROM views WHERE kind='projects'"),eve);
        assert!(app.store.bootstrap_for(&eve).unwrap()["entities"]["views"].to_string().contains(expected));
        assert!(!app.store.bootstrap_for(&app.admin).unwrap()["entities"]["views"].to_string().contains(expected));
    }
}

#[tokio::test]
async fn linear_workspace_initiative_views_follow_mapped_properties_and_undo() {
    use tangent_server::project_views::{Kind, RowFilter};
    let app = app();
    initiatives_off(&app);
    let src = recorded_with("linear", |file, data| {
        if file == "workspace-views-next.json" {
            *data = serde_json::from_str(include_str!("fixtures/import/linear/initiative-views.json")).unwrap();
            let nodes = data["data"]["customViews"]["nodes"].as_array_mut().unwrap();
            let mut private = nodes[0].clone();
            private["shared"] = json!(false);
            private["id"] = json!("private");
            nodes.push(private);
            let mut team = nodes[0].clone();
            team["team"] = json!({"id":"t-plat"});
            team["id"] = json!("team");
            nodes.push(team);
        }
    }).await;
    let mut params = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"PLT"}));
    let subset = imports::fetch(&app.store, &app.admin, &params).await.unwrap();
    assert!(!subset.views.iter().any(|v| v.initiative_view));
    params.insert("team".into(), json!("all"));
    let b = imports::fetch(&app.store, &app.admin, &params).await.unwrap();
    let opts = Options::parse(&input(json!({
        "new_team":{"name":"Engineering","key":"ENG"},
        "more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}},
        "users":{"u-ada":{"action":"member","user_id":app.member}}
    }))).unwrap();
    let disabled = imports::save(&app.store, &app.admin, &b).unwrap();
    let first = Options::parse(&input(json!({
        "new_team":{"name":"First","key":"FST"},
        "more_teams":{"WEB":{"new_team":{"name":"Second","key":"SND"}}}
    }))).unwrap();
    let off = imports::run(&app.store, &disabled, &app.admin, &first).unwrap();
    assert!(off["summary"]["initiative_views"].is_null());
    assert!(off["summary"]["warning"].as_str().unwrap().contains("turned off"));
    assert_eq!(app.one("SELECT count(*) FROM views WHERE kind='initiatives'"), 0);
    imports::undo(&app.store, &disabled, &app.admin).unwrap();
    app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled:true, updates_by_anyone:false })).unwrap();
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let review = imports::review(&app.store, &id, None).unwrap();
    assert_eq!(review["counts"]["initiative_views"], 4);
    assert!(review["warnings"].to_string().contains("Project teams"));
    let result = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    assert!(result["summary"]["warning"].as_str().unwrap().contains("Foreign owner"));
    let ids = result["summary"]["initiative_views"].as_array().unwrap();
    assert_eq!(ids.len(), 3);
    let boot = app.store.bootstrap_for(&app.admin).unwrap();
    let i = boot["entities"]["initiatives"].as_array().unwrap().iter().find(|i| i["name"]=="Scale the platform").unwrap();
    assert_eq!(i["owner_id"],app.member);
    assert_eq!(i["lead_team_id"],app.one("SELECT id FROM teams WHERE key='ENG' AND deleted_at IS NULL"));
    assert_eq!(i["status"],"active");
    assert_eq!(i["priority"],2);
    assert_eq!(i["target_date"],"2027-06-30");
    assert_eq!(i["target_date_resolution"],"half");
    assert_eq!(i["health"],"off_track");
    let update = mm("initiative_updates", "after-import", "create", json!({"initiative_id":i["id"],"body":"Follow-up","health":"on_track"}));
    let error = app.store.mutate(&app.admin, None, &[update]).unwrap_err();
    assert!(error.message.contains("only the initiative's owner"), "{}", error.message);
    let mut changed = i.clone();
    changed["status"] = json!("done");
    for (name,grouping,ordering,expected) in [
        ("Platform priorities","lead","priority",[true,false]),
        ("Completed goals","none","updated",[false,true]),
        ("Needs attention","health","status",[true,true]),
    ] {
        let view = boot["entities"]["views"].as_array().unwrap().iter().find(|v| v["name"]==name).unwrap();
        assert!(ids.contains(&view["id"]) && view["team_id"].is_null() && view["shared"]==true);
        assert_eq!(view["kind"],"initiatives");
        assert_eq!(view["display"]["grouping"],grouping);
        assert_eq!(view["display"]["ordering"],ordering);
        let filter = RowFilter::parse(Kind::Initiatives,&view["filters"]).unwrap();
        assert_eq!([filter.matches(i,&[]),filter.matches(&changed,&[])],expected,"{view}");
        if name == "Platform priorities" {
            for key in ["owner_id","lead_team_id","target_date","priority"] {
                let mut other = i.clone();
                other[key] = Value::Null;
                assert!(!filter.matches(&other,&[]),"{key}");
            }
        }
    }
    let repeat = Options::parse(&input(json!({"team_id":i["lead_team_id"],
        "more_teams":{"WEB":{"team_id":app.one("SELECT id FROM teams WHERE key='CLI' AND deleted_at IS NULL")}}}))).unwrap();
    let again = imports::save(&app.store, &app.admin, &b).unwrap();
    assert!(imports::run(&app.store, &again, &app.admin, &repeat).unwrap()["summary"]["initiative_views"].is_null());
    imports::undo(&app.store, &again, &app.admin).unwrap();
    assert_eq!(app.one("SELECT count(*) FROM views WHERE kind='initiatives'"),3);
    imports::undo(&app.store, &id, &app.admin).unwrap();
    assert_eq!(app.one("SELECT count(*) FROM views WHERE kind='initiatives'"),0);
}

#[tokio::test]
async fn linear_unlinked_initiatives_require_all_and_never_default_to_guest_or_importer() {
    let app = app();
    tangent_server::auth::set_role(&app.store, &app.member, "guest").unwrap();
    app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled:true, updates_by_anyone:false })).unwrap();
    let src = recorded_with("linear", |file, data| {
        if file == "initiatives.json" {
            let row = &mut data["data"]["initiatives"]["nodes"][0];
            row["projects"] = json!({"nodes":[],"pageInfo":{"hasNextPage":false,"endCursor":null}});
            row["leadTeam"] = Value::Null;
            row["targetDateResolution"] = Value::Null;
        }
        if file == "workspace-views-next.json" {
            *data = serde_json::from_str(include_str!("fixtures/import/linear/initiative-views.json")).unwrap();
        }
    }).await;
    let mut params = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"PLT"}));
    assert!(imports::fetch(&app.store, &app.admin, &params).await.unwrap().initiatives.is_empty());
    params.insert("team".into(), json!("all"));
    let b = imports::fetch(&app.store, &app.admin, &params).await.unwrap();
    assert_eq!(b.initiatives.len(), 1);
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let opts = Options::parse(&input(json!({
        "new_team":{"name":"Engineering","key":"ENG"},
        "more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}},
        "users":{"u-ada":{"action":"member","user_id":app.member}}
    }))).unwrap();
    let result = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    let warning = result["summary"]["warning"].as_str().unwrap();
    assert!(warning.contains("no owner") && warning.contains("Platform priorities"), "{warning}");
    assert_eq!(result["summary"]["initiative_views"].as_array().unwrap().len(), 2);
    assert_eq!(app.one("SELECT count(*) FROM initiatives WHERE name='Scale the platform' AND owner_id IS NULL AND lead_team_id IS NULL AND health='off_track' AND target_date='2027-06-30'"),1);
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name='Platform priorities'"),0);
}

#[tokio::test]
async fn linear_hidden_initiative_lead_cannot_become_workspace_public() {
    let app = app();
    let src = recorded_with("linear", |file, data| {
        if file == "initiatives.json" {
            let row = &mut data["data"]["initiatives"]["nodes"][0];
            row["leadTeam"] = Value::Null;
            row["visibility"] = json!("restricted");
        }
    }).await;
    let params = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"all"}));
    let b = imports::fetch(&app.store, &app.admin, &params).await.unwrap();
    assert!(b.initiatives.is_empty());
    assert!(b.warnings.iter().any(|w| w.contains("private lead team")));
    assert!(b.docs.iter().all(|d| d.initiative.is_none()));
}

async fn personal_initiative_bundle(app: &App) -> imports::model::Bundle {
    app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings {
        enabled: true, updates_by_anyone: false,
    })).unwrap();
    let src = recorded_with("linear", |file, data| {
        if file == "initiatives.json" {
            data["data"]["initiatives"]["nodes"][0]["owner"] = json!({"id":"u-eve"});
        }
    }).await;
    let request = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":"all","private_initiative_views":true}));
    imports::fetch(&app.store, &app.admin, &request).await.unwrap()
}

fn personal_initiative_options(eve: Value) -> Options {
    Options::parse(&input(json!({
        "new_team":{"name":"Engineering","key":"ENG"},
        "more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}},
        "users":{"u-eve":eve,"u-gus":{"action":"invite","email":"gus@example.com"}}
    }))).unwrap()
}

#[tokio::test]
async fn linear_personal_initiative_views_require_all_teams_and_independent_consent() {
    let app = app();
    for (team, enabled) in [("all",false),("PLT",true),("PLT,WEB",true),("all",true)] {
        let src = recorded("linear").await;
        let request = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
            "token":"lin_api_recorded","team":team,"private_initiative_views":enabled,
            "private_project_views":!enabled,"private_views":!enabled,"private_team_project_views":!enabled}));
        let b = imports::fetch(&app.store,&app.admin,&request).await.unwrap();
        let all = std::iter::once(&b).chain(&b.more_teams).flat_map(|t| &t.views).filter(|v| v.private_owner.is_some());
        let mut seen = 0;
        for v in all {
            assert_eq!(v.initiative_view,enabled);
            if enabled {
                assert!(v.workspace && !v.project_view);
                seen += 1;
            }
        }
        assert_eq!(seen, if team=="all" && enabled {5} else {0});
    }
}

#[tokio::test]
async fn linear_personal_initiative_views_follow_the_invitee_and_recheck_scope() {
    use tangent_server::project_views::{Kind,RowFilter};
    for change in ["normal","retire","hidden","reassign","disable","undo"] {
        let app = app();
        let b = personal_initiative_bundle(&app).await;
        let id = imports::save(&app.store,&app.admin,&b).unwrap();
        let review = imports::review(&app.store,&id,None).unwrap();
        assert_eq!(review["counts"]["private_initiative_views"],5);
        assert_eq!(review["counts"]["initiative_views"],0);
        assert_eq!(review["counts"]["private_views"],5);
        let opts = personal_initiative_options(json!({"action":"invite","email":"eve@example.com"}));
        let (result,invited) = imports::run_inviting(&app.store,&id,&app.admin,&opts).unwrap();
        let summary = &result["summary"];
        assert_eq!(summary["pending_initiative_owners"],1,"{summary}");
        assert_eq!(summary["pending_private_views"],3);
        assert_eq!(summary["skipped_private_views"],2);
        assert!(summary["initiative_views"].is_null());
        for name in ["My active goals","My finished goals","My platform goals","Guest goals","Private unsupported","Missing teammate"] {
            assert!(!review.to_string().contains(name) && !result.to_string().contains(name),"{name}");
        }
        assert_eq!(app.one("SELECT count(*) FROM ops WHERE entity='views' AND data LIKE '%goals%'"),0);
        assert_eq!(app.one("SELECT count(*) FROM initiatives WHERE owner_id IS NULL"),1);
        let iid = app.one("SELECT id FROM initiatives WHERE name='Scale the platform'");
        match change {
            "retire" => {
                app.store.with_conn(|c| c.execute("UPDATE teams SET retired_at=created_at WHERE key='ENG'",[])).unwrap();
            }
            "hidden" => {
                app.store.with_conn(|c| {
                    c.execute("UPDATE teams SET private=1 WHERE key='ENG'",[])?;
                    c.execute("UPDATE invites SET team_ids='[]' WHERE email='eve@example.com'",[])
                }).unwrap();
            }
            "reassign" => {
                for owner in [json!(app.member),Value::Null] {
                    app.store.mutate(&app.admin,None,&[mm("initiatives",iid.as_str().unwrap(),"update",json!({"owner_id":owner}))]).unwrap();
                }
                assert_eq!(app.one("SELECT count(*) FROM import_attributions WHERE entity='initiatives'"),0);
            }
            "disable" => {
                app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings {
                    enabled:false, updates_by_anyone:false,
                })).unwrap();
            }
            "undo" => {
                imports::undo(&app.store,&id,&app.admin).unwrap();
                assert_eq!(app.one("SELECT count(*) FROM import_pending_views"),0);
                assert_eq!(app.one("SELECT count(*) FROM import_attributions WHERE entity='initiatives'"),0);
                continue;
            }
            _ => {}
        }
        let invite = invited.iter().find(|i| i.email=="eve@example.com").unwrap();
        let (status, joined) = app.call("POST",&format!("/api/invites/{}/accept",invite.code),"",Some(json!({"name":"Eve Engineer"}))).await;
        assert_eq!(status, StatusCode::OK, "{joined}");
        let eve = joined["user"]["id"].as_str().unwrap();
        let boot = app.store.bootstrap_for(eve).unwrap();
        let own: Vec<_> = boot["entities"]["views"].as_array().unwrap().iter().filter(|v| v["kind"]=="initiatives").collect();
        assert_eq!(own.len(),match change {"disable"=>0,"retire"|"hidden"=>2,_=>3},"{change} {own:?}");
        assert_eq!(app.one("SELECT count(*) FROM import_pending_views"),0);
        assert_eq!(app.one("SELECT count(*) FROM import_attributions WHERE entity='initiatives'"),0);
        let owner = app.one("SELECT owner_id FROM initiatives WHERE name='Scale the platform'");
        if change=="normal" { assert_eq!(owner,eve); }
        if change!="normal" { assert!(owner.is_null(),"{change} {owner}"); }
        for v in own {
            assert!(v["owner_id"]==eve && v["shared"]==false && v["team_id"].is_null() && v["pinned"]==false);
            assert!(v["filters"].to_string().contains(eve));
            assert!(!v["filters"].to_string().contains(v["id"].as_str().unwrap()));
            if change=="normal" {
                let initiative = &boot["entities"]["initiatives"][0];
                let filter = RowFilter::parse(Kind::Initiatives,&v["filters"]).unwrap();
                assert_eq!(filter.matches(initiative,&[]), v["name"]!="My finished goals");
                if v["name"]=="My platform goals" {
                    assert_eq!(v["display"], json!({"grouping":"health","ordering":"updated"}));
                }
            }
        }
        for other in [&app.admin,&app.member] {
            assert!(!app.store.bootstrap_for(other).unwrap()["entities"]["views"].as_array().unwrap().iter().any(|v| v["kind"]=="initiatives"));
        }
        if change=="normal" {
            imports::undo(&app.store,&id,&app.admin).unwrap();
            assert_eq!(app.one("SELECT count(*) FROM views WHERE kind='initiatives'"),0);
        }
    }
}

#[tokio::test]
async fn linear_personal_initiative_views_arrive_only_for_matching_existing_owners() {
    for matched in [false,true] {
        let app = app();
        let b = personal_initiative_bundle(&app).await;
        let id = imports::save(&app.store,&app.admin,&b).unwrap();
        let eve = app.store.create_user("Eve Engineer", Some("eve@example.com"), "#654321").unwrap();
        tangent_server::auth::set_role(&app.store,&eve,"member").unwrap();
        let user = if matched { &eve } else { &app.member };
        let opts = personal_initiative_options(json!({"action":"member","user_id":user}));
        let result = imports::run(&app.store,&id,&app.admin,&opts).unwrap();
        let expected = if matched {3} else {0};
        assert_eq!(result["summary"]["private_views"],expected);
        assert_eq!(app.one("SELECT count(*) FROM views WHERE kind='initiatives'"),expected);
        assert_eq!(app.one("SELECT count(*) FROM import_pending_views"),0);
        assert_eq!(app.one("SELECT count(*) FROM views WHERE kind='initiatives' AND shared=1"),0);
        assert!(!app.store.bootstrap_for(&app.member).unwrap()["entities"]["views"].to_string().contains("My active goals"));
    }
}

#[tokio::test]
async fn linear_cycle_schedule_resumes_after_cooldown_and_keeps_frozen_assignments() {
    let app = app();
    let b = hierarchy_source(&app, "PLT", |file, data| {
        if file == "teams.json" {
            let team = &mut data["data"]["teams"]["nodes"][0];
            team["cyclesEnabled"] = json!(true);
            team["timezone"] = json!("Europe/Zurich");
            team["cycleDuration"] = json!(3.0);
            team["upcomingCycleCount"] = json!(2);
        }
        if file == "cycles-next.json" {
            data["data"]["team"]["cycles"]["nodes"][0]["archivedAt"] = json!("2026-10-24T08:00:00Z");
        }
    }).await.unwrap();
    let out = run_new(&app, &b, "ENG", json!({}));
    let team = &out["team_id"];
    assert_eq!(out["summary"]["scheduled_teams"], json!([team]));
    assert_eq!(out["workflows"][0]["schedule"]["duration"], 3);
    assert_eq!(app.q("SELECT cycles_enabled,timezone,cycle_auto_add_started,cycle_auto_add_completed FROM teams WHERE key='ENG'"),
        vec![vec![json!(1),json!("Europe/Zurich"),json!(1),json!(1)]]);
    app.store.tick().unwrap();
    assert_eq!(app.one("SELECT COUNT(*) FROM cycles"), 4);
    assert_eq!(app.one("SELECT archived_at FROM cycles WHERE number=9"), "2026-10-24T08:00:00.000Z");
    assert_eq!(app.one("SELECT starts_at FROM cycles WHERE number=13"), "2026-12-06T23:00:00.000Z");
    assert_eq!(app.one("SELECT starts_at FROM cycles WHERE number=14"), "2027-01-03T23:00:00.000Z");
    let c = app.one("SELECT id FROM cycles WHERE number=12");
    assert_eq!(app.issue("Rate limit the API")["cycle_id"], c);
    assert_eq!(app.one("SELECT completed_at FROM cycles WHERE number=12"), "2026-11-30T00:00:00.000Z");
    assert_eq!(app.one("SELECT description FROM cycles WHERE number=12"), "Finish the rate limiter and document retry behavior.");
    assert_eq!(app.one("SELECT COUNT(*) FROM cycle_snapshots WHERE cycle_id IN (SELECT id FROM cycles WHERE number=12)"), 14);
    assert_eq!(app.q("SELECT day,scope,started,completed,unit FROM cycle_snapshots ORDER BY day DESC LIMIT 1"),
        vec![vec![json!("2026-11-29"),json!(6.0),json!(3.0),json!(3.0),json!("points")]]);
    imports::undo(&app.store, out["id"].as_str().unwrap(), &app.admin).unwrap();
    assert_eq!(app.one("SELECT COUNT(*) FROM cycles WHERE number IN (9,12)"), 0);
    assert_eq!(app.one("SELECT COUNT(*) FROM cycle_snapshots"), 0);
    assert_eq!(app.one("SELECT COUNT(*) FROM cycles"), 2, "the team's own generated slots survive undo");
}

#[tokio::test]
async fn linear_cycle_schedule_extends_live_dates_across_dst_and_preserves_existing_teams() {
    let app = app();
    let b = hierarchy_source(&app, "PLT", |file, data| {
        if file == "teams.json" {
            let team = &mut data["data"]["teams"]["nodes"][0];
            team["cyclesEnabled"] = json!(true);
            team["timezone"] = json!("America/Toronto");
            team["cycleCooldownTime"] = json!(0);
            team["cycleStartDay"] = json!(3);
        }
        if file == "cycles.json" {
            data["data"]["team"]["cycles"]["nodes"].as_array_mut().unwrap().push(json!({
                "id":"future","name":"Special","number":21,"startsAt":"2027-03-02T05:00:00Z","endsAt":"2027-03-10T05:00:00Z"
            }));
        }
    }).await.unwrap();
    let core = app.one("SELECT id FROM teams WHERE key='CORE'");
    let before = app.one("SELECT timezone FROM teams WHERE key='CORE'");
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let opts = Options::parse(&input(json!({"team_id":core}))).unwrap();
    let out = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    assert!(out["summary"]["scheduled_teams"].is_null());
    assert_eq!(app.one("SELECT timezone FROM teams WHERE key='CORE'"), before);
    assert_eq!(app.one("SELECT cycles_enabled FROM teams WHERE key='CORE'"), 0);
    run_new(&app, &b, "DST", json!({}));
    let slots = app.q("SELECT number,starts_at,ends_at FROM cycles WHERE team_id IN (SELECT id FROM teams WHERE key='DST') AND number>=21 ORDER BY number");
    assert_eq!(slots.len(), 3);
    assert_eq!(slots[0], vec![json!(21),json!("2027-03-02T05:00:00.000Z"),json!("2027-03-10T05:00:00.000Z")]);
    assert_eq!(slots[1], vec![json!(22),json!("2027-03-10T05:00:00.000Z"),json!("2027-03-24T04:00:00.000Z")]);
}

#[tokio::test]
async fn linear_malformed_cycle_data_does_not_start_a_guessed_schedule() {
    let app = app();
    let b = hierarchy_source(&app, "PLT", |file, data| {
        if file == "teams.json" {
            let team = &mut data["data"]["teams"]["nodes"][0];
            team["cyclesEnabled"] = json!(true);
            team["cycleDuration"] = json!(1.5);
        }
        if file == "cycles.json" {
            data["data"]["team"]["cycles"]["nodes"][0]["completedScopeHistory"] = json!([1]);
        }
    }).await.unwrap();
    assert!(b.warnings.iter().any(|s| s.contains("scheduling off")));
    assert!(b.warnings.iter().any(|s| s.contains("incomplete progress")));
    run_new(&app, &b, "BAD", json!({}));
    app.store.tick().unwrap();
    assert_eq!(app.one("SELECT cycles_enabled FROM teams WHERE key='BAD'"), 0);
    assert_eq!(app.one("SELECT COUNT(*) FROM cycles"), 2);
    assert_eq!(app.one("SELECT COUNT(*) FROM cycle_snapshots WHERE cycle_id IN (SELECT id FROM cycles WHERE number=12)"), 1);
    assert_eq!(app.issue("Rate limit the API")["cycle_id"], app.one("SELECT id FROM cycles WHERE number=12"));
}

#[tokio::test]
async fn linear_import_into_active_team_excludes_unassigned_issues_from_auto_add() {
    let app = app();
    let b = hierarchy_source(&app, "PLT", |file, data| {
        if file == "issues.json" {
            data["data"]["team"]["issues"]["nodes"][0]["cycle"] = Value::Null;
        }
    }).await.unwrap();
    let core = app.one("SELECT id FROM teams WHERE key='CORE'");
    let core = core.as_str().unwrap();
    app.store.mutate(&app.admin, None, &[mm("teams", core, "update", json!({
        "cycles_enabled":true, "cycle_auto_add_started":true, "cycle_auto_add_completed":true,
        "timezone":"America/New_York", "cycle_duration_weeks":4
    }))]).unwrap();
    let active = app.one("SELECT id FROM cycles WHERE number=1");
    assert!(active.is_string());
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let opts = Options::parse(&input(json!({"team_id":core,"include":"all"}))).unwrap();
    imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    assert!(app.issue("Rate limit the API")["cycle_id"].is_null());
    assert!(app.issue("Spike: leaky bucket")["cycle_id"].is_null());
    assert_eq!(app.one("SELECT cycle_duration_weeks FROM teams WHERE key='CORE'"), 4);
    assert_eq!(app.one("SELECT timezone FROM teams WHERE key='CORE'"), "America/New_York");
    let state = app.one("SELECT id FROM workflow_states WHERE type='started' LIMIT 1");
    app.store.mutate(&app.admin, None, &[mm("issues","core-1","update",json!({"state_id":state}))]).unwrap();
    assert_eq!(app.issue("Existing work")["cycle_id"], active);
}

#[tokio::test]
async fn linear_second_pass_can_fill_closed_slots_without_thawing_history_or_opening_client_writes() {
    let app = app();
    let b = hierarchy_source(&app, "PLT", |file, data| {
        if file == "cycles-next.json" {
            let slots = data["data"]["team"]["cycles"]["nodes"].as_array_mut().unwrap();
            slots.push(json!({"id":"c-1","number":12,"startsAt":"2026-11-16","endsAt":"2026-11-30"}));
        }
    }).await.unwrap();
    assert_eq!(b.cycles.len(), 2);
    let first = run_new(&app, &b, "PLT", json!({"issue_ids":[]}));
    let team = first["team_id"].as_str().unwrap();
    let slot = app.one("SELECT id FROM cycles WHERE number=12");
    let before = app.q("SELECT day,scope,started,completed FROM cycle_snapshots ORDER BY day");
    let forbidden = mm("issues", "direct", "create", json!({"team_id":team,"title":"No","cycle_id":slot}));
    assert!(app.store.mutate(&app.admin, Some("import"), &[forbidden]).unwrap_err().message.contains("completed"));
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let opts = Options::parse(&input(json!({"team_id":team}))).unwrap();
    let second = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    assert_eq!(second["summary"]["cycles"], 0);
    let issue = app.issue("Rate limit the API");
    assert_eq!(issue["cycle_id"], slot);
    assert_eq!(issue["cycle_added_at"], "2026-11-06T10:00:00.000Z");
    assert_eq!(app.q("SELECT day,scope,started,completed FROM cycle_snapshots ORDER BY day"), before);
}

async fn tab_bundle(app: &App, team: &str, opt_in: bool) -> imports::model::Bundle {
    let src = recorded("linear").await;
    let req = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),
        "token":"lin_api_recorded","team":team,"shared_tabs":opt_in}));
    imports::fetch(&app.store,&app.admin,&req).await.unwrap()
}

#[tokio::test]
async fn linear_tabs_require_consent_and_valid_targets_before_any_writes() {
    let app = app();
    let off = tab_bundle(&app,"all",false).await;
    assert!(off.tabs.is_empty() && off.more_teams[0].tabs.is_empty());
    let one = tab_bundle(&app,"WEB",true).await;
    assert_eq!(one.tabs.iter().map(|v|v.name.as_str()).collect::<Vec<_>>(), ["Client priorities", "Client plans"]);
    let b = tab_bundle(&app,"all",true).await;
    assert_eq!(b.tabs.len(),4);
    assert_eq!(b.more_teams[0].tabs.len(),2);
    let id = imports::save(&app.store,&app.admin,&b).unwrap();
    let review = imports::review(&app.store,&id,None).unwrap();
    assert_eq!(review["tab_review"]["tabs"].as_array().unwrap().len(),6);
    assert!(!review.to_string().contains("Personal issue"));
    assert!(b.warnings.iter().any(|s|s.contains("Unsupported filter")));
    tangent_server::auth::set_role(&app.store,&app.member,"admin").unwrap();
    let (status,_) = app.call("GET",&format!("/api/imports/{id}"),&app.member_token,None).await;
    assert_eq!(status,StatusCode::NOT_FOUND);
    for targets in [json!({"t-project":"project:unseen"}),json!({"t-project":"initiative:in-1"}),
        json!({"t-team":"projects"}), json!({"t-web-projects":"team"}), json!({"t-team":"team_projects"}), json!({"t-web-projects":"projects"}),json!({"t-private":"project:pr-1"}), json!({"v-1":"team"})] {
        let opts = Options::parse(&input(json!({"new_team":{"name":"Platform","key":"PLT"},"tab_targets":targets}))).unwrap();
        assert!(imports::run(&app.store,&id,&app.admin,&opts).is_err());
        assert_eq!(app.one("SELECT status FROM imports"),"review");
        assert_eq!(app.one("SELECT COUNT(*) FROM teams"),1);
    }
    assert!(Options::parse(&input(json!({"team_id":"core","tab_targets":{"t-team":false}}))).is_err());
    run_new(&app,&b,"PLT",json!({}));
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name IN ('Priority fixes','Client priorities','Client plans','Active launches','Urgent errors','Planned releases')"),0);
}

#[tokio::test]
async fn linear_tabs_follow_project_and_initiative_ids_across_renames_repeat_and_undo() {
    let app = app();
    app.store.with_conn(|c| tangent_server::initiatives::set_settings(c,tangent_server::initiatives::Settings{enabled:true,updates_by_anyone:false})).unwrap();
    let b = tab_bundle(&app,"all",true).await;
    let targets = json!({"t-project":"project:pr-1","t-secondary":"project:pr-web","t-team":"team",
        "t-initiative":"initiative:in-1","t-pin":"projects"});
    let out = run_new(&app,&b,"ENG",json!({"more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}},"tab_targets":targets}));
    let ids = out["summary"]["shared_tabs"].as_array().unwrap();
    assert_eq!(ids.len(),5,"{out}");
    for (tab, project) in [("Priority fixes","API v2"),("Urgent errors","Error states")] {
        assert_eq!(app.one(&format!("SELECT p.name FROM views v JOIN projects p ON p.id=v.project_id WHERE v.name='{tab}' AND v.shared=1 AND v.team_id IS NULL")),project);
    }
    assert_eq!(app.one("SELECT i.name FROM views v JOIN initiatives i ON i.id=v.initiative_id WHERE v.name='Active launches' AND v.kind='projects' AND v.pinned=0"), "Scale the platform");
    assert_eq!(app.one("SELECT t.key FROM views v JOIN teams t ON t.id=v.team_id WHERE v.name='Client priorities' AND v.pinned=1 AND json_extract(v.display,'$.layout')='board'"), "CLI");
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name='Planned releases' AND kind='projects' AND pinned=1 AND team_id IS NULL"),1);
    let client = app.one("SELECT id FROM teams WHERE key='CLI'");
    let id = imports::save(&app.store,&app.admin,&b).unwrap();
    let opts = Options::parse(&input(json!({"team_id":out["team_id"],"more_teams":{"WEB":{"team_id":client}},"tab_targets":targets}))).unwrap();
    let again = imports::run(&app.store,&id,&app.admin,&opts).unwrap();
    assert!(again["summary"]["shared_tabs"].is_null());
    imports::undo(&app.store,&id,&app.admin).unwrap();
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name='Priority fixes'"),1);
    imports::undo(&app.store,out["id"].as_str().unwrap(),&app.admin).unwrap();
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name IN ('Priority fixes','Client priorities','Active launches','Urgent errors','Planned releases')"),0);
}

#[tokio::test]
async fn linear_tabs_never_fall_back_to_standalone_views_on_a_missing_mapping() {
    let app = app();
    initiatives_off(&app);
    let mut b = tab_bundle(&app,"all",true).await;
    let t = b.tabs.iter_mut().find(|t| t.id=="t-project").unwrap();
    t.filters = json!({"match":"all","conditions":[{"field":"assignee","op":"in","values":["unmapped"]}]});
    let out = run_new(&app,&b,"PLT",json!({"tab_targets":{"t-initiative":"initiative:in-1","t-project":"project:pr-1"}}));
    assert!(out["summary"]["shared_tabs"].is_null());
    assert!(out["summary"]["warning"].as_str().unwrap().contains("page was not imported"));
    assert_eq!(app.one("SELECT count(*) FROM views WHERE name IN ('Active launches','Priority fixes')"),0);
}

#[tokio::test]
async fn linear_team_project_tabs_stay_with_their_team_and_order_independently() {
    for scope in ["WEB", "all"] {
        let app = app();
        let b = tab_bundle(&app, scope, true).await;
        let id = imports::save(&app.store, &app.admin, &b).unwrap();
        let review = imports::review(&app.store, &id, None).unwrap();
        let tab = review["tab_review"]["tabs"].as_array().unwrap().iter()
            .find(|t| t["id"] == "t-web-projects").unwrap();
        assert_eq!(tab["kind"], "team_projects");
        assert_eq!(tab["team"], "WEB");
        assert_eq!(tab["board"], true);
        let mut opts = json!({"tab_targets":{"t-team":"team","t-web-projects":"team_projects"}});
        if scope == "all" {
            opts["more_teams"] = json!({"WEB":{"new_team":{"name":"Client","key":"CLI"}}});
            opts["tab_targets"]["t-pin"] = json!("projects");
        }
        let result = run_new(&app, &b, if scope == "all" { "ENG" } else { "CLI" }, opts);
        let ids = result["summary"]["shared_tabs"].as_array().unwrap();
        assert_eq!(ids.len(), if scope == "all" { 3 } else { 2 });
        let vid = app.one("SELECT v.id FROM views v JOIN teams t ON t.id=v.team_id WHERE t.key='CLI' AND v.name='Client plans' AND v.kind='projects' AND v.shared=1 AND v.pinned=1 AND json_extract(v.display,'$.layout')='board'");
        assert!(ids.contains(&vid));
        assert!(!result["summary"]["project_views"].as_array().is_some_and(|vs| vs.contains(&vid)));
        assert_eq!(app.one("SELECT count(*) FROM views WHERE pinned=1 AND sort_order=1 AND name IN ('Client plans','Client priorities','Planned releases')"), ids.len());
        imports::undo(&app.store, result["id"].as_str().unwrap(), &app.admin).unwrap();
        assert_eq!(app.one("SELECT count(*) FROM views WHERE name='Client plans'"), 0);
    }
}

#[tokio::test]
async fn linear_private_team_tabs_require_separate_consent_and_never_enter_shared_review() {
    let app = app();
    let src = recorded("linear").await;
    for (team, enabled, expected) in [("WEB", false, 0), ("PLT", true, 0), ("all", true, 3)] {
        let request = input(json!({"source":"linear","base_url":src.base,
            "uploads_url":format!("{}/uploads",src.base),"token":"lin_api_recorded",
            "team":team,"private_team_tabs":enabled,"shared_tabs":true,
            "private_team_project_views":true,"private_views":true}));
        let b = imports::fetch(&app.store, &app.admin, &request).await.unwrap();
        let id = imports::save(&app.store, &app.admin, &b).unwrap();
        let review = imports::review(&app.store, &id, None).unwrap();
        assert_eq!(review["counts"]["private_team_tabs"], expected);
        for name in ["Personal queue","Personal plans","Guest queue","Unsupported personal","Only Eve","Shared stray"] {
            assert!(!review.to_string().contains(name), "{name}");
        }
        let opts = Options::parse(&input(json!({"new_team":{"name":"Client","key":"CLI"},
            "tab_targets":{"owned-issue":"team"}}))).unwrap();
        assert!(imports::run(&app.store, &id, &app.admin, &opts).is_err());
        assert_eq!(app.one("SELECT count(*) FROM teams"), 1);
    }
}

#[tokio::test]
async fn linear_private_team_tabs_deliver_only_to_the_matched_owner_and_follow_undo() {
    for retire in [false, true] {
        let app = app();
        let src = recorded("linear").await;
        let request = input(json!({"source":"linear","base_url":src.base,
            "uploads_url":format!("{}/uploads",src.base),"token":"lin_api_recorded",
            "team":"PLT,WEB","private_team_tabs":true}));
        let b = imports::fetch(&app.store, &app.admin, &request).await.unwrap();
        let id = imports::save(&app.store, &app.admin, &b).unwrap();
        let review = imports::review(&app.store, &id, None).unwrap();
        assert_eq!(review["counts"]["private_team_tabs"], 3);
        assert!(review["tab_review"].is_null());
        let opts = Options::parse(&input(json!({"new_team":{"name":"Engineering","key":"ENG"},
            "more_teams":{"WEB":{"new_team":{"name":"Client","key":"CLI"}}},
            "users":{"u-eve":{"action":"invite","email":"eve@example.com"},"u-gus":{"action":"invite","email":"gus@example.com"}}
        }))).unwrap();
        let (result, invites) = imports::run_inviting(&app.store, &id, &app.admin, &opts).unwrap();
        assert_eq!(result["summary"]["pending_private_views"], 2);
        assert_eq!(result["summary"]["skipped_private_views"], 1);
        assert!(result["summary"]["shared_tabs"].is_null());
        assert!(!result.to_string().contains("Only Eve"));
        assert_eq!(app.one("SELECT count(*) FROM ops WHERE entity='views' AND data LIKE '%Only Eve%'"), 0);
        if retire {
            app.store.with_conn(|c| c.execute("UPDATE teams SET retired_at=created_at WHERE key='CLI'", [])).unwrap();
        }
        let invite = invites.iter().find(|i| i.email == "eve@example.com").unwrap();
        let (status, joined) = app.call("POST", &format!("/api/invites/{}/accept",invite.code), "", Some(json!({"name":"Eve Engineer"}))).await;
        assert_eq!(status, StatusCode::OK);
        let eve = joined["user"]["id"].as_str().unwrap();
        let entities = app.store.bootstrap_for(eve).unwrap();
        let tabs: Vec<_> = entities["entities"]["views"].as_array().unwrap().iter()
            .filter(|v| v["display"]["personalTeamTab"] == true).collect();
        assert_eq!(tabs.len(), if retire { 0 } else { 2 });
        for tab in tabs {
            assert_eq!(tab["team_id"], app.one("SELECT id FROM teams WHERE key='CLI'"));
            assert_eq!(tab["owner_id"], eve);
            assert_eq!(tab["shared"], false);
            assert_eq!(tab["pinned"], false);
            assert_eq!(tab["display"]["layout"], "board");
        }
        for user in [&app.admin, &app.member] {
            assert!(!app.store.bootstrap_for(user).unwrap()["entities"]["views"].to_string().contains("personalTeamTab"));
        }
        assert_eq!(app.one("SELECT count(*) FROM import_pending_views"), 0);
        if !retire {
            imports::undo(&app.store, &id, &app.admin).unwrap();
            assert_eq!(app.one("SELECT count(*) FROM views WHERE json_extract(display,'$.personalTeamTab')=1"), 0);
        }
    }
}

// ---- A whole Linear workspace: nothing is lost without a line ------------------------------
//
// tests/fixtures/import/linear-whole is a made-up workspace: Operations and Research (public),
// Vault (private), archived projects, documents of every place, labels nobody uses.

fn initiatives_on(app: &App) {
    app.store.with_conn(|c| tangent_server::initiatives::set_settings(c, tangent_server::initiatives::Settings { enabled: true, updates_by_anyone: false })).unwrap();
}

async fn whole(app: &App, team: &str) -> imports::model::Bundle {
    let src = recorded("linear-whole").await;
    let i = input(json!({"source":"linear","base_url":src.base,"uploads_url":format!("{}/uploads",src.base),"token":"lin_api_recorded","team":team}));
    imports::fetch(&app.store, &app.admin, &i).await.unwrap()
}

/// `kind` of a coverage report: (found, coming or imported, already, reasons with counts).
fn covered(report: &Value, kind: &str) -> (i64, i64, i64, Vec<(i64, String)>) {
    let row = report.as_array().unwrap().iter().find(|k| k["kind"] == kind).unwrap_or_else(|| panic!("no {kind} in {report}"));
    let n = |k: &str| row[k].as_i64().unwrap_or(0);
    let mut why: Vec<_> = row["left_out"].as_array().unwrap().iter().map(|l| (l["count"].as_i64().unwrap(), l["reason"].as_str().unwrap().to_string())).collect();
    why.sort();
    (n("found"), n("coming") + n("imported"), n("already"), why)
}

/// Every kind adds up, before and after the run.
fn adds_up(report: &Value) {
    for row in report.as_array().unwrap() {
        let left: i64 = row["left_out"].as_array().unwrap().iter().map(|l| l["count"].as_i64().unwrap()).sum();
        let here = row["coming"].as_i64().or(row["imported"].as_i64()).unwrap() + row["already"].as_i64().unwrap();
        assert_eq!(row["found"].as_i64().unwrap(), here + left, "{row}");
        assert!(!row["left_out"].to_string().contains("could not place"), "{row}");
    }
}

fn run_whole(app: &App, b: &imports::model::Bundle, options: Value) -> Value {
    let id = imports::save(&app.store, &app.admin, b).unwrap();
    adds_up(&imports::review(&app.store, &id, None).unwrap()["coverage"]);
    let out = imports::run(&app.store, &id, &app.admin, &Options::parse(&input(options)).unwrap()).unwrap_or_else(|e| panic!("run failed: {e:?}"));
    adds_up(&out["coverage"]);
    out
}

const PERSONAL: &str = "Personal documents stay private in Linear";
const OTHER_TEAM: &str = "They belong to a team you are not importing";

#[tokio::test]
async fn a_whole_linear_workspace_comes_over_with_its_archive_and_undo_takes_it_back() {
    let app = app();
    initiatives_on(&app);
    let labels_before = app.one("SELECT COUNT(*) FROM labels");
    let b = whole(&app, "all").await;
    let text = serde_json::to_string(&b).unwrap();
    assert!(!text.contains("private notes") && !text.contains("Salary talk") && !text.contains("d-mine."), "personal documents never enter the review");
    let out = run_whole(&app, &b, json!({"new_team":{"name":"Operations","key":"OPS"}}));
    let c = &out["coverage"];
    assert_eq!(covered(c, "issues"), (6, 6, 0, vec![]));
    assert_eq!(covered(c, "projects"), (4, 4, 0, vec![]));
    assert_eq!(covered(c, "initiatives"), (2, 2, 0, vec![]));
    assert_eq!(covered(c, "labels"), (10, 10, 0, vec![]));
    assert_eq!(covered(c, "relations"), (3, 3, 0, vec![]), "also between two teams that are not the first");
    assert_eq!(covered(c, "documents"), (14, 11, 0, vec![(1, "They are in Linear’s trash".into()), (2, PERSONAL.into())]));
    assert_eq!(covered(c, "views"), (9, 7, 0, vec![(1, "Tangent cannot express all of their filters".into()), (1, "Tangent has no view of this kind".into())]));

    // Archived projects: in the archive, with their issues, milestones, updates, text and talk.
    let project = |name: &str| {
        let id = app.one(&format!("SELECT id FROM projects WHERE name = '{name}'"));
        app.store.with_conn(|c| read_row(c, &schema::PROJECTS, id.as_str().unwrap()).unwrap().unwrap())
    };
    let old = project("Gateway sunset");
    assert_eq!(old["archived_at"], "2026-11-01T10:00:00.000Z");
    assert!(old["auto_archived_at"].is_null());
    assert_eq!(old["status"], "completed");
    assert_eq!((old["summary"].clone(), old["description"].clone()), (json!("Switch the old gateway off"), json!("## Why\nNobody uses it any more.")));
    assert!(project("Quiet nights")["archived_at"].is_null());
    assert!(project("Thrown away")["archived_at"].is_string() && project("Paper one")["archived_at"].is_string());
    let old = old["id"].as_str().unwrap();
    for title in ["Retire the old gateway", "Drain the old queue"] {
        let i = app.issue(title);
        assert_eq!(i["project_id"], json!(old), "{title}");
        assert!(i["archived_at"].is_string());
    }
    assert_eq!(app.one(&format!("SELECT name FROM milestones WHERE id = '{}'", app.issue("Retire the old gateway")["milestone_id"].as_str().unwrap())), "Traffic at zero");
    assert_eq!(app.q(&format!("SELECT body FROM project_updates WHERE project_id = '{old}' ORDER BY body")), vec![vec![json!("All of it moved.")], vec![json!("Half of the traffic moved.")]], "an update removed in Linear stays removed");
    assert_eq!(app.one(&format!("SELECT body FROM comments WHERE project_id = '{old}'")), "Keep the logs for a year.");
    assert!(app.one("SELECT archived_at FROM initiatives WHERE name = 'Last year'").is_string());
    assert_eq!(app.one("SELECT COUNT(*) FROM initiative_updates"), 1);
    assert_eq!(app.one("SELECT COUNT(*) FROM initiative_projects"), 3);
    // Archived is archived: a person has to restore the project before changing it.
    let edit = app.store.mutate(&app.admin, None, &[mm("projects", old, "update", json!({"name": "x"}))]).unwrap_err();
    assert!(edit.message.contains("Restore the archived project"), "{edit:?}");

    // Documents: each where it belongs.
    let place = |title: &str| app.q(&format!("SELECT d.location, COALESCE(i.title, p.name, n.name, t.key), c.number FROM documents d LEFT JOIN issues i ON i.id = d.issue_id LEFT JOIN projects p ON p.id = d.project_id
        LEFT JOIN initiatives n ON n.id = d.initiative_id LEFT JOIN teams t ON t.id = d.team_id LEFT JOIN cycles c ON c.id = d.cycle_id WHERE d.title = '{title}'"));
    for (title, location, host, cycle) in [
        ("Gateway notes", "issue", json!("Retire the old gateway"), Value::Null),
        ("On-call guide", "team", json!("OPS"), Value::Null),
        ("October plan", "team", json!("OPS"), json!(1)),
        ("Handbook", "workspace", Value::Null, Value::Null),
        ("Paging rules", "child", Value::Null, Value::Null),
        ("Sunset plan", "project", json!("Gateway sunset"), Value::Null),
        ("Year in review", "initiative", json!("Last year"), Value::Null),
        ("Untitled", "project", json!("Quiet nights"), Value::Null),
        ("Method", "issue", json!("Measure latency"), Value::Null),
        ("Draft of paper one", "project", json!("Paper one"), Value::Null),
        ("Key ceremony", "team", json!("VLT"), Value::Null),
    ] {
        assert_eq!(place(title), vec![vec![json!(location), host, cycle]], "{title}");
    }
    assert_eq!(app.one("SELECT p.title FROM documents d JOIN documents p ON p.id = d.parent_id WHERE d.title = 'Paging rules'"), "Handbook");
    assert_eq!(app.one("SELECT c.body FROM comments c JOIN documents d ON d.id = c.document_id WHERE d.title = 'Gateway notes'"), "Still useful?");
    // The private team's page reaches its members only, and nobody sees a personal one.
    let seen = |user: &str| app.store.bootstrap_for(user).unwrap()["entities"]["documents"].to_string();
    assert!(seen(&app.admin).contains("Key ceremony"));
    assert!(!seen(&app.member).contains("Key ceremony") && seen(&app.member).contains("Handbook"));
    assert_eq!(app.one("SELECT COUNT(*) FROM documents WHERE title IN ('My private notes','Salary talk','Deleted page')"), 0);
    assert!(out["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().starts_with("1 archived document becomes")), "{}", out["warnings"]);

    // Labels: the workspace's stay the workspace's, with groups, colors and retirement.
    let label = |name: &str| app.q(&format!("SELECT l.team_id IS NULL, l.is_group, l.exclusive, l.archived_at IS NOT NULL, g.name, l.color FROM labels l LEFT JOIN labels g ON g.id = l.parent_id WHERE l.name = '{name}'"));
    assert_eq!(label("Bug"), vec![vec![json!(1), json!(0), json!(0), json!(0), Value::Null, json!("#EB5757")]], "one label for all teams");
    assert_eq!(label("Size")[0][1..3], [json!(1), json!(1)]);
    assert_eq!(label("Area")[0][1..3], [json!(1), json!(0)], "a group without labels");
    assert_eq!((label("Small")[0][4].clone(), label("Large")[0][4].clone()), (json!("Size"), json!("Size")));
    assert_eq!(label("Legacy")[0][3], 1, "retired in Linear, archived here");
    assert_eq!(app.label_names(&app.issue("Retire the old gateway")), vec!["Imported", "Legacy"]);
    assert_eq!(label("On call")[0][0], 0, "a team's label stays with its team");
    assert_eq!(label("Estimate (imported)").len(), 1, "a name Tangent reserves");
    let filter = |name: &str| -> Value { serde_json::from_str(app.one(&format!("SELECT filters FROM views WHERE name = '{name}'")).as_str().unwrap()).unwrap() };
    let id = |name: &str| app.one(&format!("SELECT id FROM labels WHERE name = '{name}'"));
    assert_eq!(filter("Gateway work")["conditions"], json!([{"field":"project","op":"in","values":[old]}]));
    assert_eq!(filter("Chores")["conditions"], json!([{"field":"label","op":"in","values":[id("Chore")]}]));
    assert_eq!(filter("All of it")["conditions"], json!([]));
    assert_eq!(filter("Anything sized")["conditions"], json!([{"field":"label","op":"in","values":[id("Small"),id("Large")]}]));
    assert_eq!(filter("Projects under way")["conditions"], json!([{"field":"projectStatus","op":"in","values":["started"]}]));
    assert_eq!(filter("Every bug")["conditions"][0], json!({"field":"label","op":"in","values":[id("Bug")]}));
    assert_eq!(app.one("SELECT COUNT(*) FROM notifications"), 0, "imports notify nobody");

    imports::undo(&app.store, out["id"].as_str().unwrap(), &app.admin).unwrap();
    for table in ["projects", "milestones", "project_updates", "documents", "initiatives", "initiative_updates", "cycles", "issue_relations"] {
        assert_eq!(app.one(&format!("SELECT COUNT(*) FROM {table}")), 0, "{table} after undo");
    }
    assert_eq!(app.one("SELECT COUNT(*) FROM labels"), labels_before);
    assert_eq!(app.one("SELECT COUNT(*) FROM issues"), 1, "only the work that was there");
}

#[tokio::test]
async fn one_linear_team_brings_its_own_documents_and_counts_what_stays() {
    let app = app();
    initiatives_on(&app);
    let b = whole(&app, "OPS").await;
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let c = imports::review(&app.store, &id, None).unwrap()["coverage"].clone();
    let documents = (14, 8, 0, vec![(1, "They are in Linear’s trash".to_string()), (2, PERSONAL.to_string()), (3, OTHER_TEAM.to_string())]);
    assert_eq!(covered(&c, "documents"), documents);
    assert_eq!(covered(&c, "labels"), (9, 9, 0, vec![]));
    assert_eq!(covered(&c, "relations"), (2, 0, 0, vec![(2, "The other issue belongs to a team you are not importing".into())]));
    let views = covered(&c, "views");
    assert_eq!((views.0, views.1), (9, 5));
    assert!(views.3.contains(&(1, "They belong to the whole workspace. Select all teams to bring them".into())) && views.3.contains(&(1, OTHER_TEAM.into())), "{views:?}");
    let out = run_whole(&app, &b, json!({"new_team":{"name":"Operations","key":"OPS"}}));
    assert_eq!(covered(&out["coverage"], "documents"), documents);
    assert_eq!(app.one("SELECT COUNT(*) FROM documents WHERE title IN ('Method','Draft of paper one','Key ceremony')"), 0);
    assert_eq!(app.one("SELECT location FROM documents WHERE title = 'Handbook'"), "workspace");
    // For one team, every label is that team's: other teams' pickers stay as they were.
    assert_eq!(app.one("SELECT COUNT(*) FROM labels WHERE team_id IS NULL AND name IN ('Bug','Chore','Size','Area')"), 0);
    assert_eq!(app.one("SELECT COUNT(*) FROM labels l JOIN teams t ON t.id = l.team_id WHERE t.key = 'OPS' AND l.name IN ('Bug','Chore','Size','Small','Large','Area','Legacy','On call')"), 8);
}

#[tokio::test]
async fn a_second_linear_import_adds_what_the_first_left_out_and_only_that() {
    let app = app();
    initiatives_on(&app);
    let full = whole(&app, "OPS, LAB").await;
    // What the importer used to bring: no archived projects, no pages on issues, teams or the
    // workspace, labels only where an issue carries them, and the views that need any of these.
    let mut first = full.clone();
    first.docs.retain(|d| d.project.as_deref() == Some("p-live"));
    first.projects.retain(|p| p.archived_at.is_none());
    first.initiatives.retain(|i| i.archived_at.is_none());
    first.labels.clear();
    first.views.retain(|v| v.id == "v-all");
    first.more_teams[0].projects.clear();
    first.more_teams[0].labels.clear();
    let one = imports::save(&app.store, &app.admin, &first).unwrap();
    let new = Options::parse(&input(json!({"new_team":{"name":"Operations","key":"OPS"}}))).unwrap();
    imports::run(&app.store, &one, &app.admin, &new).unwrap();
    assert!(app.issue("Drain the old queue")["project_id"].is_null());
    let counts = |app: &App| ["issues", "comments", "documents", "projects", "labels", "views", "initiatives", "initiative_projects", "issue_relations", "teams", "cycles", "milestones", "project_updates"].map(|t| app.one(&format!("SELECT COUNT(*) FROM {t}")));
    let after_first = counts(&app);

    // The review knows where the first import put the further team.
    let two = imports::save(&app.store, &app.admin, &full).unwrap();
    let review = imports::review(&app.store, &two, None).unwrap();
    let lab = review["more_teams"][0]["earlier_team"].clone();
    assert_eq!(lab["key"], "LAB");
    let ops = app.one("SELECT id FROM teams WHERE key = 'OPS'");
    let (status, seen) = app.call("GET", &format!("/api/imports/{two}?team_id={}&more_teams=LAB:{}", ops.as_str().unwrap(), lab["id"].as_str().unwrap()), &app.admin_token, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(covered(&seen["coverage"], "issues"), (5, 0, 5, vec![]));
    assert_eq!(covered(&seen["coverage"], "projects"), (4, 3, 1, vec![]));
    let again = json!({"team_id":ops,"more_teams":{"LAB":{"team_id":lab["id"]}}});
    let out = run_whole(&app, &full, again.clone());
    assert_eq!(out["summary"]["issues"], 0);
    assert_eq!(out["summary"]["rejoined_projects"], 2, "{}", out["summary"]);
    assert_eq!(covered(&out["coverage"], "documents").1, 9);
    let old = app.one("SELECT id FROM projects WHERE name = 'Gateway sunset'");
    let queue = app.issue("Drain the old queue");
    assert_eq!((queue["project_id"].clone(), queue["archived_at"].is_string()), (old.clone(), true), "an archived issue gets its project back");
    assert!(app.issue("Retire the old gateway")["milestone_id"].is_string());
    assert!(app.one("SELECT archived_at FROM projects WHERE name = 'Gateway sunset'").is_string());
    assert_eq!(app.one("SELECT location FROM documents WHERE title = 'Method'"), "issue", "a page on an issue of the first import");
    // Labels the first import made join the groups that come now, once each.
    assert_eq!(app.one("SELECT COUNT(*) FROM labels WHERE name = 'Bug'"), 1);
    assert_eq!(app.one("SELECT g.name FROM labels l JOIN labels g ON g.id = l.parent_id WHERE l.name = 'Small'"), "Size");
    // The initiative of the first import takes in the project that comes only now.
    assert_eq!(app.one("SELECT COUNT(*) FROM initiative_projects ip JOIN initiatives n ON n.id = ip.initiative_id WHERE n.name = 'Reliability'"), 2);

    // A third run finds nothing to add.
    let settled = counts(&app);
    let third = run_whole(&app, &full, again.clone());
    assert_eq!(counts(&app), settled, "{}", third["summary"]);
    // Something new in an archived project still finds its way in, and the project stays archived.
    let mut later = full.clone();
    let mut page = later.docs.iter().find(|d| d.id == "d-old").unwrap().clone();
    (page.id, page.title) = ("d-later".into(), "Lessons".into());
    later.docs.push(page);
    let mut issue = later.issues.iter().find(|i| i.id == "o-2").unwrap().clone();
    (issue.id, issue.title, issue.number) = ("o-9".into(), "Send the thank-you note".into(), Some(9));
    later.issues.push(issue);
    let legacy = app.one("SELECT id FROM labels WHERE name = 'Legacy'");
    app.store.mutate(&app.admin, None, &[mm("labels", legacy.as_str().unwrap(), "update", json!({"archived_at": "2026-12-01T12:00:00.000Z"}))]).unwrap();
    let stamp = app.q("SELECT archived_at, updated_at FROM projects WHERE name = 'Gateway sunset'");
    let fourth = run_whole(&app, &later, again);
    assert_eq!(app.one("SELECT project_id FROM documents WHERE title = 'Lessons'"), old);
    assert_eq!(app.issue("Send the thank-you note")["project_id"], old);
    assert_eq!(app.label_names(&app.issue("Send the thank-you note")), vec!["Imported", "Legacy"], "a retired label is opened for the run");
    assert!(app.one("SELECT archived_at FROM labels WHERE name = 'Legacy'").is_string());
    assert_eq!(app.q("SELECT archived_at, updated_at FROM projects WHERE name = 'Gateway sunset'"), stamp, "left as it was");

    // Undo goes back one import at a time.
    for run in [&fourth, &third, &out] {
        imports::undo(&app.store, run["id"].as_str().unwrap(), &app.admin).unwrap();
    }
    assert_eq!(counts(&app), after_first);
    assert!(app.issue("Drain the old queue")["project_id"].is_null() && app.issue("Drain the old queue")["archived_at"].is_string());
}

#[tokio::test]
async fn linear_labels_that_a_destination_already_has_are_reused_not_doubled() {
    let app = app();
    let core = app.one("SELECT id FROM teams WHERE key = 'CORE'");
    // CORE has its own Bug, and a single-pick group that two labels of one issue would break.
    app.store.mutate(&app.admin, None, &[mm("labels", "own-bug", "create", json!({"team_id": core, "name": "bug"}))]).unwrap();
    let mut b = whole(&app, "OPS, LAB").await;
    b.issues[0].labels.push("Large".into());
    run_whole(&app, &b, json!({"team_id": core, "more_teams": {"LAB": {"new_team": {"name": "Research", "key": "LAB"}}}}));
    assert_eq!(app.q("SELECT t.key FROM labels l LEFT JOIN teams t ON t.id = l.team_id WHERE lower(l.name) = 'bug'"), vec![vec![json!("CORE")]], "no second one, in the workspace or in Research");
    assert_eq!(app.one("SELECT COUNT(*) FROM labels WHERE name = 'Chore' AND team_id IS NULL"), 1);
    let pager = app.issue("Move the pager");
    assert!(pager["label_ids"].as_array().unwrap().contains(&json!("own-bug")));
    assert_eq!(app.label_names(&pager), vec!["Imported", "Large", "Small", "bug"]);
    assert_eq!(app.one("SELECT exclusive FROM labels WHERE name = 'Size'"), 0, "the group allows what the issue carries");
}

#[tokio::test]
async fn an_import_suggests_inviting_active_people_only_and_invites_nobody_unasked() {
    let app = app();
    let b = whole(&app, "OPS").await;
    let id = imports::save(&app.store, &app.admin, &b).unwrap();
    let review = imports::review(&app.store, &id, None).unwrap();
    let suggestion = |who: &str| review["people"].as_array().unwrap().iter().find(|p| p["id"] == who).unwrap()["suggestion"]["action"].clone();
    assert_eq!((suggestion("u-ada"), suggestion("u-eve")), (json!("member"), json!("invite")));
    assert_eq!((suggestion("u-old"), suggestion("u-bot")), (json!("skip"), json!("skip")), "closed accounts and apps");
    let opts = Options::parse(&input(json!({"new_team":{"name":"Operations","key":"OPS"}}))).unwrap();
    let out = imports::run(&app.store, &id, &app.admin, &opts).unwrap();
    assert_eq!(out["summary"]["invited"], json!([]));
    assert_eq!(app.one("SELECT COUNT(*) FROM invites"), 0);
}
