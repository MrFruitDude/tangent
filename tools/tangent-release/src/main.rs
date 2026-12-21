//! `tangent-release`: report releases to a Tangent server from CI (RLS-17). Open source, like
//! the rest of Tangent; any CI system that can run a command can use it, and
//! `tools/ci/tangent-release.yml` shows a GitHub Actions workflow.
//!
//! ```text
//! tangent-release sync     [--name NAME] [--version VERSION] [--from SHA] [--dry-run]
//! tangent-release complete [--version VERSION]
//! tangent-release update   --stage STAGE [--version VERSION]
//! ```
//!
//! Every command needs the server's address (`--server` or `TANGENT_URL`) and the pipeline's
//! access key (`--key` or `TANGENT_RELEASE_KEY`), generated in Settings › Releases. Personal
//! tokens are refused by the server.
//!
//! `sync` reads the commits since the pipeline's latest release (or since `--from`; only HEAD
//! when there is neither, or when that commit is not in this history), with each commit's
//! message and changed files, and sends them: the server keeps the commits that pass the
//! pipeline's path filters, finds issue identifiers (`ENG-123`) in their messages, and adds those
//! issues to the release for HEAD. A continuous pipeline makes one completed release per run; a
//! scheduled pipeline adds to its current release. The release name and version default to the
//! short HEAD commit. Run it in a full clone (GitHub: `fetch-depth: 0`).
//!
//! `complete` moves the scheduled pipeline's current release (or `--version`) to its completed
//! stage; `update --stage` moves it to the named stage.
//!
//! Exit codes: 0 done, 1 the server refused or could not be reached, 2 bad usage or git failed.

use serde_json::{Value as Json, json};
use std::process::{Command, ExitCode};

const USAGE: &str = "usage: tangent-release <sync|complete|update> [--server URL] [--key KEY] [--name NAME] [--version VERSION] [--stage STAGE] [--from SHA] [--dry-run] [--repo PATH]
  sync      add the issues named in new commits to the pipeline's release
  complete  complete the current (or named) release of a scheduled pipeline
  update    move the current (or named) release to --stage
environment: TANGENT_URL (server), TANGENT_RELEASE_KEY (pipeline access key)";

#[derive(Default, Debug)]
struct Args {
    command: String,
    server: Option<String>,
    key: Option<String>,
    name: Option<String>,
    version: Option<String>,
    stage: Option<String>,
    from: Option<String>,
    repo: Option<String>,
    dry_run: bool,
}

fn parse(argv: &[String]) -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = argv.iter();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> { inline.clone().or_else(|| it.next().cloned()).ok_or_else(|| format!("{name} needs a value")) };
        match flag.as_str() {
            "--server" => a.server = Some(value("--server")?),
            "--key" => a.key = Some(value("--key")?),
            "--name" => a.name = Some(value("--name")?),
            "--version" => a.version = Some(value("--version")?),
            "--stage" => a.stage = Some(value("--stage")?),
            "--from" => a.from = Some(value("--from")?),
            "--repo" => a.repo = Some(value("--repo")?),
            "--dry-run" => a.dry_run = true,
            "-h" | "--help" => return Err(String::new()),
            f if f.starts_with('-') => return Err(format!("unknown option {f}")),
            c if a.command.is_empty() => a.command = c.to_string(),
            c => return Err(format!("unexpected argument {c}")),
        }
    }
    if !matches!(a.command.as_str(), "sync" | "complete" | "update") {
        return Err(if a.command.is_empty() { "name a command".into() } else { format!("unknown command {}", a.command) });
    }
    if a.command == "update" && a.stage.is_none() {
        return Err("update needs --stage".into());
    }
    Ok(a)
}

/// Issue identifiers in `text`: a letter, up to six more letters or digits, a dash and a number
/// (`ENG-123`), not inside a longer word. Upper-cased, in order, once each.
fn issue_keys(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out: Vec<String> = vec![];
    let mut i = 0;
    while i < b.len() {
        let starts = b[i].is_ascii_alphabetic() && (i == 0 || !b[i - 1].is_ascii_alphanumeric());
        if !starts {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < b.len() && b[j].is_ascii_alphanumeric() {
            j += 1;
        }
        if j - i <= 7 && j + 1 < b.len() && b[j] == b'-' && b[j + 1].is_ascii_digit() {
            let mut k = j + 1;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            let ends = k == b.len() || !b[k].is_ascii_alphanumeric();
            let key = text[i..j].to_ascii_uppercase();
            if ends && key.chars().any(|c| c.is_ascii_alphabetic()) {
                let id = format!("{key}-{}", &text[j + 1..k]);
                if !out.contains(&id) {
                    out.push(id);
                }
            }
            i = k;
        } else {
            i = j;
        }
    }
    out
}

struct Git {
    dir: Option<String>,
}

impl Git {
    fn run(&self, args: &[&str]) -> Result<String, String> {
        let mut cmd = Command::new("git");
        if let Some(d) = &self.dir {
            cmd.arg("-C").arg(d);
        }
        let out = cmd.args(args).output().map_err(|e| format!("could not run git: {e}"))?;
        if !out.status.success() {
            return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    fn ok(&self, args: &[&str]) -> bool {
        self.run(args).is_ok()
    }

    /// The commits after `from` up to HEAD, newest first (only HEAD without a usable `from`).
    fn range(&self, from: Option<&str>) -> Result<Vec<String>, String> {
        let head = self.run(&["rev-parse", "HEAD"])?.trim().to_string();
        let from = from.filter(|f| self.ok(&["cat-file", "-e", &format!("{f}^{{commit}}")]) && self.ok(&["merge-base", "--is-ancestor", f, &head]));
        match from {
            Some(f) => Ok(self.run(&["rev-list", &format!("{f}..{head}")])?.lines().map(str::to_string).filter(|l| !l.is_empty()).collect()),
            None => Ok(vec![head]),
        }
    }

    fn message(&self, sha: &str) -> Result<String, String> {
        self.run(&["show", "-s", "--format=%B", sha])
    }

    /// Files a commit changed (a merge: against its first parent).
    fn files(&self, sha: &str) -> Result<Vec<String>, String> {
        let parents = self.run(&["rev-list", "--parents", "-n", "1", sha])?;
        let n = parents.split_whitespace().count();
        let out = if n <= 1 {
            self.run(&["diff-tree", "--no-commit-id", "--name-only", "-r", "--root", sha])?
        } else {
            self.run(&["diff", "--name-only", &format!("{sha}^1"), sha])?
        };
        Ok(out.lines().map(str::to_string).filter(|l| !l.is_empty()).collect())
    }
}

async fn call(client: &reqwest::Client, server: &str, key: &str, method: reqwest::Method, path: &str, body: Option<Json>) -> Result<Json, String> {
    let url = format!("{}{path}", server.trim_end_matches('/'));
    let mut req = client.request(method, &url).bearer_auth(key);
    if let Some(b) = body {
        req = req.header(reqwest::header::CONTENT_TYPE, "application/json").body(b.to_string());
    }
    let res = req.send().await.map_err(|e| format!("could not reach {url}: {e}"))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    let json: Json = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "error": text }));
    if !status.is_success() {
        let msg = json["error"]["message"].as_str().or(json["error"].as_str()).unwrap_or(&text);
        return Err(format!("{} {}: {}", status.as_u16(), path, msg));
    }
    Ok(json)
}

fn describe(release: &Json) -> String {
    let name = release["name"].as_str().unwrap_or("?");
    let stage = release["stage"].as_str().unwrap_or("?");
    format!("{name} ({stage})")
}

async fn run(a: Args) -> Result<(), (u8, String)> {
    let server = a.server.clone().or_else(|| std::env::var("TANGENT_URL").ok()).filter(|s| !s.is_empty()).ok_or((2, "set --server or TANGENT_URL".to_string()))?;
    let key = a.key.clone().or_else(|| std::env::var("TANGENT_RELEASE_KEY").ok()).filter(|s| !s.is_empty()).ok_or((2, "set --key or TANGENT_RELEASE_KEY to the pipeline's access key".to_string()))?;
    let client = reqwest::Client::builder().user_agent(concat!("tangent-release/", env!("CARGO_PKG_VERSION"))).build().map_err(|e| (1, e.to_string()))?;
    let fail = |e: String| (1u8, e);
    match a.command.as_str() {
        "sync" => {
            let git = Git { dir: a.repo.clone() };
            let info = call(&client, &server, &key, reqwest::Method::GET, "/api/releases/ci/pipeline", None).await.map_err(fail)?;
            let from = a.from.clone().or_else(|| info["latest_release"]["commit_sha"].as_str().map(str::to_string));
            let shas = git.range(from.as_deref()).map_err(|e| (2, e))?;
            let head = shas.first().cloned().unwrap_or_default();
            let mut commits = vec![];
            let mut keys: Vec<String> = vec![];
            for sha in &shas {
                let message = git.message(sha).map_err(|e| (2, e))?;
                let files = git.files(sha).map_err(|e| (2, e))?;
                for k in issue_keys(&message) {
                    if !keys.contains(&k) {
                        keys.push(k);
                    }
                }
                commits.push(json!({ "sha": sha, "message": message, "files": files }));
            }
            let pipeline = info["pipeline"]["name"].as_str().unwrap_or("?");
            println!("pipeline {pipeline}: {} commit(s) since {}, issue keys: {}", shas.len(), from.as_deref().map(|f| &f[..f.len().min(7)]).unwrap_or("the start"), if keys.is_empty() { "none".into() } else { keys.join(", ") });
            if a.dry_run {
                return Ok(());
            }
            let mut body = json!({ "commit_sha": head, "commits": commits });
            if let Some(n) = &a.name {
                body["name"] = json!(n);
            }
            if let Some(v) = &a.version {
                body["version"] = json!(v);
            }
            let out = call(&client, &server, &key, reqwest::Method::POST, "/api/releases/ci/sync", Some(body)).await.map_err(fail)?;
            if out["release"].is_null() {
                println!("no release: {}", out["skipped"].as_str().unwrap_or("nothing to report"));
            } else {
                let issues: Vec<&str> = out["issues"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
                println!("release {}: {} issue(s) {}", describe(&out["release"]), issues.len(), issues.join(", "));
            }
        }
        "complete" | "update" => {
            let mut body = json!({});
            if let Some(v) = &a.version {
                body["version"] = json!(v);
            }
            let path = if a.command == "complete" { "/api/releases/ci/complete" } else { "/api/releases/ci/update" };
            if let Some(s) = &a.stage {
                body["stage"] = json!(s);
            }
            let out = call(&client, &server, &key, reqwest::Method::POST, path, Some(body)).await.map_err(fail)?;
            println!("release {}", describe(&out["release"]));
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse(&argv) {
        Ok(a) => a,
        Err(e) => {
            if !e.is_empty() {
                eprintln!("tangent-release: {e}");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(if e.is_empty() { 0 } else { 2 });
        }
    };
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("tangent-release: {e}");
            return ExitCode::from(1);
        }
    };
    match rt.block_on(run(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, e)) => {
            eprintln!("tangent-release: {e}");
            ExitCode::from(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_issue_keys_in_messages() {
        assert_eq!(issue_keys("Fix ENG-12 and eng-7 (see WEB2-301)."), vec!["ENG-12", "ENG-7", "WEB2-301"]);
        assert!(issue_keys("abcdefgh-1 ENG- ENG-1x 12-3").is_empty());
        assert_eq!(issue_keys("ENG-1 ENG-1"), vec!["ENG-1"]);
    }

    #[test]
    fn parses_flags() {
        let a = parse(&["sync".into(), "--name=Web 1.0".into(), "--version".into(), "1.0".into(), "--dry-run".into()]).unwrap();
        assert_eq!((a.command.as_str(), a.name.as_deref(), a.version.as_deref(), a.dry_run), ("sync", Some("Web 1.0"), Some("1.0"), true));
        assert!(parse(&["update".into()]).is_err());
        assert!(parse(&["ship".into()]).is_err());
    }
}
