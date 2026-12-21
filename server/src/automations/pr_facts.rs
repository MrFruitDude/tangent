//! What a pull request looks like right after each recorded event, for pull request trigger
//! filters (AUTO-15) and for the activity GitHub reports without the whole pull request (checks,
//! comments: AUTO-14).
//!
//! `automation_pr_facts` keeps, per pull request, its labels, author, base branch, draft flag and
//! head commit from the last `pull_request` / `pull_request_review` delivery, and the state of its
//! checks on that head (computed like the pull request page's checks, `github::checks_overall`).
//! `codehost::record_event` merges these facts into every event it records, so a filter checks the
//! pull request as it was after that change, not as it is when the engine gets to it.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS automation_pr_facts (
            provider TEXT NOT NULL, repo TEXT NOT NULL, number INTEGER NOT NULL, facts TEXT NOT NULL DEFAULT '{}',
            PRIMARY KEY (provider, repo, number))",
    )
}

/// The facts kept for one pull request (an empty map when none).
pub fn get(c: &Connection, provider: &str, repo: &str, number: i64) -> Map<String, Json> {
    let _ = migrate(c);
    c.query_row("SELECT facts FROM automation_pr_facts WHERE provider = ?1 AND lower(repo) = lower(?2) AND number = ?3", params![provider, repo, number], |r| r.get::<_, String>(0))
        .optional()
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Json>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// Save one pull request's facts.
pub fn put(c: &Connection, provider: &str, repo: &str, number: i64, facts: &Map<String, Json>) -> rusqlite::Result<()> {
    migrate(c)?;
    c.execute(
        "INSERT INTO automation_pr_facts (provider, repo, number, facts) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(provider, repo, number) DO UPDATE SET facts = excluded.facts",
        params![provider, repo, number, Json::Object(facts.clone()).to_string()],
    )?;
    Ok(())
}

/// The pull request whose head is `sha`, if one is known.
pub fn number_for_sha(c: &Connection, provider: &str, repo: &str, sha: &str) -> Option<i64> {
    let _ = migrate(c);
    c.query_row(
        "SELECT number FROM automation_pr_facts WHERE provider = ?1 AND lower(repo) = lower(?2) AND json_extract(facts, '$.head_sha') = ?3 ORDER BY number DESC LIMIT 1",
        params![provider, repo, sha],
        |r| r.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

/// Remember what a `pull_request` payload says about the pull request. A new head commit starts
/// its checks over.
pub fn remember_github(c: &Connection, repo: &str, pr: &Json) -> rusqlite::Result<()> {
    let Some(number) = pr["number"].as_i64() else { return Ok(()) };
    let mut f = get(c, "github", repo, number);
    let head = pr["head"]["sha"].as_str().map(str::to_string);
    if head.is_some() && f.get("head_sha").and_then(Json::as_str) != head.as_deref() {
        f.remove("check_suites");
        f.remove("checks");
    }
    let labels: Vec<String> = pr["labels"].as_array().into_iter().flatten().filter_map(|l| l["name"].as_str().map(str::to_string)).collect();
    f.insert("labels".into(), json!(labels));
    for (k, v) in [("author", &pr["user"]["login"]), ("base", &pr["base"]["ref"]), ("head_sha", &pr["head"]["sha"]), ("title", &pr["title"]), ("url", &pr["html_url"])] {
        if !v.is_null() {
            f.insert(k.into(), v.clone());
        }
    }
    if let Some(d) = pr["draft"].as_bool() {
        f.insert("draft".into(), json!(d));
    }
    put(c, "github", repo, number, &f)
}

/// `data` with the pull request's facts filled in where the event didn't say (`codehost::record_event`).
pub fn enrich(c: &Connection, provider: &str, repo: &str, number: Option<i64>, data: Json) -> Json {
    let Some(n) = number else { return data };
    let facts = get(c, provider, repo, n);
    if facts.is_empty() {
        return data;
    }
    let mut out = match data {
        Json::Object(o) => o,
        other => return other,
    };
    for k in ["labels", "author", "base", "draft", "title", "url"] {
        if let Some(v) = facts.get(k)
            && out.get(k).is_none_or(Json::is_null)
        {
            out.insert(k.into(), v.clone());
        }
    }
    Json::Object(out)
}

fn now(store: &crate::Store) -> String {
    crate::time::format_ts(store.now_ms())
}

/// Checks of a pull request's head that just passed or failed as a whole (`checks.passed`,
/// `checks.failed`). `patch` is the checks handler's own update of a pull request's checks
/// (`github::checks`), applied here to the facts so pull requests no issue links are followed too.
pub fn track_checks(store: &crate::Store, repo: &str, numbers: &[i64], sha: Option<&str>, patch: &dyn Fn(&mut Map<String, Json>) -> bool) -> anyhow::Result<Vec<String>> {
    let mut out = vec![];
    store.with_conn(|c| -> rusqlite::Result<()> {
        let mut list: Vec<i64> = numbers.to_vec();
        if list.is_empty()
            && let Some(n) = sha.and_then(|s| number_for_sha(c, "github", repo, s))
        {
            list.push(n);
        }
        list.dedup();
        for n in list {
            let mut f = get(c, "github", repo, n);
            let before = f.get("checks").cloned();
            if !patch(&mut f) {
                continue;
            }
            f.remove("checks_sha");
            put(c, "github", repo, n, &f)?;
            let after = f.get("checks").and_then(Json::as_str).map(str::to_string);
            let event = match after.as_deref() {
                Some("success") => "checks.passed",
                Some("failure") => "checks.failed",
                _ => continue,
            };
            if before.as_ref().and_then(Json::as_str) == after.as_deref() {
                continue;
            }
            let data = json!({ "checks": after, "head_sha": f.get("head_sha") });
            if crate::codehost::record_event(c, &now(store), "github", repo, event, Some(n), &[], data)? {
                out.push(format!("{event} #{n}"));
            }
        }
        Ok(())
    })?;
    Ok(out)
}

fn clip(s: &str) -> String {
    crate::agent::tools::clip(s, 2000)
}

/// A new comment on a pull request's conversation (`issue_comment` `created`).
pub fn on_issue_comment(store: &crate::Store, payload: &Json) -> anyhow::Result<bool> {
    if payload["action"] != "created" || payload["issue"]["pull_request"].is_null() {
        return Ok(false);
    }
    let repo = payload["repository"]["full_name"].as_str().unwrap_or_default();
    let c = &payload["comment"];
    let data = json!({ "comment": clip(c["body"].as_str().unwrap_or_default()), "commenter": c["user"]["login"], "comment_url": c["html_url"], "url": payload["issue"]["html_url"], "title": payload["issue"]["title"] });
    Ok(store.with_conn(|conn| crate::codehost::record_event(conn, &now(store), "github", repo, "comment.created", payload["issue"]["number"].as_i64(), &[], data))?)
}

/// `pull_request_review_comment` `created` (a comment on a line of the diff) and
/// `pull_request_review_thread` `resolved` (a review thread marked resolved).
pub fn on_review_activity(store: &crate::Store, event: &str, payload: &Json) -> anyhow::Result<Json> {
    let repo = payload["repository"]["full_name"].as_str().unwrap_or_default().to_string();
    let pr = &payload["pull_request"];
    let number = pr["number"].as_i64();
    let (name, data) = match (event, payload["action"].as_str()) {
        ("pull_request_review_comment", Some("created")) => {
            let c = &payload["comment"];
            ("comment.created", json!({ "comment": clip(c["body"].as_str().unwrap_or_default()), "commenter": c["user"]["login"], "comment_url": c["html_url"], "path": c["path"] }))
        }
        ("pull_request_review_thread", Some("resolved")) => {
            let first = &payload["thread"]["comments"][0];
            ("comment.resolved", json!({ "comment": clip(first["body"].as_str().unwrap_or_default()), "commenter": first["user"]["login"], "resolved_by": payload["sender"]["login"], "path": first["path"] }))
        }
        _ => return Ok(json!({ "ok": true, "ignored": format!("{event} {}", payload["action"].as_str().unwrap_or_default()) })),
    };
    if !pr.is_null() {
        store.with_conn(|c| remember_github(c, &repo, pr))?;
    }
    let mut data = data;
    data["url"] = pr["html_url"].clone();
    data["title"] = pr["title"].clone();
    let recorded = store.with_conn(|c| crate::codehost::record_event(c, &now(store), "github", &repo, name, number, &[], data))?;
    Ok(json!({ "ok": true, "event": name, "recorded": recorded }))
}
