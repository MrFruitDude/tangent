//! The open-source CI reporter `tangent-release` (RLS-17) against a running server and a real
//! git repository: it scans new commits for issue keys, honours path filters, reports
//! continuous and scheduled releases with a pipeline access key, and a personal token is refused.

use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use tangent_server::auth::{self, AuthConfig, Mailer};
use tangent_server::compat::Config;
use tangent_server::store::Mutation;
use tangent_server::{Store, router_full, seed};

fn m(entity: &str, id: &str, kind: &str, data: Value) -> Mutation {
    serde_json::from_value(json!({"mutation_id": format!("m-{id}-{}", uuid::Uuid::new_v4()), "entity": entity, "id": id, "kind": kind, "data": data})).unwrap()
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "CI")
        .env("GIT_AUTHOR_EMAIL", "ci@example.com")
        .env("GIT_COMMITTER_NAME", "CI")
        .env("GIT_COMMITTER_EMAIL", "ci@example.com")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(dir: &Path, file: &str, message: &str) -> String {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, uid()).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

/// Run the CLI in `dir` (blocking, off the server's runtime). (exit code, stdout, stderr).
async fn cli(dir: &Path, server: &str, key: &str, args: &[&str]) -> (i32, String, String) {
    let (dir, server, key) = (dir.to_path_buf(), server.to_string(), key.to_string());
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    tokio::task::spawn_blocking(move || {
        let out = Command::new(env!("CARGO_BIN_EXE_tangent-release")).current_dir(&dir).args(&args).env("TANGENT_URL", &server).env("TANGENT_RELEASE_KEY", &key).output().unwrap();
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cli_reports_releases_from_a_git_repository() {
    let store = Store::open_memory().unwrap();
    let ada = store.create_user("Ada Admin", Some("ada@example.com"), "#111").unwrap();
    auth::set_role(&store, &ada, "admin").unwrap();
    let (eng, _) = seed::create_team(&store, &ada, "ENG", "Engineering", "#000").unwrap();
    let mut issues = vec![];
    for t in ["Crash on launch", "Slow search", "Docs typo", "Later work"] {
        let id = uid();
        store.mutate(&ada, None, &[m("issues", &id, "create", json!({"team_id": eng, "title": t}))]).unwrap();
        issues.push(id);
    }
    let web = uid();
    store.mutate(&ada, None, &[m("release_pipelines", &web, "create", json!({"name": "Web", "type": "continuous", "path_filters": ["app/**"]}))]).unwrap();
    let ios = uid();
    store.mutate(&ada, None, &[m("release_pipelines", &ios, "create", json!({"name": "iOS", "type": "scheduled"}))]).unwrap();
    let personal = store.create_token(&ada, "native").unwrap();
    let store = Arc::new(store);
    let (web_key, _) = tangent_server::release_ci::create_key(&store, &ada, &web, "CI").unwrap();
    let (ios_key, _) = tangent_server::release_ci::create_key(&store, &ada, &ios, "CI").unwrap();
    let (mailer, _) = Mailer::capture();
    let app = router_full(store.clone(), Config::new("http://tangent.test"), AuthConfig::new(None, "http://tangent.test", mailer));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let tmp = std::env::temp_dir().join(format!("tangent-release-{}", uid()));
    std::fs::create_dir_all(&tmp).unwrap();
    git(&tmp, &["init", "-q", "-b", "main"]);
    commit(&tmp, "README.md", "Initial commit");
    commit(&tmp, "app/main.rs", "Fix ENG-1: guard the launch path");
    let head = commit(&tmp, "docs/guide.md", "ENG-3 fix a typo in the guide");

    let releases = |pipeline: &str| -> Vec<Value> {
        store.bootstrap().unwrap()["entities"]["releases"].as_array().cloned().unwrap_or_default().into_iter().filter(|r| r["pipeline_id"] == pipeline).collect()
    };
    let issues_in = |release: &str| -> Vec<String> {
        let mut v: Vec<String> = store.bootstrap().unwrap()["entities"]["issue_releases"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|l| l["release_id"] == release)
            .map(|l| l["issue_id"].as_str().unwrap().to_string())
            .collect();
        v.sort();
        v
    };

    // A personal token is refused.
    let (code, _, err) = cli(&tmp, &server, &personal, &["sync"]).await;
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("403") && err.contains("access key"), "{err}");
    assert!(releases(&web).is_empty());

    // First run, no release yet: only HEAD (a docs commit outside app/**) is read, so nothing ships.
    let (code, out, err) = cli(&tmp, &server, &web_key, &["sync"]).await;
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("1 commit(s)") && out.contains("ENG-3") && out.contains("no release"), "{out}");
    assert!(releases(&web).is_empty());

    // From a given commit: the app/ commit counts (ENG-1), the docs one doesn't (ENG-3).
    let root = git(&tmp, &["rev-list", "--max-parents=0", "HEAD"]);
    let (code, out, err) = cli(&tmp, &server, &web_key, &["sync", "--from", &root]).await;
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("2 commit(s)") && out.contains("ENG-1") && out.contains("ENG-3"), "{out}");
    let rel = releases(&web);
    assert_eq!(rel.len(), 1, "{rel:?}");
    assert_eq!(rel[0]["commit_sha"], head);
    assert_eq!(rel[0]["name"], head[..7]);
    assert_eq!(rel[0]["status"], "completed");
    assert_eq!(issues_in(rel[0]["id"].as_str().unwrap()), vec![issues[0].clone()]);

    // The next push: only commits since the latest release are read.
    commit(&tmp, "app/search.rs", "Speed up search (ENG-2)");
    let (code, out, err) = cli(&tmp, &server, &web_key, &["sync", "--name", "Web 2"]).await;
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("1 commit(s)") && out.contains("ENG-2") && !out.contains("ENG-1"), "{out}");
    let latest = releases(&web).into_iter().find(|r| r["name"] == "Web 2").expect("named release");
    assert_eq!(issues_in(latest["id"].as_str().unwrap()), vec![issues[1].clone()]);

    // Dry run: prints, changes nothing.
    commit(&tmp, "app/later.rs", "ENG-4 later");
    let before = releases(&web).len();
    let (code, out, _) = cli(&tmp, &server, &web_key, &["sync", "--dry-run"]).await;
    assert_eq!(code, 0);
    assert!(out.contains("ENG-4"), "{out}");
    assert_eq!(releases(&web).len(), before);

    // Scheduled pipeline: sync adds to the current release, complete ships it.
    let (code, out, err) = cli(&tmp, &server, &ios_key, &["sync", "--from", &root, "--version", "1.0"]).await;
    assert_eq!(code, 0, "{out}{err}");
    let r = releases(&ios);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0]["status"], "started");
    assert_eq!(issues_in(r[0]["id"].as_str().unwrap()).len(), 4, "no path filters on iOS: every key counts");
    let (code, out, err) = cli(&tmp, &server, &ios_key, &["complete"]).await;
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("1.0 (Released)"), "{out}");
    let (code, _, err) = cli(&tmp, &server, &ios_key, &["update"]).await;
    assert_eq!(code, 2, "update needs --stage: {err}");

    let _ = std::fs::remove_dir_all(&tmp);
}

/// Wave 26 fix: CI builds only the CLI. It is a package of its own (tools/tangent-release) that
/// depends on none of the server's crates, and the GitHub Action installs that package (never
/// `tangent-server`, whose library every binary in it would compile) and caches the binary.
#[test]
fn the_action_builds_only_the_cli_package_and_caches_it() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let manifest = std::fs::read_to_string(root.join("tools/tangent-release/Cargo.toml")).expect("tools/tangent-release/Cargo.toml");
    assert!(manifest.contains("name = \"tangent-release\""), "{manifest}");
    for heavy in ["tangent-server", "axum", "rusqlite", "async-graphql", "lettre"] {
        assert!(!manifest.contains(heavy), "the CLI package must not depend on {heavy}");
    }
    assert!(root.join("tools/tangent-release/Cargo.lock").exists(), "--locked needs the CLI's own lockfile");
    let action = std::fs::read_to_string(root.join("tools/ci/tangent-release/action.yml")).unwrap();
    let install: Vec<&str> = action.lines().filter(|l| l.contains("cargo install")).collect();
    assert!(!install.is_empty(), "the Action installs the CLI");
    for l in &install {
        assert!(l.trim_end().ends_with(" tangent-release"), "installs the tangent-release package only: {l}");
        assert!(!l.contains("tangent-server"), "{l}");
    }
    assert!(action.contains("actions/cache@"), "the installed binary is cached between runs");
}
