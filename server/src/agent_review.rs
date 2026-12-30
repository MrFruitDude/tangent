//! Guided reviews and agent coding-session review (wave 31 `agent-review`: REV-15, REV-16,
//! REV-27, REV-36, REV-38).
//!
//! - **Workspace settings** (`agent_review_settings`, one row): `guides_enabled` (Settings ›
//!   Integrations › GitHub › Pull requests, "Generate pull request guides", on by default),
//!   `guide_model` (the model guides use; null: the workspace's coding model through Settings ›
//!   AI) and `require_signed_commits` (coding sessions' commits must be signed).
//!   `GET /api/code-review/settings` (everyone signed in), `PUT` (admins; audited).
//! - **Guides** (REV-15): `GET /api/github/pr/{owner}/{repo}/{number}/guide[?host=&refresh=1]`.
//!   The model (through `ai::gateway`, feature `pr_guide`, metered and spend-limited like any
//!   call) groups the changed files into explained sections; the server keeps only paths the diff
//!   has, gives each file one section, puts files the model left out in "Other changes", and
//!   orders core sections before supporting ones. One guide per head commit (`pr_guides`), so a
//!   new push makes a new guide. Same gate as the diff tab (`pr_detail::target`: members, code
//!   access). With guides off: `{enabled: false}` and no model call.
//! - **Reviewed files** (REV-16 "Hide reviewed"): `PUT …/reviewed {path, reviewed}` marks a file
//!   reviewed for me (`pr_reviewed_files`, with a hash of the file's diff). A file whose diff
//!   changed since is no longer reviewed, as on GitHub. The guide answer lists mine.
//! - **Conflicts** (REV-38): `GET …/conflicts`: whether GitHub reports the pull request as
//!   conflicting, and the files both it and its base changed since they split (read through the
//!   compare API), for the agent chat draft the "Resolve conflicts" button opens.
//! - **Commit signing key** (REV-27): `GET/POST/DELETE /api/account/signing-key`. Tangent makes
//!   an Ed25519 SSH key for me; the private half is sealed with the server's key and never
//!   leaves the server; the public half (OpenSSH format) is what I add to GitHub as a signing
//!   key. Coding sessions sign through `POST /api/agent-sessions/{id}/sign {payload}` with the
//!   agent's own token: an SSH signature (`SSHSIG`, namespace `git`, the format `git commit -S`
//!   with `gpg.format=ssh` writes and `git verify-commit` checks) made with the key of the person
//!   the session works for. `GET /api/agent-sessions/{id}/commit-signing` tells the agent whether
//!   it must sign and whether it can. With signing required and no key, signing is refused:
//!   the session can't commit for that person.
//! - **Live agent diff** (REV-36): the coding agent sends its working tree's diff (committed and
//!   uncommitted changes against the base, plus which paths are uncommitted) to
//!   `PUT /api/agent-sessions/{id}/diff` whenever it changes; each change is a new revision.
//!   People who see the session read `GET /api/agent-sessions/{id}/diff[?since=<revision>]`
//!   and the apps poll it while the session works. Commits the agent reports come with their raw
//!   objects, so the server checks each one's SHA and, when signing is required, that it carries
//!   a valid signature from the session person's key; an update with an unsigned commit is
//!   refused (and the refusal is shown with the diff).

use crate::Store;
use crate::audit;
use crate::auth::{error, internal, json_body, reply};
use crate::compat::CompatState;
use crate::pr_changes::{DIFF_MAX, raw};
use crate::pr_detail::{Target, rest, rest_all, target};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD as B64, STANDARD_NO_PAD as B64_NO_PAD};
use ring::rand::SystemRandom;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256, Sha512};
use std::collections::{HashMap, HashSet};

const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS agent_review_settings (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  guides_enabled INTEGER NOT NULL DEFAULT 1,
  guide_model TEXT,
  require_signed_commits INTEGER NOT NULL DEFAULT 0,
  updated_by TEXT,
  updated_ms INTEGER
);
CREATE TABLE IF NOT EXISTS pr_guides (
  host TEXT NOT NULL,
  repo TEXT NOT NULL,
  number INTEGER NOT NULL,
  head_sha TEXT NOT NULL,
  sections TEXT NOT NULL,
  files TEXT NOT NULL,
  model TEXT,
  created_ms INTEGER NOT NULL,
  PRIMARY KEY (host, repo, number, head_sha)
);
CREATE TABLE IF NOT EXISTS pr_reviewed_files (
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  host TEXT NOT NULL,
  repo TEXT NOT NULL,
  number INTEGER NOT NULL,
  path TEXT NOT NULL,
  diff_hash TEXT NOT NULL,
  created_ms INTEGER NOT NULL,
  PRIMARY KEY (user_id, host, repo, number, path)
);
CREATE TABLE IF NOT EXISTS commit_signing_keys (
  user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
  public_key TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  sealed TEXT NOT NULL,
  created_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS agent_session_diffs (
  session_id TEXT PRIMARY KEY REFERENCES agent_sessions(id) ON DELETE CASCADE,
  revision INTEGER NOT NULL DEFAULT 0,
  diff TEXT NOT NULL DEFAULT '',
  uncommitted TEXT NOT NULL DEFAULT '[]',
  base_sha TEXT,
  head_sha TEXT,
  branch TEXT,
  commits TEXT NOT NULL DEFAULT '[]',
  refusal TEXT,
  updated_ms INTEGER NOT NULL
);
"#;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)
}

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/code-review/settings", get(get_settings).put(put_settings))
        .route("/api/github/pr/{owner}/{repo}/{number}/guide", get(guide))
        .route("/api/github/pr/{owner}/{repo}/{number}/reviewed", get(get_reviewed).put(put_reviewed))
        .route("/api/github/pr/{owner}/{repo}/{number}/conflicts", get(conflicts))
        .route("/api/account/signing-key", get(get_key).post(create_key).delete(delete_key))
        .route("/api/agent-sessions/{id}/commit-signing", get(commit_signing))
        .route("/api/agent-sessions/{id}/sign", post(sign))
        .route("/api/agent-sessions/{id}/diff", put(put_diff).get(get_diff))
}

type PrPath = Path<(String, String, String)>;

// ---- workspace settings ------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Settings {
    pub guides_enabled: bool,
    pub guide_model: Option<String>,
    pub require_signed_commits: bool,
}

pub fn settings(c: &Connection) -> rusqlite::Result<Settings> {
    Ok(c.query_row("SELECT guides_enabled, guide_model, require_signed_commits FROM agent_review_settings WHERE id = 1", [], |r| {
        Ok(Settings { guides_enabled: r.get(0)?, guide_model: r.get(1)?, require_signed_commits: r.get(2)? })
    })
    .optional()?
    .unwrap_or(Settings { guides_enabled: true, guide_model: None, require_signed_commits: false }))
}

fn settings_json(s: &Settings) -> Json {
    json!({ "guides_enabled": s.guides_enabled, "guide_model": s.guide_model, "require_signed_commits": s.require_signed_commits })
}

async fn get_settings(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = crate::auth::signed_in(&st.store, &headers) {
        return r;
    }
    match st.store.with_conn(settings) {
        Ok(s) => reply(StatusCode::OK, settings_json(&s)),
        Err(e) => internal(e),
    }
}

async fn put_settings(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let admin = match crate::auth::admin(&st.store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let body = match json_body(&body, "send {guides_enabled?, guide_model?, require_signed_commits?}") {
        Ok(b) => b,
        Err(r) => return r,
    };
    let before = match st.store.with_conn(settings) {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    let mut next = before.clone();
    for (k, v) in &body {
        match (k.as_str(), v) {
            ("guides_enabled", Json::Bool(b)) => next.guides_enabled = *b,
            ("require_signed_commits", Json::Bool(b)) => next.require_signed_commits = *b,
            ("guide_model", Json::Null) => next.guide_model = None,
            ("guide_model", Json::String(m)) => {
                let m = m.trim();
                if m.is_empty() || m == "auto" {
                    next.guide_model = None;
                    continue;
                }
                match st.store.with_conn(|c| crate::ai::catalog::get(c, m)) {
                    Ok(Some(model)) if model.enabled => next.guide_model = Some(model.id),
                    Ok(Some(model)) => return error(StatusCode::BAD_REQUEST, format!("{} is switched off in Settings › AI", model.label)),
                    Ok(None) => return error(StatusCode::BAD_REQUEST, format!("{m} is not in the model list (Settings › AI)")),
                    Err(e) => return internal(e),
                }
            }
            ("guides_enabled" | "require_signed_commits", _) => return error(StatusCode::BAD_REQUEST, format!("{k} is true or false")),
            ("guide_model", _) => return error(StatusCode::BAD_REQUEST, "guide_model is a model id, or null for the workspace's coding model"),
            _ => return error(StatusCode::BAD_REQUEST, format!("unknown setting {k}")),
        }
    }
    let origin = audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let saved = st.store.with_conn(|c| -> rusqlite::Result<()> {
        c.execute(
            "INSERT INTO agent_review_settings (id, guides_enabled, guide_model, require_signed_commits, updated_by, updated_ms) VALUES (1, ?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT(id) DO UPDATE SET guides_enabled = excluded.guides_enabled, guide_model = excluded.guide_model, \
             require_signed_commits = excluded.require_signed_commits, updated_by = excluded.updated_by, updated_ms = excluded.updated_ms",
            params![next.guides_enabled, next.guide_model, next.require_signed_commits, admin, now],
        )?;
        if before.guides_enabled != next.guides_enabled || before.guide_model != next.guide_model {
            audit::log(c, &origin, now, "workspace.pr_guides_changed", Some(&admin), None, json!({ "enabled": next.guides_enabled, "model": next.guide_model }))?;
        }
        if before.require_signed_commits != next.require_signed_commits {
            audit::log(c, &origin, now, "workspace.signed_commits_changed", Some(&admin), None, json!({ "required": next.require_signed_commits }))?;
        }
        Ok(())
    });
    match saved {
        Ok(()) => reply(StatusCode::OK, settings_json(&next)),
        Err(e) => internal(e),
    }
}

// ---- diffs on the server -----------------------------------------------------------------------

/// One file of a unified diff: its path, the text of its part of the diff, its line counts.
#[derive(Clone, Debug)]
pub struct DiffPart {
    pub path: String,
    pub text: String,
    pub additions: usize,
    pub deletions: usize,
}

/// Split a `git diff` into its files (the new path; the old one for deletions).
pub fn split_diff(diff: &str) -> Vec<DiffPart> {
    let mut out: Vec<DiffPart> = vec![];
    for chunk in diff.split("\ndiff --git ").enumerate().map(|(i, c)| if i == 0 { c.strip_prefix("diff --git ").unwrap_or(c) } else { c }) {
        if chunk.trim().is_empty() || !diff.contains("diff --git ") {
            continue;
        }
        let first = chunk.lines().next().unwrap_or_default();
        let mut path = first.rsplit_once(" b/").map(|(_, p)| p.to_string()).unwrap_or_default();
        let mut in_hunk = false;
        let (mut additions, mut deletions) = (0, 0);
        for line in chunk.lines().skip(1) {
            if line.starts_with("@@") {
                in_hunk = true;
                continue;
            }
            if !in_hunk {
                if let Some(p) = line.strip_prefix("+++ b/") {
                    path = p.to_string();
                } else if line == "+++ /dev/null" {
                    // A deletion: keep the old path from the header.
                }
                continue;
            }
            if line.starts_with('+') {
                additions += 1;
            } else if line.starts_with('-') {
                deletions += 1;
            }
        }
        if path.is_empty() {
            continue;
        }
        out.push(DiffPart { path, text: format!("diff --git {chunk}"), additions, deletions });
    }
    out
}

fn hash_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// A rough file category for the guide prompt and section order (the apps categorise for
/// display with `.gitattributes` and their own rules).
pub fn category(path: &str) -> &'static str {
    let p = path.to_ascii_lowercase();
    let name = p.rsplit('/').next().unwrap_or(&p);
    let lock = ["cargo.lock", "package-lock.json", "yarn.lock", "pnpm-lock.yaml", "package.resolved", "gemfile.lock", "poetry.lock", "go.sum"];
    if lock.contains(&name) || p.contains("/generated/") || p.starts_with("generated/") || name.contains(".generated.") || name.ends_with(".pb.go") {
        return "generated";
    }
    if p.starts_with("tests/") || p.starts_with("test/") || p.contains("/tests/") || p.contains("/test/") || p.contains("__tests__") || name.contains("_test.") || name.contains(".test.") || name.contains(".spec.") || name.starts_with("test_") || p.contains("tests/") && name.ends_with(".swift") || name.ends_with("tests.swift") {
        return "test";
    }
    if name.ends_with(".md") || name.ends_with(".mdx") || p.starts_with("docs/") || p.contains("/docs/") {
        return "documentation";
    }
    "implementation"
}

// ---- guides (REV-15) ---------------------------------------------------------------------------

const GUIDE_SYSTEM: &str = "You write review guides for pull requests. Group the changed files into a few sections a reviewer can read in order. \
Each section explains why that part of the change exists and what it affects, so the reviewer sees the intent before the code. \
Put the core implementation first; put tests, documentation, generated files and other supporting changes in later sections. \
Answer with one JSON object and nothing else: {\"sections\": [{\"title\": \"a short title\", \"kind\": \"core\" or \"supporting\", \"explanation\": \"one to four sentences in Markdown\", \"files\": [\"paths from the list\"]}]}. \
Use each file once.";

/// Most diff text one guide prompt carries, and per file.
const PROMPT_MAX: usize = 60_000;
const PROMPT_FILE_MAX: usize = 4_000;
const MAX_SECTIONS: usize = 12;

pub fn guide_prompt(title: &str, body: &str, parts: &[DiffPart]) -> String {
    let mut out = format!("Pull request: {title}\n\nDescription:\n{}\n\nChanged files ({}):\n", if body.trim().is_empty() { "(none)" } else { body.trim() }, parts.len());
    for p in parts {
        out.push_str(&format!("- {} ({}, +{} -{})\n", p.path, category(&p.path), p.additions, p.deletions));
    }
    out.push_str("\nThe diff:\n");
    let mut used = 0;
    for p in parts {
        if used >= PROMPT_MAX {
            out.push_str(&format!("(diff of {} left out: the prompt is full)\n", p.path));
            continue;
        }
        let mut text: String = p.text.chars().take(PROMPT_FILE_MAX.min(PROMPT_MAX - used)).collect();
        if text.len() < p.text.len() {
            text.push_str("\n(cut)\n");
        }
        used += text.len();
        out.push_str(&text);
        if !text.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// The first JSON object in a model's answer (it may wrap it in prose or a code fence).
fn json_in(text: &str) -> Option<Json> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    serde_json::from_str(text.get(start..=end)?).ok()
}

/// The model's sections, made safe: only the diff's paths, each in one section, empty sections
/// dropped, files the model left out in "Other changes", core sections first.
pub fn shape_sections(answer: &str, parts: &[DiffPart]) -> Vec<Json> {
    let known: HashSet<&str> = parts.iter().map(|p| p.path.as_str()).collect();
    let mut placed: HashSet<String> = HashSet::new();
    let mut core = vec![];
    let mut supporting = vec![];
    let sections = json_in(answer).and_then(|v| v["sections"].as_array().cloned()).unwrap_or_default();
    for s in sections.iter().take(MAX_SECTIONS) {
        let files: Vec<String> = s["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Json::as_str)
            .filter(|p| known.contains(p))
            .filter(|p| placed.insert(p.to_string()))
            .map(str::to_string)
            .collect();
        if files.is_empty() {
            continue;
        }
        let title: String = s["title"].as_str().map(str::trim).filter(|t| !t.is_empty()).unwrap_or("Changes").chars().take(120).collect();
        let explanation: String = s["explanation"].as_str().map(str::trim).unwrap_or_default().chars().take(2000).collect();
        // A section is core when the model says so, or (said nothing) when it holds implementation.
        let is_core = match s["kind"].as_str() {
            Some("core") => true,
            Some(_) => false,
            None => files.iter().any(|f| category(f) == "implementation"),
        };
        let row = json!({ "title": title, "kind": if is_core { "core" } else { "supporting" }, "explanation": explanation, "files": files });
        if is_core { core.push(row) } else { supporting.push(row) }
    }
    let rest: Vec<String> = parts.iter().map(|p| p.path.clone()).filter(|p| !placed.contains(p)).collect();
    if !rest.is_empty() {
        supporting.push(json!({ "title": "Other changes", "kind": "supporting", "explanation": "Files the guide did not place in a section.", "files": rest }));
    }
    core.into_iter().chain(supporting).enumerate().map(|(i, mut s)| {
        s["id"] = json!(format!("s{}", i + 1));
        s
    }).collect()
}

fn files_json(parts: &[DiffPart]) -> Json {
    json!(parts.iter().map(|p| json!({ "path": p.path, "category": category(&p.path), "additions": p.additions, "deletions": p.deletions })).collect::<Vec<_>>())
}

/// The pull request (title, body, head) and its diff, split into files.
async fn read_pr(st: &CompatState, t: &Target) -> Result<(Json, Vec<DiffPart>, bool), Response> {
    let b = t.base();
    let n = t.number;
    let pr = rest(st, t, reqwest::Method::GET, &format!("{b}/pulls/{n}"), None).await.map_err(|e| t.refused(st, &e))?;
    let (diff, truncated) = match raw(st, t, &format!("{b}/pulls/{n}"), "application/vnd.github.diff", DIFF_MAX).await {
        Ok(d) => d,
        Err(e) if matches!(e.status, Some(406 | 422)) => return Err(error(StatusCode::UNPROCESSABLE_ENTITY, "GitHub: this diff is too large for a guide; open it on GitHub")),
        Err(e) => return Err(t.refused(st, &e)),
    };
    Ok((pr, split_diff(&String::from_utf8_lossy(&diff)), truncated))
}

/// My reviewed files on this pull request that still have the diff I reviewed.
fn reviewed_paths(c: &Connection, user: &str, t: &Target, parts: &[DiffPart]) -> rusqlite::Result<Vec<String>> {
    let rows: Vec<(String, String)> = c
        .prepare("SELECT path, diff_hash FROM pr_reviewed_files WHERE user_id = ?1 AND host = ?2 AND repo = ?3 AND number = ?4 ORDER BY path")?
        .query_map(params![user, t.host.domain, t.repo, t.number], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let now: HashMap<&str, String> = parts.iter().map(|p| (p.path.as_str(), hash_hex(&p.text))).collect();
    Ok(rows.into_iter().filter(|(p, h)| now.get(p.as_str()) == Some(h)).map(|(p, _)| p).collect())
}

async fn guide(State(st): State<CompatState>, headers: HeaderMap, Path((owner, name, number)): PrPath, Query(q): Query<HashMap<String, String>>) -> Response {
    let t = match target(&st, &headers, &owner, &name, &number, q.get("host")).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    let s = match st.store.with_conn(settings) {
        Ok(s) => s,
        Err(e) => return internal(e),
    };
    // The guide sends the code to the workspace's AI: only for repositories an admin opened.
    if !s.guides_enabled || !t.shared {
        return reply(StatusCode::OK, json!({ "enabled": false, "repo": t.repo, "number": t.number }));
    }
    let (pr, parts, truncated) = match read_pr(&st, &t).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let head = pr["head"]["sha"].as_str().unwrap_or_default().to_string();
    let refresh = q.get("refresh").is_some_and(|v| v == "1" || v == "true");
    let cached: Option<(String, Option<String>, i64)> = if refresh {
        None
    } else {
        match st.store.with_conn(|c| {
            c.query_row("SELECT sections, model, created_ms FROM pr_guides WHERE host = ?1 AND repo = ?2 AND number = ?3 AND head_sha = ?4", params![t.host.domain, t.repo, t.number, head], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()
        }) {
            Ok(c) => c,
            Err(e) => return internal(e),
        }
    };
    let (sections, model, created) = match cached {
        Some((sections, model, created)) => (serde_json::from_str::<Json>(&sections).unwrap_or(json!([])), model, created),
        None => {
            let run = crate::ai::gateway::Run {
                user_id: t.user.clone(),
                feature: "pr_guide".into(),
                system: Some(GUIDE_SYSTEM.into()),
                prompt: guide_prompt(pr["title"].as_str().unwrap_or_default(), pr["body"].as_str().unwrap_or_default(), &parts),
                model: s.guide_model.clone(),
                ..Default::default()
            };
            let outcome = match crate::ai::gateway::start(&st.store, run).await {
                Ok(o) => o,
                Err(crate::ai::gateway::RunError::Unavailable(m)) => return error(StatusCode::SERVICE_UNAVAILABLE, m),
                Err(crate::ai::gateway::RunError::Blocked { blocked, .. }) => return error(StatusCode::PAYMENT_REQUIRED, format!("{blocked:?}")),
                Err(crate::ai::gateway::RunError::Provider { message, .. }) => return error(StatusCode::BAD_GATEWAY, format!("The model failed: {message}")),
                Err(e) => return error(StatusCode::BAD_GATEWAY, format!("{e:?}")),
            };
            let sections = json!(shape_sections(&outcome.text, &parts));
            let now = st.store.now_ms();
            let saved = st.store.with_conn(|c| {
                c.execute(
                    "INSERT OR REPLACE INTO pr_guides (host, repo, number, head_sha, sections, files, model, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![t.host.domain, t.repo, t.number, head, sections.to_string(), files_json(&parts).to_string(), outcome.model, now],
                )
            });
            if let Err(e) = saved {
                return internal(e);
            }
            (sections, Some(outcome.model), now)
        }
    };
    let reviewed = match st.store.with_conn(|c| reviewed_paths(c, &t.user, &t, &parts)) {
        Ok(r) => r,
        Err(e) => return internal(e),
    };
    reply(
        StatusCode::OK,
        json!({
            "enabled": true, "repo": t.repo, "number": t.number, "head_sha": head, "model": model,
            "generated_at": crate::time::format_ts(created), "sections": sections, "files": files_json(&parts),
            "reviewed": reviewed, "truncated": truncated,
        }),
    )
}

// ---- reviewed files (REV-16) -------------------------------------------------------------------

async fn get_reviewed(State(st): State<CompatState>, headers: HeaderMap, Path((owner, name, number)): PrPath, Query(q): Query<HashMap<String, String>>) -> Response {
    let t = match target(&st, &headers, &owner, &name, &number, q.get("host")).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    let (_, parts, _) = match read_pr(&st, &t).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    match st.store.with_conn(|c| reviewed_paths(c, &t.user, &t, &parts)) {
        Ok(r) => reply(StatusCode::OK, json!({ "reviewed": r })),
        Err(e) => internal(e),
    }
}

async fn put_reviewed(State(st): State<CompatState>, headers: HeaderMap, Path((owner, name, number)): PrPath, Query(q): Query<HashMap<String, String>>, body: Bytes) -> Response {
    let t = match target(&st, &headers, &owner, &name, &number, q.get("host")).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    let body = match json_body(&body, "send {path, reviewed: true|false}") {
        Ok(b) => b,
        Err(r) => return r,
    };
    let (Some(path), Some(on)) = (body.get("path").and_then(Json::as_str), body.get("reviewed").and_then(Json::as_bool)) else {
        return error(StatusCode::BAD_REQUEST, "send {path, reviewed: true|false}");
    };
    let (_, parts, _) = match read_pr(&st, &t).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let Some(part) = parts.iter().find(|p| p.path == path) else {
        return error(StatusCode::BAD_REQUEST, "path must be a file this pull request changes");
    };
    let now = st.store.now_ms();
    let done = st.store.with_conn(|c| -> rusqlite::Result<Vec<String>> {
        if on {
            c.execute(
                "INSERT OR REPLACE INTO pr_reviewed_files (user_id, host, repo, number, path, diff_hash, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![t.user, t.host.domain, t.repo, t.number, path, hash_hex(&part.text), now],
            )?;
        } else {
            c.execute("DELETE FROM pr_reviewed_files WHERE user_id = ?1 AND host = ?2 AND repo = ?3 AND number = ?4 AND path = ?5", params![t.user, t.host.domain, t.repo, t.number, path])?;
        }
        reviewed_paths(c, &t.user, &t, &parts)
    });
    match done {
        Ok(r) => reply(StatusCode::OK, json!({ "reviewed": r })),
        Err(e) => internal(e),
    }
}

// ---- conflicts (REV-38) ------------------------------------------------------------------------

async fn conflicts(State(st): State<CompatState>, headers: HeaderMap, Path((owner, name, number)): PrPath, Query(q): Query<HashMap<String, String>>) -> Response {
    let t = match target(&st, &headers, &owner, &name, &number, q.get("host")).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    let b = t.base();
    let n = t.number;
    let (pr_path, files_path) = (format!("{b}/pulls/{n}"), format!("{b}/pulls/{n}/files?per_page=100"));
    let (pr, files) = tokio::join!(rest(&st, &t, reqwest::Method::GET, &pr_path, None), rest_all(&st, &t, &files_path));
    let (pr, files) = match (pr, files) {
        (Ok(p), Ok(f)) => (p, f),
        (Err(e), _) | (_, Err(e)) => return t.refused(&st, &e),
    };
    let conflicted = pr["mergeable_state"].as_str() == Some("dirty") || pr["mergeable"] == json!(false);
    let head_sha = pr["head"]["sha"].as_str().unwrap_or_default();
    let base_ref = pr["base"]["ref"].as_str().unwrap_or_default();
    // What the base changed since the two split: GitHub's compare from the head to the base.
    let mut both: Vec<String> = vec![];
    let mut base_changed = 0;
    if conflicted && !head_sha.is_empty() && !base_ref.is_empty() {
        let path = format!("{b}/compare/{head_sha}...{}", encode_ref(base_ref));
        match rest(&st, &t, reqwest::Method::GET, &path, None).await {
            Ok(cmp) => {
                let on_base: HashSet<&str> = cmp["files"].as_array().into_iter().flatten().filter_map(|f| f["filename"].as_str()).collect();
                base_changed = on_base.len();
                for f in &files {
                    if let Some(p) = f["filename"].as_str()
                        && on_base.contains(p)
                    {
                        both.push(p.to_string());
                    }
                }
            }
            Err(e) => return t.refused(&st, &e),
        }
    }
    reply(
        StatusCode::OK,
        json!({
            "repo": t.repo, "number": n, "url": pr["html_url"], "title": pr["title"], "conflicted": conflicted,
            "mergeable_state": pr["mergeable_state"], "head": pr["head"]["ref"], "base": base_ref,
            "files": both, "base_changed": base_changed, "changed": files.len(),
        }),
    )
}

/// A branch name for a URL path: unreserved characters and `/` kept, the rest percent-encoded.
fn encode_ref(r: &str) -> String {
    r.bytes().map(|b| if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

// ---- commit signing keys (REV-27) --------------------------------------------------------------

fn ssh_string(out: &mut Vec<u8>, b: &[u8]) {
    out.extend((b.len() as u32).to_be_bytes());
    out.extend(b);
}

fn public_blob(pk: &[u8]) -> Vec<u8> {
    let mut v = vec![];
    ssh_string(&mut v, b"ssh-ed25519");
    ssh_string(&mut v, pk);
    v
}

/// `ssh-ed25519 AAAA… tangent-commit-signing`, as GitHub takes it.
pub fn openssh_public(pk: &[u8]) -> String {
    format!("ssh-ed25519 {} tangent-commit-signing", B64.encode(public_blob(pk)))
}

/// `SHA256:…`, as `ssh-keygen -l` and GitHub show it.
pub fn fingerprint(pk: &[u8]) -> String {
    format!("SHA256:{}", B64_NO_PAD.encode(Sha256::digest(public_blob(pk))))
}

/// What an SSH signature in namespace `git` signs: the `SSHSIG` preamble and a SHA-512 of the
/// message (OpenSSH PROTOCOL.sshsig).
fn signed_data(message: &[u8]) -> Vec<u8> {
    let mut v = b"SSHSIG".to_vec();
    ssh_string(&mut v, b"git");
    ssh_string(&mut v, b"");
    ssh_string(&mut v, b"sha512");
    ssh_string(&mut v, &Sha512::digest(message));
    v
}

/// An armored SSH signature of `message` (what `ssh-keygen -Y sign -n git` writes).
pub fn ssh_sign(pkcs8: &[u8], message: &[u8]) -> anyhow::Result<String> {
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|_| anyhow::anyhow!("the signing key does not load"))?;
    let sig = kp.sign(&signed_data(message));
    let mut blob = vec![];
    ssh_string(&mut blob, b"ssh-ed25519");
    ssh_string(&mut blob, sig.as_ref());
    let mut out = b"SSHSIG".to_vec();
    out.extend(1u32.to_be_bytes());
    ssh_string(&mut out, &public_blob(kp.public_key().as_ref()));
    ssh_string(&mut out, b"git");
    ssh_string(&mut out, b"");
    ssh_string(&mut out, b"sha512");
    ssh_string(&mut out, &blob);
    let b64 = B64.encode(out);
    let lines: Vec<&str> = b64.as_bytes().chunks(70).map(|c| std::str::from_utf8(c).unwrap_or_default()).collect();
    Ok(format!("-----BEGIN SSH SIGNATURE-----\n{}\n-----END SSH SIGNATURE-----\n", lines.join("\n")))
}

fn read_string<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
    if b.len() < 4 {
        return None;
    }
    let n = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
    let rest = b.get(4..4 + n)?;
    *b = &b[4 + n..];
    Some(rest)
}

/// Whether `armored` is a valid SSH signature (namespace `git`) of `message` by `public_key`.
pub fn ssh_verify(armored: &str, message: &[u8], public_key: &[u8]) -> bool {
    let body: String = armored.lines().filter(|l| !l.starts_with("-----")).map(str::trim).collect();
    let Ok(raw) = B64.decode(body) else { return false };
    let Some(mut b) = raw.strip_prefix(b"SSHSIG".as_slice()) else { return false };
    if b.len() < 4 || b[..4] != 1u32.to_be_bytes() {
        return false;
    }
    b = &b[4..];
    let (Some(pk), Some(ns), Some(_reserved), Some(hash), Some(sig)) = (read_string(&mut b), read_string(&mut b), read_string(&mut b), read_string(&mut b), read_string(&mut b)) else { return false };
    if pk != public_blob(public_key).as_slice() || ns != b"git" || hash != b"sha512" {
        return false;
    }
    let mut s = sig;
    let (Some(kind), Some(bytes)) = (read_string(&mut s), read_string(&mut s)) else { return false };
    kind == b"ssh-ed25519" && UnparsedPublicKey::new(&ED25519, public_key).verify(&signed_data(message), bytes).is_ok()
}

fn key_row_id(user: &str) -> String {
    format!("commit-signing:{user}")
}

/// A person's signing key: the public half and the pkcs8 private half.
fn signing_key(store: &Store, user: &str) -> anyhow::Result<Option<(Json, Vec<u8>)>> {
    let row: Option<(String, String, String, i64)> = store.with_conn(|c| {
        c.query_row("SELECT public_key, fingerprint, sealed, created_ms FROM commit_signing_keys WHERE user_id = ?1", [user], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional()
    })?;
    let Some((public_key, fp, sealed, created)) = row else { return Ok(None) };
    let pkcs8 = crate::connections::open_sealed(&crate::connections::key(store)?, &key_row_id(user), &sealed)?;
    Ok(Some((json!({ "public_key": public_key, "fingerprint": fp, "created_at": crate::time::format_ts(created) }), pkcs8)))
}

/// Only the hosted worker may sign, with the initiating person's original key.
pub(crate) fn sign_hosted(store: &Store, session: &str, user: &str, expected: &str, payload: &str) -> Option<String> {
    if !is_commit_payload(payload) || !store.with_conn(|c| c.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_sessions WHERE id=? AND creator_id=? AND app_user_id=?
         AND person_started=1 AND source='coding' AND status='active' AND dismissed_at IS NULL)",
        [session, user, crate::ai::CODER], |r| r.get::<_, bool>(0))).ok()? {
        return None;
    }
    let (public, key) = signing_key(store, user).ok()??;
    if public["fingerprint"] != expected {
        return None;
    }
    let signature = ssh_sign(&key, payload.as_bytes()).ok()?;
    let raw = raw_public(public["public_key"].as_str()?)?;
    ssh_verify(&signature, payload.as_bytes(), &raw).then_some(signature)
}

fn public_of(store: &Store, user: &str) -> rusqlite::Result<Option<Json>> {
    store.with_conn(|c| {
        c.query_row("SELECT public_key, fingerprint, created_ms FROM commit_signing_keys WHERE user_id = ?1", [user], |r| {
            Ok(json!({ "public_key": r.get::<_, String>(0)?, "fingerprint": r.get::<_, String>(1)?, "created_at": crate::time::format_ts(r.get(2)?) }))
        })
        .optional()
    })
}

/// The raw Ed25519 public key inside an OpenSSH `ssh-ed25519 <base64>` line.
fn raw_public(openssh: &str) -> Option<Vec<u8>> {
    let blob = B64.decode(openssh.split_whitespace().nth(1)?).ok()?;
    let mut b = blob.as_slice();
    let kind = read_string(&mut b)?;
    let pk = read_string(&mut b)?;
    (kind == b"ssh-ed25519" && pk.len() == 32).then(|| pk.to_vec())
}

async fn get_key(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match public_of(&st.store, &user) {
        Ok(k) => reply(StatusCode::OK, json!({ "key": k })),
        Err(e) => internal(e),
    }
}

async fn create_key(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let made = (|| -> anyhow::Result<Json> {
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| anyhow::anyhow!("no system randomness"))?;
        let kp = Ed25519KeyPair::from_pkcs8(doc.as_ref()).map_err(|_| anyhow::anyhow!("key generation failed"))?;
        let pk = kp.public_key().as_ref().to_vec();
        let sealed = crate::connections::seal(&crate::connections::key(&st.store)?, &key_row_id(&user), doc.as_ref())?;
        let (public_key, fp) = (openssh_public(&pk), fingerprint(&pk));
        let now = st.store.now_ms();
        let origin = audit::Origin::from_headers(&headers);
        st.store.with_conn(|c| -> rusqlite::Result<()> {
            c.execute(
                "INSERT OR REPLACE INTO commit_signing_keys (user_id, public_key, fingerprint, sealed, created_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![user, public_key, fp, sealed, now],
            )?;
            audit::log(c, &origin, now, "account.signing_key_created", Some(&user), None, json!({ "fingerprint": fp }))
        })?;
        Ok(json!({ "public_key": public_key, "fingerprint": fp, "created_at": crate::time::format_ts(now) }))
    })();
    match made {
        Ok(k) => reply(StatusCode::CREATED, json!({ "key": k })),
        Err(e) => internal(e),
    }
}

async fn delete_key(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let origin = audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let done = st.store.with_conn(|c| -> rusqlite::Result<usize> {
        let n = c.execute("DELETE FROM commit_signing_keys WHERE user_id = ?1", [&user])?;
        if n > 0 {
            audit::log(c, &origin, now, "account.signing_key_removed", Some(&user), None, json!({}))?;
        }
        Ok(n)
    });
    match done {
        Ok(_) => reply(StatusCode::OK, json!({ "key": null })),
        Err(e) => internal(e),
    }
}

// ---- coding sessions: the agent's side ---------------------------------------------------------

/// The agent app calling (its OAuth access token) and its session, or 401/404.
fn agent_session(store: &Store, headers: &HeaderMap, id: &str) -> Result<(String, Json), Response> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim)
        .ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send the agent's access token as `Authorization: Bearer <token>`"))?;
    let caller = crate::compat::oauth::access_caller(store, token).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "unknown or expired access token"))?;
    let row = store.with_conn(|c| crate::agent_apps::session(c, id)).map_err(internal)?.ok_or_else(|| error(StatusCode::NOT_FOUND, "no such session"))?;
    if row["app_user_id"].as_str() != Some(caller.user_id.as_str()) {
        return Err(error(StatusCode::NOT_FOUND, "no such session"));
    }
    Ok((caller.user_id, row))
}

/// The person a session commits for: whoever started it (or the issue's assignee).
fn session_person(store: &Store, row: &Json) -> Option<(String, String)> {
    let id = row["creator_id"].as_str()?.to_string();
    let name = store.with_conn(|c| c.query_row("SELECT name FROM users WHERE id = ?1", [&id], |r| r.get::<_, String>(0)).optional()).ok().flatten().unwrap_or_default();
    Some((id, name))
}

/// Whether the session's person started it themselves (delegated the issue to this agent or
/// mentioned it), rather than an agent naming them (a session opened on their comment, or an
/// issue another agent handed on).
fn person_started(store: &Store, id: &str) -> bool {
    store
        .with_conn(|c| c.query_row("SELECT person_started FROM agent_sessions WHERE id = ?1", [id], |r| r.get::<_, i64>(0)).optional())
        .ok()
        .flatten()
        .is_some_and(|v| v == 1)
}

/// Why a session takes no more work from its agent, when it has ended: complete, error, stale
/// or dismissed. A follow-up prompt opens a complete session again.
fn ended(row: &Json) -> Option<&'static str> {
    if row["dismissed_at"].is_string() {
        return Some("this session was dismissed");
    }
    match row["status"].as_str() {
        Some("complete") => Some("this session is complete; it takes changes again after a follow-up prompt"),
        Some("error") => Some("this session ended with an error"),
        Some("stale") => Some("this session has gone stale; send an activity first"),
        _ => None,
    }
}

/// Whether `payload` is a git commit object to be signed: `tree`, optional `parent`s, `author`
/// and `committer` (hex object ids), other headers git writes, a blank line, and no signature yet.
fn is_commit_payload(payload: &str) -> bool {
    let Some((head, _message)) = payload.split_once("\n\n") else { return false };
    let hex = |v: &str| matches!(v.len(), 40 | 64) && v.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    let person = |v: &str| v.contains(" <") && v.contains("> ");
    let mut lines = head.split('\n');
    if !lines.next().and_then(|l| l.strip_prefix("tree ")).is_some_and(hex) {
        return false;
    }
    let (mut author, mut committer, mut seen_other) = (false, false, false);
    for line in lines {
        if let Some(v) = line.strip_prefix("parent ") {
            if author || committer || seen_other || !hex(v) {
                return false;
            }
        } else if let Some(v) = line.strip_prefix("author ") {
            if author || committer || !person(v) {
                return false;
            }
            author = true;
        } else if let Some(v) = line.strip_prefix("committer ") {
            if !author || committer || !person(v) {
                return false;
            }
            committer = true;
        } else if line.starts_with("gpgsig") {
            return false;
        } else if committer && (line.starts_with("encoding ") || line.starts_with("mergetag ") || line.starts_with(' ')) {
            seen_other = true;
        } else {
            return false;
        }
    }
    author && committer
}

fn signing_status(store: &Store, row: &Json) -> Result<Json, Response> {
    let required = store.with_conn(settings).map_err(internal)?.require_signed_commits;
    let person = session_person(store, row);
    let started = row["id"].as_str().is_some_and(|id| person_started(store, id));
    let key = match &person {
        Some((id, _)) => public_of(store, id).map_err(internal)?,
        None => None,
    };
    let name = person.as_ref().map(|p| p.1.clone()).unwrap_or_else(|| "The person this session works for".into());
    let can_sign = key.is_some() && started;
    let can_commit = !required || can_sign;
    let reason = match (required, key.is_some(), started) {
        (true, _, false) => Some(format!("This workspace requires signed commits and {name} didn't start this session, so it can't commit for them.")),
        (true, false, _) => Some(format!("This workspace requires signed commits and {name} has no commit signing key, so this session can't commit for them.")),
        (false, true, false) => Some(format!("{name} didn't start this session, so commits stay unsigned.")),
        (false, false, _) => Some(format!("{name} has no commit signing key; commits stay unsigned.")),
        _ => None,
    };
    Ok(json!({
        "required": required, "can_sign": can_sign, "can_commit": can_commit, "reason": reason,
        "person": person.map(|p| json!({ "id": p.0, "name": p.1 })), "key": key,
    }))
}

async fn commit_signing(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let (_, row) = match agent_session(&st.store, &headers, &id) {
        Ok(x) => x,
        Err(r) => return r,
    };
    match signing_status(&st.store, &row) {
        Ok(v) => reply(StatusCode::OK, v),
        Err(r) => r,
    }
}

/// Most bytes one signing request may carry (a commit object).
const SIGN_MAX: usize = 1 << 20;

async fn sign(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let (_, row) = match agent_session(&st.store, &headers, &id) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let body = match json_body(&body, "send {payload: the commit object to sign}") {
        Ok(b) => b,
        Err(r) => return r,
    };
    let Some(payload) = body.get("payload").and_then(Json::as_str) else { return error(StatusCode::BAD_REQUEST, "send {payload: the commit object to sign}") };
    if payload.is_empty() || payload.len() > SIGN_MAX {
        return error(StatusCode::BAD_REQUEST, "payload is the commit object (at most 1 MB)");
    }
    if !is_commit_payload(payload) {
        return error(StatusCode::BAD_REQUEST, "payload must be an unsigned git commit object (tree, parents, author, committer, a blank line, the message)");
    }
    if let Some(why) = ended(&row) {
        return error(StatusCode::CONFLICT, why);
    }
    let status = match signing_status(&st.store, &row) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let Some((person, name)) = session_person(&st.store, &row) else {
        return error(StatusCode::CONFLICT, status["reason"].as_str().unwrap_or("no one to sign for"));
    };
    if !person_started(&st.store, &id) {
        let name = if name.is_empty() { "the person this session names".to_string() } else { name };
        return error(StatusCode::FORBIDDEN, &format!("{name} didn't start this session (only sessions they delegated or asked for sign with their key)"));
    }
    let key = match signing_key(&st.store, &person) {
        Ok(k) => k,
        Err(e) => return internal(e),
    };
    let Some((public, pkcs8)) = key else {
        return error(StatusCode::CONFLICT, status["reason"].as_str().unwrap_or("no commit signing key"));
    };
    match ssh_sign(&pkcs8, payload.as_bytes()) {
        Ok(sig) => reply(StatusCode::OK, json!({ "signature": sig, "format": "ssh", "public_key": public["public_key"], "fingerprint": public["fingerprint"] })),
        Err(e) => internal(e),
    }
}

/// A raw git commit object: its SHA-1, the payload a signature covers (the object without its
/// `gpgsig` header), the signature, and the message's first line.
pub struct CommitObject {
    pub sha: String,
    pub payload: String,
    pub signature: Option<String>,
    pub headline: String,
}

pub fn parse_commit(object: &str) -> Option<CommitObject> {
    let (head, message) = object.split_once("\n\n")?;
    if !head.starts_with("tree ") {
        return None;
    }
    let mut kept: Vec<&str> = vec![];
    let mut sig: Option<String> = None;
    let mut in_sig = false;
    for line in head.split('\n') {
        if let Some(rest) = line.strip_prefix("gpgsig ") {
            sig = Some(format!("{rest}\n"));
            in_sig = true;
            continue;
        }
        if in_sig && let Some(rest) = line.strip_prefix(' ') {
            if let Some(s) = sig.as_mut() {
                s.push_str(rest);
                s.push('\n');
            }
            continue;
        }
        in_sig = false;
        kept.push(line);
    }
    let mut h = sha1::Sha1::new();
    h.update(format!("commit {}\0", object.len()).as_bytes());
    h.update(object.as_bytes());
    let sha = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Some(CommitObject { sha, payload: format!("{}\n\n{message}", kept.join("\n")), signature: sig, headline: message.lines().next().unwrap_or_default().to_string() })
}

/// Most diff text one live-diff update carries.
const LIVE_DIFF_MAX: usize = 8 << 20;

async fn put_diff(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let (app_user, row) = match agent_session(&st.store, &headers, &id) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Some(why) = ended(&row) {
        return error(StatusCode::CONFLICT, why);
    }
    if body.len() > LIVE_DIFF_MAX + (64 << 10) {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "the diff is larger than 8 MB");
    }
    let body = match json_body(&body, "send {diff, uncommitted: [paths], base_sha?, head_sha?, branch?, commits?: [{object}]}") {
        Ok(b) => b,
        Err(r) => return r,
    };
    let Some(diff) = body.get("diff").and_then(Json::as_str) else { return error(StatusCode::BAD_REQUEST, "diff is the working tree's unified diff against the base (git diff <base>)") };
    let uncommitted: Vec<String> = match body.get("uncommitted") {
        None | Some(Json::Null) => vec![],
        Some(Json::Array(a)) if a.iter().all(Json::is_string) => a.iter().filter_map(Json::as_str).map(str::to_string).take(5000).collect(),
        _ => return error(StatusCode::BAD_REQUEST, "uncommitted is a list of paths"),
    };
    let opt = |k: &str| body.get(k).and_then(Json::as_str).map(|s| s.chars().take(255).collect::<String>());
    // Commits the run made: checked against their objects, and against the signing rule.
    let status = match signing_status(&st.store, &row) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let required = status["required"] == true;
    let person_key = status["key"]["public_key"].as_str().and_then(raw_public);
    let mut commits = vec![];
    let mut refusal: Option<String> = None;
    for c in body.get("commits").and_then(Json::as_array).into_iter().flatten().take(250) {
        let Some(obj) = c["object"].as_str() else { return error(StatusCode::BAD_REQUEST, "each commit is {object: the raw commit (git cat-file commit <sha>)}") };
        let Some(parsed) = parse_commit(obj) else { return error(StatusCode::BAD_REQUEST, "a commit object does not parse") };
        let verified = match (&parsed.signature, &person_key) {
            (Some(sig), Some(pk)) => ssh_verify(sig, parsed.payload.as_bytes(), pk),
            _ => false,
        };
        if required && !verified && refusal.is_none() {
            let who = status["person"]["name"].as_str().unwrap_or("the session's person");
            refusal = Some(format!(
                "Commit {} isn't signed with {who}'s commit signing key. This workspace requires signed commits, so this update was refused.",
                &parsed.sha[..7]
            ));
        }
        commits.push(json!({ "sha": parsed.sha, "short": &parsed.sha[..7], "message": parsed.headline, "signed": parsed.signature.is_some(), "verified": verified }));
    }
    let now = st.store.now_ms();
    if let Some(why) = refusal {
        let _ = st.store.with_conn(|c| {
            c.execute(
                "INSERT INTO agent_session_diffs (session_id, refusal, updated_ms) VALUES (?1, ?2, ?3) ON CONFLICT(session_id) DO UPDATE SET refusal = excluded.refusal",
                params![id, why, now],
            )
        });
        return error(StatusCode::UNPROCESSABLE_ENTITY, why);
    }
    let uncommitted_json = json!(uncommitted).to_string();
    let commits_json = json!(commits).to_string();
    let saved = st.store.with_conn(|c| -> rusqlite::Result<i64> {
        let prev: Option<(i64, String, String, String)> = c
            .query_row("SELECT revision, diff, uncommitted, commits FROM agent_session_diffs WHERE session_id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .optional()?;
        let same = prev.as_ref().is_some_and(|p| p.1 == diff && p.2 == uncommitted_json && p.3 == commits_json);
        let revision = prev.as_ref().map(|p| p.0).unwrap_or(0) + if same { 0 } else { 1 };
        c.execute(
            "INSERT INTO agent_session_diffs (session_id, revision, diff, uncommitted, base_sha, head_sha, branch, commits, refusal, updated_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9) \
             ON CONFLICT(session_id) DO UPDATE SET revision = excluded.revision, diff = excluded.diff, uncommitted = excluded.uncommitted, base_sha = excluded.base_sha, \
             head_sha = excluded.head_sha, branch = excluded.branch, commits = excluded.commits, refusal = NULL, updated_ms = CASE WHEN ?10 THEN updated_ms ELSE excluded.updated_ms END",
            params![id, revision, diff, uncommitted_json, opt("base_sha"), opt("head_sha"), opt("branch"), commits_json, now, same],
        )?;
        Ok(revision)
    });
    let _ = app_user;
    match saved {
        Ok(revision) => reply(StatusCode::OK, json!({ "revision": revision })),
        Err(e) => internal(e),
    }
}

// ---- coding sessions: the people's side --------------------------------------------------------

async fn get_diff(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let row = match st.store.with_conn(|c| crate::agent_apps::session(c, &id)) {
        Ok(Some(r)) => r,
        Ok(None) => return error(StatusCode::NOT_FOUND, "no such session"),
        Err(e) => return internal(e),
    };
    let sees = st.store.with_conn(|c| crate::access::Access::for_user(c, &user).and_then(|a| a.sees_row(c, crate::agent_apps::AGENT_SESSIONS.name, &row))).unwrap_or(false);
    if !sees {
        return error(StatusCode::NOT_FOUND, "no such session");
    }
    let found: Option<(i64, String, String, Option<String>, Option<String>, Option<String>, String, Option<String>, i64)> = match st.store.with_conn(|c| {
        c.query_row(
            "SELECT revision, diff, uncommitted, base_sha, head_sha, branch, commits, refusal, updated_ms FROM agent_session_diffs WHERE session_id = ?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
        )
        .optional()
    }) {
        Ok(f) => f,
        Err(e) => return internal(e),
    };
    let signing = match signing_status(&st.store, &row) {
        Ok(s) => json!({ "required": s["required"], "can_commit": s["can_commit"], "reason": s["reason"], "person": s["person"]["name"], "fingerprint": s["key"]["fingerprint"] }),
        Err(r) => return r,
    };
    let working = matches!(row["status"].as_str(), Some("pending" | "active" | "awaitingInput" | "stopping"));
    let Some((revision, diff, uncommitted, base, head, branch, commits, refusal, updated)) = found else {
        return reply(StatusCode::OK, json!({ "session_id": id, "revision": 0, "changed": true, "diff": "", "uncommitted": [], "commits": [], "working": working, "commit_signing": signing }));
    };
    if q.get("since").and_then(|s| s.parse::<i64>().ok()) == Some(revision) {
        return reply(StatusCode::OK, json!({ "session_id": id, "revision": revision, "changed": false, "working": working, "refusal": refusal, "commit_signing": signing }));
    }
    reply(
        StatusCode::OK,
        json!({
            "session_id": id, "revision": revision, "changed": true, "diff": diff,
            "uncommitted": serde_json::from_str::<Json>(&uncommitted).unwrap_or(json!([])),
            "base_sha": base, "head_sha": head, "branch": branch,
            "commits": serde_json::from_str::<Json>(&commits).unwrap_or(json!([])),
            "refusal": refusal, "updated_at": crate::time::format_ts(updated), "working": working, "commit_signing": signing,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n-x\n+y\n z\ndiff --git a/tests/a_test.rs b/tests/a_test.rs\nnew file mode 100644\n--- /dev/null\n+++ b/tests/a_test.rs\n@@ -0,0 +1,2 @@\n+#[test]\n+fn t() {}\ndiff --git a/old.md b/old.md\ndeleted file mode 100644\n--- a/old.md\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n";

    #[test]
    fn diffs_split_into_files_with_counts() {
        let parts = split_diff(DIFF);
        let got: Vec<(&str, usize, usize)> = parts.iter().map(|p| (p.path.as_str(), p.additions, p.deletions)).collect();
        assert_eq!(got, vec![("src/a.rs", 1, 1), ("tests/a_test.rs", 2, 0), ("old.md", 0, 1)]);
        assert!(parts[1].text.starts_with("diff --git a/tests/a_test.rs"));
        assert_eq!(category("tests/a_test.rs"), "test");
        assert_eq!(category("Cargo.lock"), "generated");
        assert_eq!(category("docs/x.md"), "documentation");
        assert_eq!(category("src/a.rs"), "implementation");
        assert!(split_diff("").is_empty());
    }

    #[test]
    fn sections_keep_known_paths_once_and_put_core_first() {
        let parts = split_diff(DIFF);
        let answer = "Here you go:\n```json\n{\"sections\": [\
            {\"title\": \"Tests\", \"kind\": \"supporting\", \"explanation\": \"Covers it.\", \"files\": [\"tests/a_test.rs\", \"nope.rs\"]},\
            {\"title\": \"Core\", \"kind\": \"core\", \"explanation\": \"Why.\", \"files\": [\"src/a.rs\", \"tests/a_test.rs\"]},\
            {\"title\": \"Empty\", \"kind\": \"core\", \"files\": [\"ghost.rs\"]}]}\n```";
        let s = shape_sections(answer, &parts);
        let titles: Vec<&str> = s.iter().map(|x| x["title"].as_str().unwrap()).collect();
        assert_eq!(titles, vec!["Core", "Tests", "Other changes"]);
        assert_eq!(s[0]["files"], json!(["src/a.rs"]));
        assert_eq!(s[1]["files"], json!(["tests/a_test.rs"]));
        assert_eq!(s[2]["files"], json!(["old.md"]));
        assert_eq!(s[0]["id"], "s1");
        // Nothing usable: one section with every file.
        let s = shape_sections("no json", &parts);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0]["files"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn ssh_signatures_verify_and_commits_parse() {
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(doc.as_ref()).unwrap();
        let pk = kp.public_key().as_ref().to_vec();
        let sig = ssh_sign(doc.as_ref(), b"hello").unwrap();
        assert!(sig.starts_with("-----BEGIN SSH SIGNATURE-----\n") && sig.ends_with("-----END SSH SIGNATURE-----\n"));
        assert!(ssh_verify(&sig, b"hello", &pk));
        assert!(!ssh_verify(&sig, b"hellO", &pk));
        assert_eq!(raw_public(&openssh_public(&pk)), Some(pk.clone()));
        assert!(fingerprint(&pk).starts_with("SHA256:"));
        let payload = "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor A <a@x> 1 +0000\ncommitter A <a@x> 1 +0000\n\nAdd x\n";
        let sig = ssh_sign(doc.as_ref(), payload.as_bytes()).unwrap();
        let header: String = sig.trim_end().lines().enumerate().map(|(i, l)| if i == 0 { format!("gpgsig {l}\n") } else { format!(" {l}\n") }).collect();
        let object = payload.replacen("\n\n", &format!("\n{header}\n"), 1);
        let c = parse_commit(&object).unwrap();
        assert_eq!(c.payload, payload);
        assert_eq!(c.headline, "Add x");
        assert!(ssh_verify(c.signature.as_deref().unwrap(), c.payload.as_bytes(), &pk));
        assert_eq!(parse_commit(payload).unwrap().signature, None);
        assert!(is_commit_payload(payload));
        assert!(!is_commit_payload(&object), "already signed");
        assert!(!is_commit_payload("hello\n\nworld"));
    }
}
