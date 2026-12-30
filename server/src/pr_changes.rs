//! The pull request view's diff tab (wave 24 `diff-viewer`, REV-09 … REV-37): what the apps
//! need to show a pull request's changed files, read from GitHub on each request and never
//! stored. The parsing (files, hunks, line totals, `.gitattributes` categories, token diffs,
//! symbols) lives in TangentKit so the Mac and iOS apps share it; the server is a gated proxy.
//!
//! - **Who.** The same rules as the PR view (`pr_detail.rs`): members (never guests), only
//!   repositories the workspace opened to code access (GIT-02), read with the person's own
//!   GitHub token when they connected one, else as the app installation.
//! - `GET /api/github/pr/{owner}/{repo}/{number}/changes[?from=&to=&host=]`: the pull
//!   request's unified diff (`application/vnd.github.diff`), its commits, and the repository's
//!   `.gitattributes` at the head (or at `to`). With `from` and `to` (two of the pull request's
//!   own commits) the diff covers just that run of commits, read through GitHub's compare API
//!   from the first one's parent to the last (REV-20). Any other commit is refused, so the
//!   endpoint can't be used to compare arbitrary refs.
//! - `GET /api/github/pr/{owner}/{repo}/{number}/blob?path=&ref=[&host=]`: one file's bytes at
//!   a commit, for rich previews (images, fonts, PDFs, audio, Markdown; REV-35). Served as a
//!   download (`content-disposition: attachment`, `nosniff`) with a content type from a short
//!   list of extensions, at most [`BLOB_MAX`] bytes. Only this pull request's commits (and the
//!   parents they start from) and the files it changes are served.
//!
//! Bodies are read chunk by chunk up to their limit ([`DIFF_MAX`], [`BLOB_MAX`]); nothing past
//! it is read.

use crate::auth::{error, reply};
use crate::compat::CompatState;
use crate::github_app::API_VERSION;
use crate::pr_detail::{GhError, Target, rest, rest_all, target};
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::time::Duration;

/// The most diff text one answer carries (GitHub itself refuses diffs past about 20,000 lines).
pub const DIFF_MAX: usize = 8 << 20;
/// The largest file served for a preview.
pub const BLOB_MAX: usize = 10 << 20;
const COMMITS_MAX: usize = 250;

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/github/pr/{owner}/{repo}/{number}/changes", get(changes))
        .route("/api/github/pr/{owner}/{repo}/{number}/blob", get(blob))
}

type PrPath = Path<(String, String, String)>;

/// One GET whose answer is bytes, not JSON (a diff, a raw file): the body, cut at `max`, and
/// whether it was cut. Reads get one quick retry, as every PR view read does.
pub(crate) async fn raw(st: &CompatState, t: &Target, path: &str, accept: &str, max: usize) -> Result<(Vec<u8>, bool), GhError> {
    let url = format!("{}{path}", t.host.api_url);
    let addr = crate::outbound::guard(&st.store, &url).await.map_err(|e| GhError { status: None, message: e.0 })?;
    let client = crate::outbound::pooled_client(&addr.0, addr.1, Duration::from_secs(30));
    let token = t.actor.token().to_string();
    let res = crate::outbound::send(&st.store, t.connection(), &[Duration::from_millis(300)], || {
        client.get(&url).bearer_auth(&token).header("accept", accept).header("x-github-api-version", API_VERSION).header("user-agent", "tangent")
    })
    .await
    .map_err(|e| GhError { status: e.status, message: e.message })?;
    read_capped(res, max).await
}

/// Read a body chunk by chunk and stop at `max` bytes: what lies past it is never read (or held
/// in memory), and the connection is dropped. `true` when there was more.
async fn read_capped(mut res: reqwest::Response, max: usize) -> Result<(Vec<u8>, bool), GhError> {
    let mut out = Vec::with_capacity(res.content_length().map_or(0, |n| n.min(max as u64) as usize));
    while let Some(chunk) = res.chunk().await.map_err(|e| GhError { status: None, message: e.to_string() })? {
        let room = max - out.len();
        if chunk.len() > room {
            out.extend_from_slice(&chunk[..room]);
            return Ok((out, true));
        }
        out.extend_from_slice(&chunk);
    }
    Ok((out, false))
}

/// GitHub refuses a pull request's diff in one piece past 300 files or 20,000 lines, but lists up to
/// 3,000 files with their own patches: the same diff, put together from those. `files`: how many
/// the pull request changes. `true`: some files are missing from it.
pub(crate) async fn diff_by_file(st: &CompatState, t: &Target, files: u64, max: usize) -> Result<(String, bool), GhError> {
    let pages = files.div_ceil(100).clamp(1, 30);
    let paths: Vec<String> = (1..=pages).map(|p| format!("{}/pulls/{}/files?per_page=100&page={p}", t.base(), t.number)).collect();
    let answers = futures_util::future::join_all(paths.iter().map(|p| rest(st, t, reqwest::Method::GET, p, None))).await;
    let mut out = String::new();
    for page in answers {
        for f in page?.as_array().into_iter().flatten() {
            let one = file_diff(f);
            if out.len() + one.len() > max {
                return Ok((out, true));
            }
            out.push_str(&one);
        }
    }
    Ok((out, files > pages * 100))
}

/// One entry of GitHub's list of changed files, as `git diff` writes it.
fn file_diff(f: &Json) -> String {
    let name = f["filename"].as_str().unwrap_or_default();
    let (status, old) = (f["status"].as_str().unwrap_or("modified"), f["previous_filename"].as_str().unwrap_or(name));
    let mut out = format!("diff --git a/{old} b/{name}\n");
    match status {
        "added" => out.push_str("new file mode 100644\n"),
        "removed" => out.push_str("deleted file mode 100644\n"),
        "renamed" => out.push_str(&format!("rename from {old}\nrename to {name}\n")),
        "copied" => out.push_str(&format!("copy from {old}\ncopy to {name}\n")),
        _ => {}
    }
    let (from, to) = (if status == "added" { "/dev/null".into() } else { format!("a/{old}") }, if status == "removed" { "/dev/null".into() } else { format!("b/{name}") });
    if let Some(patch) = f["patch"].as_str() {
        out.push_str(&format!("--- {from}\n+++ {to}\n{patch}\n"));
    } else if f["changes"].as_i64() == Some(0) && status == "modified" {
        out.push_str(&format!("Binary files {from} and {to} differ\n"));
    }
    out
}

fn sha_ok(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A repository path for the contents API: no empty, `.` or `..` segments, no control
/// characters, each segment percent-encoded.
fn content_path(p: &str) -> Option<String> {
    if p.is_empty() || p.len() > 1024 || p.starts_with('/') || p.chars().any(char::is_control) {
        return None;
    }
    let segs: Vec<&str> = p.split('/').collect();
    if segs.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return None;
    }
    Some(segs.iter().map(|s| urlencoding_segment(s)).collect::<Vec<_>>().join("/"))
}

fn urlencoding_segment(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn commit_json(c: &Json) -> Json {
    let message = c["commit"]["message"].as_str().unwrap_or_default();
    let (headline, body) = message.split_once('\n').map(|(h, b)| (h, b.trim())).unwrap_or((message, ""));
    let sha = c["sha"].as_str().unwrap_or_default();
    json!({
        "sha": sha, "short": sha.chars().take(7).collect::<String>(), "message": headline, "body": body,
        "author": { "login": c["author"]["login"], "name": c["commit"]["author"]["name"] },
        "date": c["commit"]["author"]["date"],
        "parents": c["parents"].as_array().into_iter().flatten().filter_map(|p| p["sha"].as_str()).collect::<Vec<_>>(),
    })
}

/// `GET …/changes`: the diff, commits and `.gitattributes`.
async fn changes(State(st): State<CompatState>, headers: HeaderMap, Path((owner, name, number)): PrPath, Query(q): Query<HashMap<String, String>>) -> Response {
    let t = match target(&st, &headers, &owner, &name, &number, q.get("host")).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    let (from, to) = (q.get("from").filter(|s| !s.is_empty()), q.get("to").filter(|s| !s.is_empty()));
    if from.is_some() != to.is_some() {
        return error(StatusCode::BAD_REQUEST, "send both from and to (the first and last commit to show), or neither");
    }
    if [from, to].iter().flatten().any(|s| !sha_ok(s)) {
        return error(StatusCode::BAD_REQUEST, "from and to are commit SHAs");
    }
    let b = t.base();
    let n = t.number;
    let (pr_path, commits_path) = (format!("{b}/pulls/{n}"), format!("{b}/pulls/{n}/commits?per_page=100"));
    let (pr, commits) = tokio::join!(rest(&st, &t, reqwest::Method::GET, &pr_path, None), rest_all(&st, &t, &commits_path));
    let pr = match pr {
        Ok(p) => p,
        Err(e) => return t.refused(&st, &e),
    };
    let mut commits = match commits {
        Ok(c) => c.iter().map(commit_json).collect::<Vec<_>>(),
        Err(e) => return t.refused(&st, &e),
    };
    commits.truncate(COMMITS_MAX);
    let head_sha = pr["head"]["sha"].as_str().unwrap_or_default().to_string();
    let base_sha = pr["base"]["sha"].as_str().unwrap_or_default().to_string();
    // A run of the pull request's own commits: its first commit's parent to its last.
    let range = match (from, to) {
        (Some(f), Some(l)) => {
            let at = |s: &str| commits.iter().position(|c| c["sha"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(s) || (s.len() < 40 && x.starts_with(&s.to_ascii_lowercase()))));
            let (Some(i), Some(j)) = (at(f), at(l)) else {
                return error(StatusCode::BAD_REQUEST, "from and to must be commits of this pull request");
            };
            let (i, j) = (i.min(j), i.max(j));
            let first = &commits[i];
            let Some(parent) = first["parents"][0].as_str().map(str::to_string) else {
                return error(StatusCode::BAD_REQUEST, "the first commit has no parent to compare with");
            };
            Some((parent, first["sha"].as_str().unwrap_or_default().to_string(), commits[j]["sha"].as_str().unwrap_or_default().to_string()))
        }
        _ => None,
    };
    let diff_path = match &range {
        Some((parent, _, last)) => format!("{b}/compare/{parent}...{last}"),
        None => format!("{b}/pulls/{n}"),
    };
    let attrs_ref = range.as_ref().map(|r| r.2.clone()).unwrap_or_else(|| head_sha.clone());
    let attrs_path = format!("{b}/contents/.gitattributes?ref={attrs_ref}");
    let (diff, attrs) = tokio::join!(raw(&st, &t, &diff_path, "application/vnd.github.diff", DIFF_MAX), raw(&st, &t, &attrs_path, "application/vnd.github.raw+json", 256 << 10));
    let (diff, truncated) = match diff {
        Ok(d) => d,
        // GitHub answers 406 (or 422) when a diff is too large to render.
        Err(e) if range.is_none() && matches!(e.status, Some(406 | 422)) => match diff_by_file(&st, &t, pr["changed_files"].as_u64().unwrap_or(0), DIFF_MAX).await {
            Ok((d, cut)) => (d.into_bytes(), cut),
            Err(e) => return t.refused(&st, &e),
        },
        Err(e) if matches!(e.status, Some(406 | 422)) => return error(StatusCode::UNPROCESSABLE_ENTITY, "GitHub: this diff is too large to show; open it on GitHub"),
        Err(e) => return t.refused(&st, &e),
    };
    // No `.gitattributes` (404) is the usual case: categories then come from file names alone.
    let gitattributes = attrs.ok().map(|(a, _)| String::from_utf8_lossy(&a).into_owned());
    reply(
        StatusCode::OK,
        json!({
            "repo": t.repo, "number": n, "base_sha": base_sha, "head_sha": head_sha,
            "additions": pr["additions"], "deletions": pr["deletions"], "changed_files": pr["changed_files"],
            "commits": commits,
            "range": range.map(|(parent, first, last)| json!({ "from": first, "to": last, "base": parent })),
            "diff": String::from_utf8_lossy(&diff), "truncated": truncated,
            "gitattributes": gitattributes,
        }),
    )
}

/// The content type a preview is served with, by extension; anything else is plain bytes.
pub fn blob_type(path: &str) -> &'static str {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "ico" => "image/x-icon",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "pdf" => "application/pdf",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "aif" | "aiff" => "audio/aiff",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "md" | "markdown" | "mdx" => "text/markdown; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// `GET …/blob?path=&ref=`: one file at one commit, for a preview.
async fn blob(State(st): State<CompatState>, headers: HeaderMap, Path((owner, name, number)): PrPath, Query(q): Query<HashMap<String, String>>) -> Response {
    let t = match target(&st, &headers, &owner, &name, &number, q.get("host")).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    let path = q.get("path").cloned().unwrap_or_default();
    let Some(encoded) = content_path(&path) else { return error(StatusCode::BAD_REQUEST, "path is a file in the repository") };
    let Some(asked) = q.get("ref").filter(|r| sha_ok(r)) else { return error(StatusCode::BAD_REQUEST, "ref is the commit SHA to read the file at") };
    // Like the changes endpoint: only this pull request's own commits (its head, its base, each
    // commit and the parent it starts from) and the files it changes, so the endpoint can't read
    // any file at any commit of a code-access repository.
    let b = t.base();
    let n = t.number;
    let (pr_path, commits_path, files_path) = (format!("{b}/pulls/{n}"), format!("{b}/pulls/{n}/commits?per_page=100"), format!("{b}/pulls/{n}/files?per_page=100"));
    let (pr, commits, files) = tokio::join!(rest(&st, &t, reqwest::Method::GET, &pr_path, None), rest_all(&st, &t, &commits_path), rest_all(&st, &t, &files_path));
    let (pr, commits, files) = match (pr, commits, files) {
        (Ok(p), Ok(c), Ok(f)) => (p, c, f),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => return t.refused(&st, &e),
    };
    let mut shas: Vec<String> = [&pr["head"]["sha"], &pr["base"]["sha"]].iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
    for c in &commits {
        shas.extend(c["sha"].as_str().map(str::to_string));
        shas.extend(c["parents"].as_array().into_iter().flatten().filter_map(|p| p["sha"].as_str().map(str::to_string)));
    }
    let lower = asked.to_ascii_lowercase();
    let Some(git_ref) = shas.into_iter().find(|s| s.eq_ignore_ascii_case(&lower) || (lower.len() < 40 && s.to_ascii_lowercase().starts_with(&lower))) else {
        return error(StatusCode::BAD_REQUEST, "ref must be a commit of this pull request");
    };
    let changed = files.iter().any(|f| f["filename"].as_str() == Some(path.as_str()) || f["previous_filename"].as_str() == Some(path.as_str()));
    if !changed {
        return error(StatusCode::BAD_REQUEST, "path must be a file this pull request changes");
    }
    match raw(&st, &t, &format!("{b}/contents/{encoded}?ref={git_ref}"), "application/vnd.github.raw+json", BLOB_MAX).await {
        Ok((_, true)) => error(StatusCode::PAYLOAD_TOO_LARGE, format!("{path} is larger than {} MB; open it on GitHub", BLOB_MAX >> 20)),
        Ok((bytes, false)) => {
            let mut res = (StatusCode::OK, bytes).into_response();
            let h = res.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static(blob_type(&path)));
            h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
            h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=300"));
            res
        }
        Err(e) => t.refused(&st, &e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_types_are_bounded() {
        assert_eq!(content_path("assets/logo mark.png").as_deref(), Some("assets/logo%20mark.png"));
        assert_eq!(content_path("a/../b"), None);
        assert_eq!(content_path("/etc/passwd"), None);
        assert_eq!(content_path("a//b"), None);
        assert_eq!(content_path("a/\u{7}b"), None);
        assert_eq!(blob_type("x/Y.PNG"), "image/png");
        assert_eq!(blob_type("font.ttf"), "font/ttf");
        assert_eq!(blob_type("page.svg"), "application/octet-stream");
        assert!(sha_ok("0123abc") && !sha_ok("main") && !sha_ok("012"));
    }
}
