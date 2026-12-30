//! Reviews: the pull requests a person wrote, was asked to review or joined, inside the app
//! (REV-01 … REV-07, REV-21, REV-23, REV-24, REV-39, REV-40).
//!
//! - **Personal reviews** (`review_settings`, private to its owner): on once a person connects
//!   GitHub. With their own sign-in, rows come from every repository they can see, without
//!   webhooks (`reviews/personal.rs`); without one, from repositories the workspace opened to code
//!   access (github_app.rs). The same row holds the
//!   tab order, whether GitHub team requests show (and count toward the sidebar badge), the
//!   auto-ready switch for one's own drafts and the review notification settings.
//! - **What GitHub says** about each pull request is kept once, server-side, in
//!   `github_pull_requests` (not synced): title, body, state, draft, author, requested people
//!   and teams, reviews, commenters, labels, size, checks and merge-queue state. Webhooks keep
//!   it current (`on_event`, called from github.rs) and a backfill through the GitHub App
//!   client fills it for repositories with code access (`run_pending`).
//! - **`pull_requests`** is what syncs: one row per person and pull request they relate to
//!   (authored, requested, requested through one of their GitHub teams, or joined by reviewing
//!   or commenting), private to that person (`store::audience_of`). People who did not switch
//!   personal reviews on, or have no linked GitHub account, get none. A private repository's
//!   pull requests reach only people whose GitHub account can read it (the collaborator
//!   permission endpoint, cached in `github_repo_access`). The snooze fields are the only ones
//!   a client writes: hidden until a time, until someone else comments or until review is
//!   requested from the person again; the server wakes them.
//! - **Notifications** (`pr_*` kinds) go to the inbox, and through notify_delivery.rs to push,
//!   by the person's settings: comments (all, no bots, none), personal requests, team
//!   requests, checks and the merge queue.
//! - **Auto-ready**: with the switch on, a person's own draft is marked ready for review (GitHub
//!   GraphQL `markPullRequestReadyForReview`) once review is requested or an approval lands.
//! - **Reviewer suggestions**: people with a linked account, those inside their working hours
//!   (the reachable hours of their notification schedule, in their own time zone) first.
//! - **`/<owner>/<repo>/pull/<n>`** on the server opens the pull request in the app: swap
//!   GitHub's host in a PR address for the server's.

use crate::auth::{error, internal, json_body, reply};
use crate::compat::CompatState;
use crate::schema::{Entity, Kind, ro, w};
use crate::store::{Ctx, Mutation, MutationError, Store, fail, read_row, record};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;

use Kind::*;

pub(crate) mod personal;

/// One person's view of one pull request. Private to `user_id`.
pub static PULL_REQUESTS: Entity = Entity {
    name: "pull_requests",
    fields: &[
        ro("user_id", Text),
        ro("pr_key", Text),
        ro("host", Text),
        ro("repo", Text),
        ro("number", Int),
        ro("title", Text),
        // The first lines of the description.
        ro("preview", Text),
        ro("url", Text),
        // open, closed or merged; `draft` is separate.
        ro("state", Text),
        ro("draft", Bool),
        ro("private", Bool),
        ro("author_login", Text),
        ro("author_id", Text),
        ro("author_avatar", Text),
        ro("author_bot", Bool),
        // [{login, user_id, state}]: requested (state "requested") and who reviewed (approved,
        // changes_requested, commented, dismissed).
        ro("reviewers", Json),
        // [{slug, name, mine}]: GitHub teams asked to review; `mine` when I am in it.
        ro("team_requests", Json),
        // {state: success|failure|pending, failing: [names], total}
        ro("checks", Json),
        // [{name, color}]
        ro("labels", Json),
        ro("additions", Int),
        ro("deletions", Int),
        ro("changed_files", Int),
        // Linked Tangent issues I can see (codehost.rs attachments).
        ro("issue_ids", Json),
        // How it relates to me.
        ro("authored", Bool),
        ro("requested", Bool),
        ro("team_requested", Bool),
        ro("participant", Bool),
        ro("my_review", Text),
        ro("queued", Bool),
        // clean, conflicts, behind, blocked or unstable; null while GitHub works it out.
        ro("merge_state", Text),
        // approved, changes_requested or review_required, as the repository's rules count it.
        ro("review_decision", Text),
        ro("branch", Text),
        ro("base", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
        ro("merged_at", Text),
        ro("closed_at", Text),
        ro("last_comment_at", Text),
        // Snooze (REV-07): `time` until `snoozed_until`, `comment` until someone else comments,
        // `rerequest` until review is requested from me again.
        w("snoozed_until", Text),
        w("snooze_mode", Text),
        w("snoozed_at", Text),
    ],
};

/// One person's review settings. Private to `user_id`.
pub static REVIEW_SETTINGS: Entity = Entity {
    name: "review_settings",
    fields: &[
        w("user_id", Text),
        // REV-02: personal reviews on or off.
        w("enabled", Bool),
        // REV-03: the tabs' order, ["awaiting", "authored"] by default.
        w("tab_order", Json),
        // REV-06: GitHub team requests in the list and the badge.
        w("team_requests", Bool),
        // REV-24: mark my drafts ready once review is requested or approved.
        w("auto_ready", Bool),
        // REV-23: all, no_bots or none.
        w("notify_comments", Text),
        w("notify_requests", Bool),
        w("notify_team_requests", Bool),
        w("notify_checks", Bool),
        w("notify_queue", Bool),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

pub const SNOOZE_MODES: &[&str] = &["time", "comment", "rerequest"];
pub const COMMENT_SETTINGS: &[&str] = &["all", "no_bots", "none"];
pub const TABS: &[&str] = &["awaiting", "authored"];
/// Notification kinds (inbox.rs lists them too).
pub const KINDS: &[&str] = &["pr_review_requested", "pr_team_review_requested", "pr_comment", "pr_review", "pr_checks", "pr_queue"];
/// Tries a background job gets.
const JOB_ATTEMPTS: i64 = 5;
/// How long GitHub's answer about whether someone can read a private repository counts: an
/// allowed entry for an hour, a denied one for ten minutes. Past that the entry no longer
/// counts (the person's rows for that repository go) until it is checked again.
pub const ACCESS_ALLOWED_MS: i64 = 60 * 60_000;
pub const ACCESS_DENIED_MS: i64 = 10 * 60_000;
/// Allowed entries are checked again this long before they expire, so people who still have
/// access keep their rows without a gap.
const ACCESS_REFRESH_MS: i64 = 50 * 60_000;
/// Asking again sooner than this answers from what was just read.
const REFRESH_MIN_MS: i64 = 10_000;
/// Webhook events that can change who reads a repository: they drop the cached answers they
/// touch at once.
pub const ACCESS_EVENTS: &[&str] = &["member", "membership", "organization", "team", "repository"];

const TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS review_settings (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL UNIQUE REFERENCES users(id) ON DELETE CASCADE,
  enabled INTEGER NOT NULL DEFAULT 0,
  tab_order TEXT,
  team_requests INTEGER NOT NULL DEFAULT 1,
  auto_ready INTEGER NOT NULL DEFAULT 0,
  notify_comments TEXT NOT NULL DEFAULT 'all',
  notify_requests INTEGER NOT NULL DEFAULT 1,
  notify_team_requests INTEGER NOT NULL DEFAULT 1,
  notify_checks INTEGER NOT NULL DEFAULT 1,
  notify_queue INTEGER NOT NULL DEFAULT 1,
  created_at TEXT,
  updated_at TEXT
);
CREATE TABLE IF NOT EXISTS pull_requests (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  pr_key TEXT NOT NULL,
  host TEXT, repo TEXT, number INTEGER, title TEXT, preview TEXT, url TEXT, state TEXT,
  draft INTEGER NOT NULL DEFAULT 0, private INTEGER NOT NULL DEFAULT 0,
  author_login TEXT, author_id TEXT, author_avatar TEXT, author_bot INTEGER NOT NULL DEFAULT 0,
  reviewers TEXT, team_requests TEXT, checks TEXT, labels TEXT,
  additions INTEGER, deletions INTEGER, changed_files INTEGER, issue_ids TEXT,
  authored INTEGER NOT NULL DEFAULT 0, requested INTEGER NOT NULL DEFAULT 0,
  team_requested INTEGER NOT NULL DEFAULT 0, participant INTEGER NOT NULL DEFAULT 0,
  my_review TEXT, queued INTEGER NOT NULL DEFAULT 0, branch TEXT, base TEXT,
  created_at TEXT, updated_at TEXT, merged_at TEXT, closed_at TEXT, last_comment_at TEXT,
  snoozed_until TEXT, snooze_mode TEXT, snoozed_at TEXT,
  UNIQUE(user_id, pr_key)
);
CREATE INDEX IF NOT EXISTS pull_requests_key ON pull_requests(pr_key);
CREATE TABLE IF NOT EXISTS github_pull_requests (
  key TEXT PRIMARY KEY,
  host TEXT NOT NULL,
  repo TEXT NOT NULL,
  number INTEGER NOT NULL,
  private INTEGER NOT NULL DEFAULT 0,
  installation_id INTEGER,
  data TEXT NOT NULL,
  updated_at TEXT
);
CREATE TABLE IF NOT EXISTS github_repo_access (
  host TEXT NOT NULL, repo TEXT NOT NULL, login TEXT NOT NULL, allowed INTEGER NOT NULL, checked_at TEXT,
  PRIMARY KEY (host, repo, login)
);
CREATE TABLE IF NOT EXISTS github_team_members (
  host TEXT NOT NULL, org TEXT NOT NULL, slug TEXT NOT NULL, login TEXT NOT NULL,
  PRIMARY KEY (host, org, slug, login)
);
CREATE TABLE IF NOT EXISTS review_jobs (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL,
  key TEXT NOT NULL UNIQUE,
  data TEXT NOT NULL,
  attempts INTEGER NOT NULL DEFAULT 0,
  not_before INTEGER NOT NULL DEFAULT 0,
  done INTEGER NOT NULL DEFAULT 0,
  last_error TEXT
);
"#;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(TABLES)?;
    personal::migrate(conn)
}

/// GitHub's merge state (REST or GraphQL) in the list's words.
fn merge_word(raw: &str) -> Option<&'static str> {
    match raw.to_ascii_lowercase().as_str() {
        "clean" | "has_hooks" => Some("clean"),
        "dirty" => Some("conflicts"),
        "behind" => Some("behind"),
        "blocked" => Some("blocked"),
        "unstable" => Some("unstable"),
        _ => None,
    }
}

fn s<'a>(v: &'a Json, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}

/// `github.com/owner/repo#12`: one pull request, whatever host it lives on.
pub fn pr_key(host: &str, repo: &str, number: i64) -> String {
    format!("{}/{}#{number}", host.to_ascii_lowercase(), repo.to_ascii_lowercase())
}

fn row_id(user: &str, key: &str) -> String {
    let d = Sha256::digest(format!("{user}|{key}").as_bytes());
    format!("pr_{}", d.iter().take(12).map(|b| format!("{b:02x}")).collect::<String>())
}

fn is_bot(user: &Json) -> bool {
    user["type"] == "Bot" || user["login"].as_str().is_some_and(|l| l.ends_with("[bot]"))
}

// ---- what GitHub says, kept once ------------------------------------------------------------

fn load(conn: &Connection, key: &str) -> rusqlite::Result<Option<(String, String, bool, Map<String, Json>)>> {
    conn.query_row("SELECT host, repo, private, data FROM github_pull_requests WHERE key = ?1", [key], |r| {
        let data: String = r.get(3)?;
        Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0, serde_json::from_str::<Json>(&data).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default()))
    })
    .optional()
}

fn save(tx: &Transaction<'_>, key: &str, host: &str, repo: &str, number: i64, private: bool, installation: Option<i64>, data: &Map<String, Json>, ts: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO github_pull_requests (key, host, repo, number, private, installation_id, data, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(key) DO UPDATE SET private = excluded.private, installation_id = COALESCE(excluded.installation_id, installation_id), data = excluded.data, updated_at = excluded.updated_at",
        params![key, host.to_ascii_lowercase(), repo, number, private, installation, Json::Object(data.clone()).to_string(), ts],
    )?;
    Ok(())
}

fn person(u: &Json) -> Json {
    json!({ "login": u["login"], "id": u["id"], "avatar": u["avatar_url"], "bot": is_bot(u) })
}

/// Checks belong to one commit. With a new head, what the old one passed says nothing any more.
fn new_head(data: &mut Map<String, Json>, sha: &Json) {
    if sha.is_string() && data.get("head_sha") != Some(sha) {
        data.remove("checks");
        data.remove("checks_incomplete");
        data.remove("merge_state");
        data.insert("head_sha".into(), sha.clone());
        let early = data.remove("early");
        let runs = early.as_ref().and_then(Json::as_array).into_iter().flatten().find(|e| e["sha"] == *sha);
        for (name, state) in runs.and_then(|e| e["runs"].as_object()).into_iter().flatten() {
            record_check(data, name, state.as_str().unwrap_or_default());
        }
    }
}

/// GitHub may report a check before the commit it ran on. Keep it until that commit is the newest
/// one: a failed check that got lost would make the others look like everything passed.
fn early_check(data: &mut Map<String, Json>, sha: &str, name: &str, state: &str) {
    let mut early = data.remove("early").and_then(|e| e.as_array().cloned()).unwrap_or_default();
    match early.iter_mut().find(|e| e["sha"] == sha) {
        Some(e) => e["runs"][name] = json!(state),
        None => early.push(json!({ "sha": sha, "runs": { name: state } })),
    }
    // Mostly these are late checks of older commits.
    let old = early.len().saturating_sub(8);
    data.insert("early".into(), Json::Array(early.split_off(old)));
}

/// Copy a pull request object (a webhook's or the REST API's) into the kept data.
fn merge_pr(data: &mut Map<String, Json>, pr: &Json) {
    new_head(data, &pr["head"]["sha"]);
    let merged = pr["merged"].as_bool() == Some(true) || pr["merged_at"].is_string();
    let state = if merged { "merged" } else if pr["state"] == "closed" { "closed" } else { "open" };
    let mut set = |k: &str, v: Json| {
        data.insert(k.into(), v);
    };
    set("title", pr["title"].clone());
    set("body", pr["body"].clone());
    set("url", pr["html_url"].clone());
    set("state", json!(state));
    set("draft", json!(pr["draft"].as_bool().unwrap_or(false)));
    set("node_id", pr["node_id"].clone());
    set("author", person(&pr["user"]));
    set("requested", Json::Array(pr["requested_reviewers"].as_array().into_iter().flatten().map(person).collect()));
    set(
        "teams",
        Json::Array(pr["requested_teams"].as_array().into_iter().flatten().map(|t| json!({ "slug": t["slug"], "name": t["name"].as_str().or(t["slug"].as_str()) })).collect()),
    );
    set("labels", Json::Array(pr["labels"].as_array().into_iter().flatten().map(|l| json!({ "name": l["name"], "color": l["color"] })).collect()));
    set("head_sha", pr["head"]["sha"].clone());
    set("branch", pr["head"]["ref"].clone());
    set("base", pr["base"]["ref"].clone());
    if let Some(word) = pr["mergeable_state"].as_str().and_then(merge_word) {
        set("merge_state", json!(word));
    }
    for k in ["created_at", "updated_at", "merged_at", "closed_at"] {
        set(k, pr[k].clone());
    }
    for k in ["additions", "deletions", "changed_files"] {
        if pr[k].is_number() {
            set(k, pr[k].clone());
        }
    }
}

fn add_participant(data: &mut Map<String, Json>, login: &str) {
    let list = data.entry("participants").or_insert_with(|| json!([]));
    if let Some(a) = list.as_array_mut()
        && !a.iter().any(|v| v.as_str().is_some_and(|l| l.eq_ignore_ascii_case(login)))
    {
        a.push(json!(login));
    }
}

/// A review's state per reviewer: a comment does not undo an approval or a change request.
fn record_review(data: &mut Map<String, Json>, login: &str, state: &str) {
    let reviews = data.entry("reviews").or_insert_with(|| json!({}));
    let Some(map) = reviews.as_object_mut() else { return };
    let keep = state == "commented" && map.get(login).and_then(Json::as_str).is_some_and(|p| matches!(p, "approved" | "changes_requested"));
    if !keep {
        map.insert(login.to_string(), json!(state));
    }
}

/// The checks of the head commit: runs by name, the overall state, and which commit that was.
/// Checks kept before there was a `sha` stay without one until the next commit.
fn record_check(data: &mut Map<String, Json>, name: &str, state: &str) -> (Option<String>, Option<String>) {
    let before = data.get("checks").and_then(|c| c["state"].as_str()).map(str::to_string);
    let mut runs = data.get("checks").and_then(|c| c["runs"].as_object().cloned()).unwrap_or_default();
    runs.insert(name.to_string(), json!(state));
    let states: Vec<&str> = runs.values().filter_map(Json::as_str).collect();
    let overall = if states.contains(&"failure") {
        "failure"
    } else if states.contains(&"pending") {
        "pending"
    } else {
        "success"
    };
    let failing: Vec<&String> = runs.iter().filter(|(_, v)| v.as_str() == Some("failure")).map(|(k, _)| k).collect();
    let sha = data.get("checks").map_or_else(|| data.get("head_sha").cloned(), |c| c.get("sha").cloned());
    data.insert("checks".into(), json!({ "state": overall, "failing": failing, "total": runs.len(), "runs": runs, "sha": sha }));
    (before, Some(overall.to_string()))
}

fn check_state(status: &str, conclusion: Option<&str>) -> Option<&'static str> {
    match (status, conclusion) {
        ("completed", Some("success" | "neutral" | "skipped")) => Some("success"),
        ("completed", Some("stale")) => None,
        ("completed", _) => Some("failure"),
        _ => Some("pending"),
    }
}

// ---- who sees what ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Viewer {
    user: String,
    login: String,
    settings: Json,
}

/// People with personal reviews on and a linked GitHub account (members, never guests).
fn viewers(conn: &Connection) -> rusqlite::Result<Vec<Viewer>> {
    let mut stmt = conn.prepare(
        "SELECT s.user_id, i.login FROM review_settings s
         JOIN users u ON u.id = s.user_id
         JOIN user_identities i ON i.user_id = s.user_id AND i.provider = 'github'
         WHERE s.enabled = 1 AND u.kind = 'person' AND COALESCE(u.active, 1) = 1 AND COALESCE(u.role, 'member') != 'guest' AND i.login IS NOT NULL
         ORDER BY s.user_id",
    )?;
    let pairs: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let mut out = vec![];
    for (user, login) in pairs {
        let settings = settings_of(conn, &user)?;
        out.push(Viewer { user, login, settings });
    }
    Ok(out)
}

/// A person's review settings with defaults filled in.
fn settings_of(conn: &Connection, user: &str) -> rusqlite::Result<Json> {
    let row = conn
        .query_row("SELECT id FROM review_settings WHERE user_id = ?1", [user], |r| r.get::<_, String>(0))
        .optional()?
        .and_then(|id| read_row(conn, &REVIEW_SETTINGS, &id).ok().flatten());
    let r = row.unwrap_or(Json::Null);
    let b = |k: &str, d: bool| r[k].as_bool().unwrap_or(d);
    Ok(json!({
        "enabled": b("enabled", false),
        "team_requests": b("team_requests", true),
        "auto_ready": b("auto_ready", false),
        "notify_comments": r["notify_comments"].as_str().unwrap_or("all"),
        "notify_requests": b("notify_requests", true),
        "notify_team_requests": b("notify_team_requests", true),
        "notify_checks": b("notify_checks", true),
        "notify_queue": b("notify_queue", true),
    }))
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn logins(list: Option<&Json>) -> Vec<String> {
    list.and_then(Json::as_array).into_iter().flatten().filter_map(|p| p["login"].as_str().or(p.as_str()).map(str::to_string)).collect()
}

fn team_members(conn: &Connection, host: &str, org: &str, slug: &str) -> rusqlite::Result<Vec<String>> {
    conn.prepare_cached("SELECT login FROM github_team_members WHERE host = ?1 AND lower(org) = lower(?2) AND lower(slug) = lower(?3)")?
        .query_map(params![host, org, slug], |r| r.get(0))?
        .collect()
}

/// Whether `login` can read `repo`, by a cached answer that has not expired (`None`: unknown or
/// expired, which counts as no).
fn repo_access(conn: &Connection, host: &str, repo: &str, login: &str, now_ms: i64) -> rusqlite::Result<Option<bool>> {
    conn.query_row(
        "SELECT allowed FROM github_repo_access WHERE host = ?1 AND lower(repo) = lower(?2) AND lower(login) = lower(?3)
           AND checked_at >= CASE WHEN allowed != 0 THEN ?4 ELSE ?5 END",
        params![host, repo, login, crate::time::format_ts(now_ms - ACCESS_ALLOWED_MS), crate::time::format_ts(now_ms - ACCESS_DENIED_MS)],
        |r| r.get::<_, i64>(0).map(|a| a != 0),
    )
    .optional()
}

/// What GitHub last said about the pull request at `link`, for one person: its state, branches, head
/// commit and that commit's checks. `None` when nothing is known here, or when the repository is
/// private and nobody confirmed that this person can read it.
pub(crate) fn known(conn: &Connection, link: &str, user: &str, now_ms: i64) -> rusqlite::Result<Option<Json>> {
    let parts: Vec<&str> = link.trim_start_matches("https://").split('/').collect();
    let [host, owner, name, "pull", number] = parts[..] else { return Ok(None) };
    let Ok(number) = number.parse() else { return Ok(None) };
    let Some((host, repo, private, d)) = load(conn, &pr_key(host, &format!("{owner}/{name}"), number))? else { return Ok(None) };
    if private {
        let mut q = conn.prepare_cached("SELECT login FROM user_identities WHERE user_id = ?1 AND provider = 'github'")?;
        let Some(login) = q.query_row([user], |r| r.get::<_, String>(0)).optional()? else { return Ok(None) };
        if personal::mine(conn, user, &pr_key(&host, &repo, number))?.is_none() && repo_access(conn, &host, &repo, &login, now_ms)? != Some(true) {
            return Ok(None);
        }
    }
    let head = d.get("head_sha").filter(|h| h.is_string());
    let checks = match (d.get("checks"), head) {
        // One that failed may be among those that could not be read.
        (c, _) if d.contains_key("checks_incomplete") && c.is_none_or(|c| c["state"] != "failure") => json!({ "state": "unknown" }),
        (Some(c), Some(head)) if c.get("sha") == Some(head) => {
            let state = match c["state"].as_str() {
                Some("success") => "passed",
                Some("failure") => "failed",
                Some("pending") => "running",
                _ => "unknown",
            };
            json!({ "state": state, "failing": c["failing"], "total": c["total"] })
        }
        (None, Some(_)) => json!({ "state": "none" }),
        _ => json!({ "state": "unknown" }),
    };
    Ok(Some(json!({ "state": d.get("state"), "draft": d.get("draft"), "base": d.get("base"), "branch": d.get("branch"), "head": head, "checks": checks })))
}

fn user_of_login(conn: &Connection, login: &str) -> Option<String> {
    conn.query_row(
        "SELECT i.user_id FROM user_identities i JOIN users u ON u.id = i.user_id WHERE i.provider = 'github' AND lower(i.login) = lower(?1) AND u.kind = 'person' AND COALESCE(u.active, 1) = 1",
        [login],
        |r| r.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

/// The row `viewer` gets for one pull request, or `None` when it does not concern them.
#[allow(clippy::too_many_arguments)]
fn build_row(conn: &Connection, v: &Viewer, key: &str, host: &str, repo: &str, number: i64, private: bool, d: &Map<String, Json>, now_ms: i64) -> rusqlite::Result<Option<Map<String, Json>>> {
    let author = d.get("author").cloned().unwrap_or(Json::Null);
    let own = personal::mine(conn, &v.user, key)?;
    let authored = author["login"].as_str().is_some_and(|l| same(l, &v.login)) || own.is_some_and(|o| o.authored);
    let requested_people = logins(d.get("requested"));
    let requested = requested_people.iter().any(|l| same(l, &v.login));
    let org = repo.split('/').next().unwrap_or_default();
    let mut team_requested = false;
    let mut teams = vec![];
    for t in d.get("teams").and_then(Json::as_array).into_iter().flatten() {
        let slug = s(t, "slug");
        let mine = team_members(conn, host, org, slug)?.iter().any(|l| same(l, &v.login));
        team_requested |= mine;
        teams.push(json!({ "slug": slug, "name": t["name"].as_str().unwrap_or(slug), "mine": mine }));
    }
    // GitHub listed it as waiting on me without naming me: one of my teams was asked.
    if own.is_some_and(|o| o.requested) && !requested && !team_requested && !teams.is_empty() {
        team_requested = true;
        for t in &mut teams {
            t["mine"] = json!(true);
        }
    }
    // My own pull request is never waiting on me, whoever was asked.
    let (requested, team_requested) = (requested && !authored, team_requested && !authored);
    let reviews = d.get("reviews").and_then(Json::as_object).cloned().unwrap_or_default();
    let my_review = reviews.iter().find(|(l, _)| same(l, &v.login)).and_then(|(_, s)| s.as_str()).map(str::to_string);
    let participant = my_review.is_some() || logins(d.get("participants")).iter().any(|l| same(l, &v.login));
    if !(authored || requested || team_requested || participant) {
        return Ok(None);
    }
    // A private repository only for people whose GitHub account can read it.
    if private && own.is_none() && repo_access(conn, host, repo, &v.login, now_ms)? != Some(true) {
        return Ok(None);
    }
    let mut reviewers: Vec<Json> = vec![];
    for l in &requested_people {
        reviewers.push(json!({ "login": l, "user_id": user_of_login(conn, l), "state": "requested" }));
    }
    for (l, st) in &reviews {
        if requested_people.iter().any(|r| same(r, l)) {
            continue; // asked again: requested again, whatever they said before
        }
        reviewers.push(json!({ "login": l, "user_id": user_of_login(conn, l), "state": st }));
    }
    let url = d.get("url").and_then(Json::as_str).unwrap_or_default().to_string();
    let mut issue_ids = vec![];
    if !url.is_empty() {
        let found: Vec<String> = conn
            .prepare_cached("SELECT a.issue_id FROM attachments a JOIN issues i ON i.id = a.issue_id WHERE a.kind = 'pull_request' AND a.url = ?1 AND i.trashed_at IS NULL ORDER BY a.created_at")?
            .query_map([&url], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for id in found {
            if crate::access::user_sees_issue(conn, &v.user, &id)? && !issue_ids.contains(&id) {
                issue_ids.push(id);
            }
        }
    }
    let body = d.get("body").and_then(Json::as_str).unwrap_or_default();
    // Without webhooks nothing attaches it to an issue: the ones its title, branch or description
    // names, for me alone.
    if own.is_some() {
        let text = |k: &str| d.get(k).and_then(Json::as_str).unwrap_or_default();
        let named = crate::codehost::linked_issues(conn, &crate::codehost::references(text("title"), text("branch"), body)).map(|(l, _)| l).unwrap_or_default();
        for (issue, _) in named {
            let id = s(&issue, "id").to_string();
            if issue["trashed_at"].is_null() && !issue_ids.contains(&id) && crate::access::user_sees_issue(conn, &v.user, &id)? {
                issue_ids.push(id);
            }
        }
    }
    let preview: String = body.trim().chars().take(280).collect();
    let checks = d.get("checks").map(|c| json!({ "state": c["state"], "failing": c["failing"], "total": c["total"] })).unwrap_or(Json::Null);
    let author_login = author["login"].as_str().unwrap_or_default();
    let mut m = Map::new();
    let mut put = |k: &str, val: Json| {
        m.insert(k.into(), val);
    };
    put("user_id", json!(v.user));
    put("pr_key", json!(key));
    put("host", json!(host));
    put("repo", json!(repo));
    put("number", json!(number));
    put("title", d.get("title").cloned().unwrap_or(Json::Null));
    put("preview", json!(preview));
    put("url", json!(url));
    put("state", d.get("state").cloned().unwrap_or(json!("open")));
    put("draft", json!(d.get("draft").and_then(Json::as_bool).unwrap_or(false)));
    put("private", json!(private));
    put("author_login", json!(author_login));
    put("author_id", json!(user_of_login(conn, author_login)));
    put("author_avatar", author["avatar"].clone());
    put("author_bot", json!(author["bot"].as_bool().unwrap_or(false)));
    put("reviewers", Json::Array(reviewers));
    put("team_requests", Json::Array(teams));
    put("checks", checks);
    put("labels", d.get("labels").cloned().unwrap_or(json!([])));
    for k in ["additions", "deletions", "changed_files"] {
        put(k, d.get(k).cloned().unwrap_or(Json::Null));
    }
    put("issue_ids", json!(issue_ids));
    put("authored", json!(authored));
    put("requested", json!(requested));
    put("team_requested", json!(team_requested));
    put("participant", json!(participant));
    put("my_review", json!(my_review));
    put("queued", json!(d.get("queue").and_then(Json::as_str) == Some("queued")));
    for k in ["merge_state", "review_decision", "branch", "base", "created_at", "updated_at", "merged_at", "closed_at", "last_comment_at"] {
        put(k, d.get(k).cloned().unwrap_or(Json::Null));
    }
    Ok(Some(m))
}

/// Write `row` for its owner when it differs from what they have (no op when nothing changed).
fn upsert_row(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, row: &Map<String, Json>) -> rusqlite::Result<bool> {
    let user = s(&Json::Object(row.clone()), "user_id").to_string();
    let key = s(&Json::Object(row.clone()), "pr_key").to_string();
    let id = row_id(&user, &key);
    let to_sql = |k: &str, v: &Json| -> rusqlite::types::Value {
        let kind = PULL_REQUESTS.field(k).map(|f| f.kind).unwrap_or(Text);
        match (kind, v) {
            (_, Json::Null) => rusqlite::types::Value::Null,
            (Kind::Json, v) => rusqlite::types::Value::Text(v.to_string()),
            (_, Json::Bool(b)) => rusqlite::types::Value::Integer(i64::from(*b)),
            (_, Json::Number(n)) => n.as_i64().map(rusqlite::types::Value::Integer).unwrap_or(rusqlite::types::Value::Null),
            (_, Json::String(s)) => rusqlite::types::Value::Text(s.clone()),
            (_, other) => rusqlite::types::Value::Text(other.to_string()),
        }
    };
    match read_row(tx, &PULL_REQUESTS, &id)? {
        Some(before) => {
            let changed: Vec<(&String, &Json)> = row.iter().filter(|(k, v)| before.get(k.as_str()) != Some(*v)).collect();
            if changed.is_empty() {
                return Ok(false);
            }
            let sets: Vec<String> = changed.iter().enumerate().map(|(i, (k, _))| format!("{k} = ?{}", i + 1)).collect();
            let mut vals: Vec<rusqlite::types::Value> = changed.iter().map(|(k, v)| to_sql(k, v)).collect();
            vals.push(rusqlite::types::Value::Text(id.clone()));
            tx.execute(&format!("UPDATE pull_requests SET {} WHERE id = ?{}", sets.join(", "), vals.len()), rusqlite::params_from_iter(vals))?;
        }
        None => {
            let mut cols = vec!["id".to_string()];
            let mut vals = vec![rusqlite::types::Value::Text(id.clone())];
            for (k, v) in row {
                cols.push(k.clone());
                vals.push(to_sql(k, v));
            }
            let ph: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
            tx.execute(&format!("INSERT INTO pull_requests ({}) VALUES ({})", cols.join(", "), ph.join(", ")), rusqlite::params_from_iter(vals))?;
        }
    }
    record(tx, ctx, &PULL_REQUESTS, &id, None)?;
    Ok(true)
}

/// Drop one person's pull request row through the cascading delete, so what points at it (their
/// favorite of it) goes too, each with its op.
fn delete_row(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, id: &str) -> rusqlite::Result<()> {
    crate::store::delete_cascading(tx, ctx, &PULL_REQUESTS, id, None)
}

/// Bring every person's row for one pull request in line with what GitHub says and who may see it.
fn project(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, key: &str, viewers: &[Viewer]) -> rusqlite::Result<()> {
    let existing: Vec<(String, String)> =
        tx.prepare_cached("SELECT id, user_id FROM pull_requests WHERE pr_key = ?1")?.query_map([key], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let mut keep: Vec<String> = vec![];
    if let Some((host, repo, private, data)) = load(tx, key)? {
        let shared = crate::github_app::Settings::read(tx)?.code_access_for(&host, &repo);
        let number = key.rsplit('#').next().and_then(|n| n.parse().ok()).unwrap_or_default();
        for v in viewers {
            // From a repository opened to everyone here, or found with their own sign-in.
            if !shared && personal::mine(tx, &v.user, key)?.is_none() {
                continue;
            }
            if let Some(row) = build_row(tx, v, key, &host, &repo, number, private, &data, ctx.now_ms)? {
                upsert_row(tx, ctx, &row)?;
                keep.push(row_id(&v.user, key));
            }
        }
    }
    for (id, _user) in existing {
        if !keep.contains(&id) {
            delete_row(tx, ctx, &id)?;
        }
    }
    Ok(())
}

/// Every pull request again, and rows of people who no longer qualify dropped.
fn project_all(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let viewers = viewers(tx)?;
    let mut keys: Vec<String> = tx.prepare("SELECT key FROM github_pull_requests ORDER BY key")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let orphans: Vec<String> = tx.prepare("SELECT DISTINCT pr_key FROM pull_requests WHERE pr_key NOT IN (SELECT key FROM github_pull_requests)")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    keys.extend(orphans);
    for k in keys {
        project(tx, ctx, &k, &viewers)?;
    }
    Ok(())
}

fn project_repo(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, host: &str, repo: &str) -> rusqlite::Result<()> {
    let viewers = viewers(tx)?;
    let keys: Vec<String> = tx
        .prepare("SELECT key FROM github_pull_requests WHERE host = ?1 AND lower(repo) = lower(?2)")?
        .query_map(params![host, repo], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for k in keys {
        project(tx, ctx, &k, &viewers)?;
    }
    Ok(())
}

// ---- background jobs -------------------------------------------------------------------------

fn queue(tx: &Connection, kind: &str, key: &str, data: Json) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO review_jobs (kind, key, data) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET data = excluded.data, done = 0, attempts = 0, not_before = 0, last_error = NULL WHERE done != 0",
        params![kind, format!("{kind}:{key}"), data.to_string()],
    )?;
    Ok(())
}

/// Backfill every repository opened to code access, and check private ones for each viewer.
fn queue_backfill(tx: &Connection, now_ms: i64) -> rusqlite::Result<usize> {
    let settings = crate::github_app::Settings::read(tx)?;
    for r in &settings.code_access {
        queue(tx, "backfill", &format!("{}/{}", r.host, r.repo), json!({ "host": r.host, "repo": r.repo }))?;
    }
    queue_access_checks(tx, now_ms)?;
    Ok(settings.code_access.len())
}

/// A permission check for each viewer on each private repository with code access, unless a
/// cached answer still counts.
fn queue_access_checks(tx: &Connection, now_ms: i64) -> rusqlite::Result<()> {
    let settings = crate::github_app::Settings::read(tx)?;
    let private: Vec<(String, String)> =
        tx.prepare("SELECT DISTINCT host, repo FROM github_pull_requests WHERE private = 1")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let viewers = viewers(tx)?;
    for (host, repo) in private.iter().filter(|(h, r)| settings.code_access_for(h, r)) {
        for v in &viewers {
            if repo_access(tx, host, repo, &v.login, now_ms)?.is_none() {
                queue(tx, "access", &format!("{host}/{repo}/{}", v.login.to_ascii_lowercase()), json!({ "host": host, "repo": repo, "login": v.login }))?;
            }
        }
    }
    Ok(())
}

fn queue_teams(tx: &Connection, host: &str, repo: &str, data: &Map<String, Json>) -> rusqlite::Result<()> {
    let org = repo.split('/').next().unwrap_or_default();
    for t in data.get("teams").and_then(Json::as_array).into_iter().flatten() {
        let slug = s(t, "slug");
        if slug.is_empty() {
            continue;
        }
        let known: i64 = tx.query_row("SELECT COUNT(*) FROM github_team_members WHERE host = ?1 AND lower(org) = lower(?2) AND lower(slug) = lower(?3)", params![host, org, slug], |r| r.get(0))?;
        if known == 0 {
            queue(tx, "team", &format!("{host}/{org}/{slug}").to_ascii_lowercase(), json!({ "host": host, "org": org, "slug": slug, "repo": repo }))?;
        }
    }
    Ok(())
}

fn backoff_ms(failed: i64) -> i64 {
    60_000 * 4_i64.pow((failed - 1).clamp(0, 5) as u32)
}

/// Run due background jobs (backfills, permission checks, team members, auto-ready) until none
/// are left. Returns how many ran. Called by the background loop and the refresh route.
pub async fn run_pending(store: &Store) -> usize {
    let mut ran = 0;
    for _round in 0..6 {
        let now = store.now_ms();
        let due: Vec<(i64, String, String, i64)> = store.with_conn(|c| {
            c.prepare("SELECT id, kind, data, attempts FROM review_jobs WHERE done = 0 AND not_before <= ?1 ORDER BY id LIMIT 50")
                .and_then(|mut st| st.query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<Vec<_>, _>>())
                .unwrap_or_default()
        });
        if due.is_empty() {
            break;
        }
        for (id, kind, data, attempts) in due {
            let data: Json = serde_json::from_str(&data).unwrap_or(Json::Null);
            let result = match kind.as_str() {
                "backfill" => backfill(store, &data).await,
                "access" => check_access(store, &data).await,
                "team" => fetch_team(store, &data).await,
                "ready" => mark_ready(store, &data).await,
                "event" => retry_event(store, &data),
                other => Err(format!("unknown job {other}")),
            };
            ran += 1;
            let _ = store.with_conn(|c| match &result {
                Ok(()) => c.execute("UPDATE review_jobs SET done = 1, last_error = NULL WHERE id = ?1", [id]),
                Err(e) => {
                    let tries = attempts + 1;
                    let done = if tries >= JOB_ATTEMPTS { 2 } else { 0 };
                    c.execute("UPDATE review_jobs SET attempts = ?2, not_before = ?3, done = ?4, last_error = ?5 WHERE id = ?1", params![id, tries, now + backoff_ms(tries), done, e])
                }
            });
            if let Err(e) = result {
                tracing::warn!("review job {kind} failed: {e}");
            }
        }
    }
    ran
}

/// The host and installation that cover `repo`.
fn target(store: &Store, host: &str, repo: &str) -> Result<(crate::github_app::Host, i64), String> {
    let h = crate::github_app::host_by_domain(store, host).map_err(|e| e.to_string())?.ok_or_else(|| format!("no GitHub App registered for {host}"))?;
    let inst = store.with_conn(|c| crate::github_app::installation_for_repo(c, host, repo)).map_err(|e| e.to_string())?.ok_or_else(|| format!("the app is not installed on {repo}"))?;
    Ok((h, inst))
}

async fn get_json(store: &Store, h: &crate::github_app::Host, inst: i64, path: &str) -> Result<Json, String> {
    let body = crate::github_app::call(store, h, inst, reqwest::Method::GET, path, "application/vnd.github+json", None).await?;
    serde_json::from_str(&body).map_err(|e| format!("{path}: {e}"))
}

/// `GET /repos/{repo}/pulls?state=open`, then each one's size, reviews and checks.
async fn backfill(store: &Store, data: &Json) -> Result<(), String> {
    let (host, repo) = (s(data, "host").to_string(), s(data, "repo").to_string());
    let (h, inst) = target(store, &host, &repo)?;
    let list = get_json(store, &h, inst, &format!("/repos/{repo}/pulls?state=open&per_page=50")).await?;
    let mut fetched: Vec<(i64, bool, Map<String, Json>)> = vec![];
    for pr in list.as_array().into_iter().flatten() {
        let Some(number) = pr["number"].as_i64() else { continue };
        let full = get_json(store, &h, inst, &format!("/repos/{repo}/pulls/{number}")).await.unwrap_or_else(|_| pr.clone());
        let mut d = Map::new();
        merge_pr(&mut d, &full);
        if let Ok(reviews) = get_json(store, &h, inst, &format!("/repos/{repo}/pulls/{number}/reviews?per_page=100")).await {
            for r in reviews.as_array().into_iter().flatten() {
                let (login, state) = (s(&r["user"], "login"), s(r, "state").to_ascii_lowercase());
                if !login.is_empty() && matches!(state.as_str(), "approved" | "changes_requested" | "commented" | "dismissed") {
                    record_review(&mut d, login, &state);
                    add_participant(&mut d, login);
                }
            }
        }
        if let Some(sha) = full["head"]["sha"].as_str() {
            d.insert("checks_incomplete".into(), json!(true));
            for page in 1..=10 {
                let Ok(runs) = get_json(store, &h, inst, &format!("/repos/{repo}/commits/{sha}/check-runs?per_page=100&page={page}")).await else { break };
                for run in runs["check_runs"].as_array().into_iter().flatten() {
                    if let Some(st) = check_state(s(run, "status"), run["conclusion"].as_str()) {
                        record_check(&mut d, s(run, "name"), st);
                    }
                }
                if runs["total_count"].as_i64().unwrap_or(0) <= page * 100 {
                    d.remove("checks_incomplete");
                    break;
                }
            }
        }
        let private = full["base"]["repo"]["private"].as_bool().unwrap_or(false);
        fetched.push((number, private, d));
    }
    store
        .write_internal(crate::github::GITHUB_USER_ID, |tx, ctx| {
            for (number, private, fresh) in &fetched {
                let key = pr_key(&host, &repo, *number);
                // What webhooks added (participants, queue, comments) stays.
                let mut d = load(tx, &key)?.map(|(_, _, _, d)| d).unwrap_or_default();
                new_head(&mut d, fresh.get("head_sha").unwrap_or(&Json::Null));
                for (k, v) in fresh {
                    if k == "reviews" {
                        let mut reviews = d.get("reviews").and_then(Json::as_object).cloned().unwrap_or_default();
                        reviews.extend(v.as_object().cloned().unwrap_or_default());
                        d.insert(k.clone(), Json::Object(reviews));
                    } else if k == "participants" {
                        for l in logins(Some(v)) {
                            add_participant(&mut d, &l);
                        }
                    } else {
                        d.insert(k.clone(), v.clone());
                    }
                }
                save(tx, &key, &host, &repo, *number, *private, Some(inst), &d, &ctx.ts.clone())?;
                queue_teams(tx, &host, &repo, &d)?;
            }
            queue_access_checks(tx, ctx.now_ms)?;
            project_repo(tx, ctx, &host, &repo)
        })
        .map_err(|e| e.to_string())
}

/// `GET /repos/{repo}/collaborators/{login}/permission` through the app: the person's role on
/// the repository (`admin`, `maintain`, `write`, `triage`, `read`), or `None` when GitHub says
/// they have no access (404).
async fn permission_of(store: &Store, host: &str, repo: &str, login: &str) -> Result<Option<String>, String> {
    let (h, inst) = target(store, host, repo)?;
    match get_json(store, &h, inst, &format!("/repos/{repo}/collaborators/{login}/permission")).await {
        Ok(v) => Ok(Some(s(&v, "permission").to_string()).filter(|p| !p.is_empty() && p != "none")),
        Err(e) if e.contains("HTTP 404") || e.contains("Not Found") => Ok(None),
        Err(e) => Err(e),
    }
}

/// `GET /repos/{repo}/collaborators/{login}/permission`: whether a person's GitHub account can
/// read a private repository.
async fn check_access(store: &Store, data: &Json) -> Result<(), String> {
    let (host, repo, login) = (s(data, "host").to_string(), s(data, "repo").to_string(), s(data, "login").to_string());
    let allowed = permission_of(store, &host, &repo, &login).await?.is_some_and(|p| matches!(p.as_str(), "admin" | "maintain" | "write" | "triage" | "read"));
    store
        .write_internal(crate::github::GITHUB_USER_ID, |tx, ctx| {
            tx.execute(
                "INSERT INTO github_repo_access (host, repo, login, allowed, checked_at) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(host, repo, login) DO UPDATE SET allowed = excluded.allowed, checked_at = excluded.checked_at",
                params![host, repo, login, allowed, ctx.ts],
            )?;
            project_repo(tx, ctx, &host, &repo)
        })
        .map_err(|e| e.to_string())
}

/// `GET /orgs/{org}/teams/{slug}/members`: who a team review request reaches.
async fn fetch_team(store: &Store, data: &Json) -> Result<(), String> {
    let (host, org, slug, repo) = (s(data, "host").to_string(), s(data, "org").to_string(), s(data, "slug").to_string(), s(data, "repo").to_string());
    let (h, inst) = target(store, &host, &repo)?;
    let members = get_json(store, &h, inst, &format!("/orgs/{org}/teams/{slug}/members?per_page=100")).await?;
    let list: Vec<String> = members.as_array().into_iter().flatten().filter_map(|m| m["login"].as_str().map(str::to_string)).collect();
    store
        .write_internal(crate::github::GITHUB_USER_ID, |tx, ctx| {
            tx.execute("DELETE FROM github_team_members WHERE host = ?1 AND lower(org) = lower(?2) AND lower(slug) = lower(?3)", params![host, org, slug])?;
            for l in &list {
                tx.execute("INSERT OR IGNORE INTO github_team_members (host, org, slug, login) VALUES (?1, ?2, ?3, ?4)", params![host, org, slug, l])?;
            }
            project_repo(tx, ctx, &host, &repo)
        })
        .map_err(|e| e.to_string())
}

/// GitHub's GraphQL endpoint for a host's REST base (`/api/v3` → `/api/graphql` on Enterprise Server).
pub fn graphql_url(api_url: &str) -> String {
    match api_url.strip_suffix("/api/v3") {
        Some(base) => format!("{base}/api/graphql"),
        None => format!("{}/graphql", api_url.trim_end_matches('/')),
    }
}

/// REV-24: `markPullRequestReadyForReview` for a draft.
async fn mark_ready(store: &Store, data: &Json) -> Result<(), String> {
    let (host, repo, key, node) = (s(data, "host").to_string(), s(data, "repo").to_string(), s(data, "key").to_string(), s(data, "node_id").to_string());
    let still_draft = store.with_conn(|c| load(c, &key)).map_err(|e| e.to_string())?.is_some_and(|(_, _, _, d)| d.get("draft").and_then(Json::as_bool) == Some(true));
    if !still_draft || node.is_empty() {
        return Ok(());
    }
    let own = match (data["user"].as_str(), crate::pr_detail::person_host(store, &host)) {
        (Some(user), Some(h)) => crate::pr_detail::user_token(store, &h, user).await.map(|(token, _)| (h, token)),
        _ => None,
    };
    let (h, token) = match own {
        Some(own) => own,
        None => {
            let (h, inst) = target(store, &host, &repo)?;
            let token = crate::github_app::installation_token(store, &h, inst).await?;
            (h, token)
        }
    };
    let url = graphql_url(&h.api_url);
    let addr = crate::outbound::guard(store, &url).await.map_err(|e| e.0)?;
    let client = crate::outbound::pinned_client(&addr.0, addr.1, Duration::from_secs(20));
    let body = json!({
        "query": "mutation($id: ID!) { markPullRequestReadyForReview(input: {pullRequestId: $id}) { pullRequest { isDraft } } }",
        "variables": { "id": node },
    });
    let res = crate::outbound::send(store, Some(h.id.as_str()).filter(|_| data["user"].is_null()), &[Duration::from_millis(300)], || {
        client.post(&url).bearer_auth(&token).header("accept", "application/vnd.github+json").header("user-agent", "tangent").header("content-type", "application/json").body(body.to_string())
    })
    .await
    .map_err(|e| e.to_string())?;
    let bytes = res.bytes().await.map_err(|e| e.to_string())?;
    let answer: Json = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if let Some(errors) = answer["errors"].as_array().filter(|e| !e.is_empty()) {
        return Err(errors[0]["message"].as_str().unwrap_or("GitHub refused").to_string());
    }
    store
        .write_internal(crate::github::GITHUB_USER_ID, |tx, ctx| {
            if let Some((host, repo, private, mut d)) = load(tx, &key)? {
                d.insert("draft".into(), json!(false));
                let number = key.rsplit('#').next().and_then(|n| n.parse().ok()).unwrap_or_default();
                save(tx, &key, &host, &repo, number, private, None, &d, &ctx.ts.clone())?;
                let viewers = viewers(tx)?;
                project(tx, ctx, &key, &viewers)?;
            }
            Ok(())
        })
        .map_err(|e| e.to_string())
}

/// Background work: due jobs after every write and every minute; each person's own lists every
/// five minutes; a fresh backfill every 15 minutes while anyone has personal reviews on.
pub fn spawn(store: Arc<Store>) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    tokio::spawn(async move {
        let mut last_backfill = 0_i64;
        loop {
            let now = store.now_ms();
            if now - last_backfill > 15 * 60_000 {
                last_backfill = now;
                let _ = store.write_internal(crate::github::GITHUB_USER_ID, |tx, ctx| {
                    if !viewers(tx)?.is_empty() {
                        queue_backfill(tx, ctx.now_ms)?;
                    }
                    // People who left, lost their link or became guests lose their rows.
                    project_all(tx, ctx)
                });
            }
            run_pending(&store).await;
            personal::poll(&store).await;
            tokio::select! {
                r = rx.recv() => {
                    if matches!(r, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        return;
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(60)) => {}
            }
        }
    })
}

// ---- webhooks ---------------------------------------------------------------------------------

/// The people (viewer, row id, row) who have a row for `key`.
fn rows_of(tx: &Transaction<'_>, key: &str) -> rusqlite::Result<Vec<(Viewer, Json)>> {
    let viewers = viewers(tx)?;
    let mut out = vec![];
    for v in viewers {
        if let Some(row) = read_row(tx, &PULL_REQUESTS, &row_id(&v.user, key))? {
            out.push((v, row));
        }
    }
    Ok(out)
}

fn wake(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, row: &Json, modes: &[&str]) -> rusqlite::Result<bool> {
    let mode = s(row, "snooze_mode");
    if !modes.contains(&mode) {
        return Ok(false);
    }
    let id = s(row, "id").to_string();
    tx.execute("UPDATE pull_requests SET snoozed_until = NULL, snooze_mode = NULL, snoozed_at = NULL WHERE id = ?1", [&id])?;
    record(tx, ctx, &PULL_REQUESTS, &id, None)?;
    Ok(true)
}

/// A review notification for one person, when their settings allow it.
fn notify(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, v: &Viewer, row: &Json, kind: &str, extra: Json) -> rusqlite::Result<bool> {
    let st = &v.settings;
    let on = match kind {
        "pr_review_requested" => st["notify_requests"].as_bool().unwrap_or(true),
        "pr_team_review_requested" => st["notify_team_requests"].as_bool().unwrap_or(true) && st["team_requests"].as_bool().unwrap_or(true),
        "pr_comment" | "pr_review" => match st["notify_comments"].as_str().unwrap_or("all") {
            "none" => false,
            "no_bots" => !extra["bot"].as_bool().unwrap_or(false),
            _ => true,
        },
        "pr_checks" => st["notify_checks"].as_bool().unwrap_or(true),
        "pr_queue" => st["notify_queue"].as_bool().unwrap_or(true),
        _ => false,
    };
    if !on {
        return Ok(false);
    }
    let mut data = json!({
        "pull_request": row["id"], "pr_key": row["pr_key"], "repo": row["repo"], "number": row["number"],
        "title": row["title"], "url": row["url"], "host": row["host"],
    });
    if let (Some(d), Some(e)) = (data.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            d.insert(k.clone(), v.clone());
        }
    }
    crate::inbox::notify_about(tx, ctx, &v.user, kind, &[], None, data, None)
}

/// What a webhook delivery means for Reviews: keep what GitHub says current, re-project the
/// rows, wake snoozes, notify, and queue auto-ready. `Null` for events Reviews ignores.
pub fn on_event(store: &Store, origin: &crate::github_app::Origin, event: &str, payload: &Json) -> anyhow::Result<Json> {
    if ACCESS_EVENTS.contains(&event) {
        return access_event(store, origin, event, payload);
    }
    if !matches!(event, "pull_request" | "pull_request_review" | "pull_request_review_comment" | "issue_comment" | "check_run" | "check_suite") {
        return Ok(Json::Null);
    }
    let host = origin.domain.to_ascii_lowercase();
    let repo = s(&payload["repository"], "full_name").to_string();
    if repo.is_empty() {
        return Ok(Json::Null);
    }
    let private = payload["repository"]["private"].as_bool().unwrap_or(false);
    let installation = payload["installation"]["id"].as_i64();
    let action = s(payload, "action").to_string();
    Ok(store.write_internal(crate::github::GITHUB_USER_ID, |tx, ctx| {
        let mut summary = json!({ "event": event, "notified": 0, "woke": 0 });
        // Which pull requests, and how each changes.
        let numbers: Vec<i64> = match event {
            "issue_comment" if payload["issue"]["pull_request"].is_null() => vec![],
            "issue_comment" => payload["issue"]["number"].as_i64().into_iter().collect(),
            "check_run" | "check_suite" => {
                let item = if event == "check_run" { &payload["check_run"] } else { &payload["check_suite"] };
                let mut n: Vec<i64> = item["pull_requests"].as_array().or(payload["check_run"]["check_suite"]["pull_requests"].as_array()).into_iter().flatten().filter_map(|p| p["number"].as_i64()).collect();
                if n.is_empty()
                    && let Some(sha) = item["head_sha"].as_str()
                {
                    n = tx
                        .prepare("SELECT number FROM github_pull_requests WHERE host = ?1 AND lower(repo) = lower(?2) AND json_extract(data, '$.head_sha') = ?3")?
                        .query_map(params![host, repo, sha], |r| r.get(0))?
                        .collect::<Result<_, _>>()?;
                }
                n
            }
            _ => payload["pull_request"]["number"].as_i64().into_iter().collect(),
        };
        let mut notified = 0;
        let mut woke = 0;
        for number in numbers {
            let key = pr_key(&host, &repo, number);
            let mut d = load(tx, &key)?.map(|(_, _, _, d)| d).unwrap_or_default();
            let mut check_change: Option<(Option<String>, Option<String>)> = None;
            let actor = match event {
                "pull_request_review" => payload["review"]["user"].clone(),
                "pull_request_review_comment" | "issue_comment" => payload["comment"]["user"].clone(),
                _ => payload["sender"].clone(),
            };
            let actor_login = s(&actor, "login").to_string();
            match event {
                "pull_request" => {
                    let before = d.get("head_sha").cloned();
                    merge_pr(&mut d, &payload["pull_request"]);
                    // Checks that came before their commit count from here on.
                    if d.get("head_sha") != before.as_ref() {
                        check_change = d.get("checks").map(|c| (None, c["state"].as_str().map(str::to_string)));
                    }
                    match action.as_str() {
                        "enqueued" => {
                            d.insert("queue".into(), json!("queued"));
                        }
                        "dequeued" | "closed" => {
                            d.remove("queue");
                        }
                        _ => {}
                    }
                }
                "pull_request_review" => {
                    if !payload["pull_request"].is_null() {
                        merge_pr(&mut d, &payload["pull_request"]);
                    }
                    let state = match (action.as_str(), payload["review"]["state"].as_str().map(str::to_ascii_lowercase)) {
                        ("dismissed", _) => Some("dismissed".to_string()),
                        ("submitted", Some(st)) if matches!(st.as_str(), "approved" | "changes_requested" | "commented") => Some(st),
                        _ => None,
                    };
                    // Only GitHub knows what the rules make of it: the next read says.
                    d.remove("review_decision");
                    if let Some(st) = state.filter(|_| !actor_login.is_empty()) {
                        record_review(&mut d, &actor_login, &st);
                        add_participant(&mut d, &actor_login);
                    }
                }
                "pull_request_review_comment" | "issue_comment" => {
                    if !payload["pull_request"].is_null() {
                        merge_pr(&mut d, &payload["pull_request"]);
                    }
                    if action == "created" && !actor_login.is_empty() {
                        add_participant(&mut d, &actor_login);
                        d.insert("last_comment_at".into(), payload["comment"]["created_at"].clone());
                    }
                    if d.get("title").is_none() && event == "issue_comment" {
                        // A comment on a pull request we never heard of: what the issue part says.
                        let issue = &payload["issue"];
                        d.insert("title".into(), issue["title"].clone());
                        d.insert("url".into(), issue["html_url"].clone());
                        d.insert("author".into(), person(&issue["user"]));
                        d.insert("state".into(), json!(if issue["state"] == "closed" { "closed" } else { "open" }));
                    }
                }
                _ => {
                    let item = if event == "check_run" { &payload["check_run"] } else { &payload["check_suite"] };
                    let sha = item["head_sha"].as_str();
                    let head = d.get("head_sha").and_then(Json::as_str);
                    let other = sha.filter(|sha| head.is_some_and(|head| head != *sha));
                    let name = if event == "check_run" { s(item, "name").to_string() } else { format!("suite:{}", item["app"]["slug"].as_str().unwrap_or("checks")) };
                    if let Some(other) = other {
                        if let Some(st) = check_state(s(item, "status"), item["conclusion"].as_str())
                            && d.get("url").is_some()
                        {
                            early_check(&mut d, other, &name, st);
                            save(tx, &key, &host, &repo, number, private, installation, &d, &ctx.ts.clone())?;
                        }
                        continue;
                    }
                    if let Some(st) = check_state(s(item, "status"), item["conclusion"].as_str()) {
                        check_change = Some(record_check(&mut d, &name, st));
                    }
                }
            }
            if d.get("url").is_none() {
                continue; // nothing to show yet
            }
            save(tx, &key, &host, &repo, number, private, installation, &d, &ctx.ts.clone())?;
            queue_teams(tx, &host, &repo, &d)?;
            let viewers = viewers(tx)?;
            project(tx, ctx, &key, &viewers)?;
            if private {
                queue_access_checks(tx, ctx.now_ms)?;
            }
            let rows = rows_of(tx, &key)?;
            let draft = d.get("draft").and_then(Json::as_bool) == Some(true);
            let author_login = d.get("author").and_then(|a| a["login"].as_str()).unwrap_or_default().to_string();
            let mut auto_ready = false;
            match (event, action.as_str()) {
                ("pull_request", "review_requested") => {
                    let person_login = payload["requested_reviewer"]["login"].as_str();
                    let team_slug = payload["requested_team"]["slug"].as_str();
                    for (v, row) in &rows {
                        if person_login.is_some_and(|l| same(l, &v.login)) {
                            woke += wake(tx, ctx, row, &["rerequest"])? as i64;
                            notified += notify(tx, ctx, v, row, "pr_review_requested", json!({ "actor": actor_login }))? as i64;
                        } else if let Some(slug) = team_slug
                            && row["team_requests"].as_array().into_iter().flatten().any(|t| s(t, "slug").eq_ignore_ascii_case(slug) && t["mine"] == true)
                        {
                            woke += wake(tx, ctx, row, &["rerequest"])? as i64;
                            notified += notify(tx, ctx, v, row, "pr_team_review_requested", json!({ "actor": actor_login, "team": slug }))? as i64;
                        }
                    }
                    auto_ready = draft;
                }
                ("pull_request", "enqueued" | "dequeued") => {
                    for (v, row) in rows.iter().filter(|(_, r)| r["authored"] == true) {
                        let reason = payload["reason"].as_str();
                        notified += notify(tx, ctx, v, row, "pr_queue", json!({ "queue": if action == "enqueued" { "added" } else { "removed" }, "reason": reason }))? as i64;
                    }
                }
                ("pull_request_review", "submitted") => {
                    let state = payload["review"]["state"].as_str().unwrap_or_default().to_ascii_lowercase();
                    for (v, row) in &rows {
                        if same(&v.login, &actor_login) {
                            continue;
                        }
                        woke += wake(tx, ctx, row, &["comment"])? as i64;
                        if row["authored"] == true {
                            let snippet: String = payload["review"]["body"].as_str().unwrap_or_default().chars().take(140).collect();
                            notified += notify(tx, ctx, v, row, "pr_review", json!({ "actor": actor_login, "review": state, "body": snippet, "bot": is_bot(&actor) }))? as i64;
                        }
                    }
                    auto_ready = draft && state == "approved";
                }
                ("pull_request_review_comment" | "issue_comment", "created") => {
                    let snippet: String = payload["comment"]["body"].as_str().unwrap_or_default().chars().take(140).collect();
                    for (v, row) in &rows {
                        if same(&v.login, &actor_login) {
                            continue;
                        }
                        woke += wake(tx, ctx, row, &["comment"])? as i64;
                        if row["authored"] == true || row["participant"] == true || row["requested"] == true {
                            notified += notify(tx, ctx, v, row, "pr_comment", json!({ "actor": actor_login, "body": snippet, "bot": is_bot(&actor) }))? as i64;
                        }
                    }
                }
                _ => {}
            }
            if let Some((before, Some(after))) = &check_change
                && after == "failure"
                && before.as_deref() != Some("failure")
            {
                let failing = d.get("checks").map(|c| c["failing"].clone()).unwrap_or(Json::Null);
                for (v, row) in rows.iter().filter(|(_, r)| r["authored"] == true) {
                    notified += notify(tx, ctx, v, row, "pr_checks", json!({ "checks": "failure", "failing": failing }))? as i64;
                }
            }
            // REV-24: the author's draft goes ready once review is requested or approved.
            if auto_ready && !author_login.is_empty() {
                let wants = viewers.iter().any(|v| same(&v.login, &author_login) && v.settings["auto_ready"].as_bool() == Some(true));
                if wants {
                    queue(tx, "ready", &key, json!({ "host": host, "repo": repo, "key": key, "node_id": d.get("node_id") }))?;
                    summary["auto_ready"] = json!(true);
                }
            }
            summary["pull_request"] = json!(key);
        }
        summary["notified"] = json!(notified);
        summary["woke"] = json!(woke);
        Ok(summary)
    })?)
}

/// A webhook that can change who reads a repository (`member`, `membership`, `organization`,
/// `team`, `repository`): drop the cached answers it touches, so the people concerned lose
/// that repository's private pull requests at once, and check them again.
fn access_event(store: &Store, origin: &crate::github_app::Origin, event: &str, payload: &Json) -> anyhow::Result<Json> {
    let host = origin.domain.to_ascii_lowercase();
    let action = s(payload, "action").to_string();
    let repo = s(&payload["repository"], "full_name").to_string();
    let org = payload["organization"]["login"].as_str().or(payload["repository"]["owner"]["login"].as_str()).unwrap_or_default().to_string();
    // (repository or "" for every repository of `org`, login or "" for everyone)
    let mut scopes: Vec<(String, String)> = vec![];
    match event {
        "member" => scopes.push((repo.clone(), s(&payload["member"], "login").to_string())),
        "membership" => {
            let login = s(&payload["member"], "login").to_string();
            scopes.push((String::new(), login));
        }
        "organization" => scopes.push((String::new(), s(&payload["membership"]["user"], "login").to_string())),
        "team" => scopes.push((repo.clone(), String::new())),
        _ => {
            scopes.push((repo.clone(), String::new()));
            // A rename: the old name's answers go too.
            if let Some(old) = payload["changes"]["repository"]["name"]["from"].as_str()
                && let Some((owner, _)) = repo.split_once('/')
            {
                scopes.push((format!("{owner}/{old}"), String::new()));
            }
        }
    }
    scopes.retain(|(r, _)| !(r.is_empty() && org.is_empty()));
    if scopes.is_empty() {
        return Ok(Json::Null);
    }
    store.write_internal(crate::github::GITHUB_USER_ID, |tx, ctx| {
        let mut dropped = 0;
        let mut repos: Vec<(String, String)> = vec![];
        for (r, login) in &scopes {
            let cond = if r.is_empty() { "lower(repo) LIKE lower(?2) || '/%'" } else { "lower(repo) = lower(?2)" };
            let scope = if r.is_empty() { org.clone() } else { r.clone() };
            let found: Vec<(String, String)> = tx
                .prepare(&format!("SELECT DISTINCT host, repo FROM github_repo_access WHERE host = ?1 AND {cond} AND (?3 = '' OR lower(login) = lower(?3))"))?
                .query_map(params![host, scope, login], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?;
            dropped += tx.execute(&format!("DELETE FROM github_repo_access WHERE host = ?1 AND {cond} AND (?3 = '' OR lower(login) = lower(?3))"), params![host, scope, login])?;
            for f in found {
                if !repos.contains(&f) {
                    repos.push(f);
                }
            }
        }
        // Team membership also decides who a team review request reaches.
        if event == "membership"
            && let (Some(slug), Some(login)) = (payload["team"]["slug"].as_str(), payload["member"]["login"].as_str())
        {
            if action == "removed" {
                tx.execute("DELETE FROM github_team_members WHERE host = ?1 AND lower(org) = lower(?2) AND lower(slug) = lower(?3) AND lower(login) = lower(?4)", params![host, org, slug, login])?;
            } else if action == "added" {
                tx.execute("INSERT OR IGNORE INTO github_team_members (host, org, slug, login) VALUES (?1, ?2, ?3, ?4)", params![host, org, slug, login])?;
            }
        }
        if event == "repository" && matches!(action.as_str(), "privatized" | "publicized") {
            let private = action == "privatized";
            tx.execute("UPDATE github_pull_requests SET private = ?3 WHERE host = ?1 AND lower(repo) = lower(?2)", params![host, repo, private])?;
            if !repos.iter().any(|(_, r)| r.eq_ignore_ascii_case(&repo)) {
                repos.push((host.clone(), repo.clone()));
            }
        }
        for (h, r) in &repos {
            project_repo(tx, ctx, h, r)?;
        }
        queue_access_checks(tx, ctx.now_ms)?;
        Ok(json!({ "event": event, "access": { "dropped": dropped, "repositories": repos.iter().map(|(_, r)| r).collect::<Vec<_>>() } }))
    })
}

/// Record a delivery whose Reviews part failed (github.rs `handle_event_from`), to run again as
/// a background job. The failed attempt wrote nothing (it is one transaction).
pub fn queue_retry(store: &Store, origin: &crate::github_app::Origin, event: &str, payload: &Json) -> anyhow::Result<()> {
    let data = json!({ "domain": origin.domain, "kind": origin.kind, "event": event, "payload": payload });
    store.with_conn(|c| queue(c, "event", &uuid::Uuid::new_v4().to_string(), data))?;
    Ok(())
}

fn retry_event(store: &Store, data: &Json) -> Result<(), String> {
    let origin = crate::github_app::Origin { domain: s(data, "domain").to_string(), kind: s(data, "kind").to_string() };
    on_event(store, &origin, s(data, "event"), &data["payload"]).map(|_| ()).map_err(|e| e.to_string())
}

// ---- mutations from clients -------------------------------------------------------------------

pub(crate) fn before_create(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if entity.name == "pull_requests" {
        return fail(m, "pull requests come from GitHub");
    }
    match data.get("user_id").and_then(Json::as_str) {
        Some(u) if u != ctx.actor_id => return fail(m, "review settings are your own"),
        _ => {
            data.insert("user_id".into(), json!(ctx.actor_id));
        }
    }
    check_settings(tx, ctx, m, data)?;
    data.insert("created_at".into(), json!(ctx.ts));
    data.insert("updated_at".into(), json!(ctx.ts));
    Ok(())
}

fn check_settings(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if data.get("enabled").and_then(Json::as_bool) == Some(true) {
        let linked: i64 = tx.query_row("SELECT COUNT(*) FROM user_identities WHERE user_id = ?1 AND provider = 'github'", [ctx.actor_id], |r| r.get(0)).unwrap_or(0);
        if linked == 0 {
            return fail(m, "Connect GitHub before turning on Reviews.");
        }
    }
    if let Some(c) = data.get("notify_comments").and_then(Json::as_str)
        && !COMMENT_SETTINGS.contains(&c)
    {
        return fail(m, format!("notify_comments must be one of {}", COMMENT_SETTINGS.join(", ")));
    }
    if let Some(order) = data.get("tab_order").filter(|v| !v.is_null()) {
        let tabs: Vec<&str> = order.as_array().into_iter().flatten().filter_map(Json::as_str).collect();
        let mut sorted = tabs.clone();
        sorted.sort();
        if sorted != ["authored", "awaiting"] {
            return fail(m, "tab_order lists \"awaiting\" and \"authored\" once each");
        }
    }
    Ok(())
}

pub(crate) fn before_update(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if before["user_id"].as_str() != Some(ctx.actor_id) && !ctx.actor_id.is_empty() {
        return fail(m, format!("{} '{}' does not exist", entity.name, m.id));
    }
    if entity.name == "review_settings" {
        if data.get("user_id").is_some_and(|u| u != &before["user_id"]) {
            return fail(m, "review settings are your own");
        }
        check_settings(tx, ctx, m, data)?;
        data.insert("updated_at".into(), json!(ctx.ts));
        return Ok(());
    }
    // pull_requests: only the snooze.
    let mode = data.get("snooze_mode").cloned().unwrap_or_else(|| before["snooze_mode"].clone());
    match mode.as_str() {
        None => {
            data.insert("snoozed_until".into(), Json::Null);
            data.insert("snoozed_at".into(), Json::Null);
            data.insert("snooze_mode".into(), Json::Null);
        }
        Some(md) if !SNOOZE_MODES.contains(&md) => return fail(m, format!("snooze_mode must be one of {}", SNOOZE_MODES.join(", "))),
        Some("time") => {
            let until = data.get("snoozed_until").cloned().unwrap_or_else(|| before["snoozed_until"].clone());
            let Some(ms) = until.as_str().and_then(crate::time::parse_ts) else { return fail(m, "snoozing for a time needs snoozed_until") };
            data.insert("snoozed_until".into(), json!(crate::time::format_ts(ms)));
            data.insert("snoozed_at".into(), json!(ctx.ts));
        }
        Some(_) => {
            data.insert("snoozed_until".into(), Json::Null);
            data.insert("snoozed_at".into(), json!(ctx.ts));
        }
    }
    Ok(())
}

pub(crate) fn before_delete(ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> Result<(), MutationError> {
    if entity.name == "pull_requests" {
        return fail(m, "pull requests come from GitHub; turn personal reviews off to clear them");
    }
    if before["user_id"].as_str() != Some(ctx.actor_id) {
        return fail(m, format!("{} '{}' does not exist", entity.name, m.id));
    }
    Ok(())
}

/// Turning personal reviews on fills the list (and queues a backfill); turning it off clears it.
pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, entity: &Entity, before: Option<&Json>) -> Result<(), MutationError> {
    if entity.name != "review_settings" {
        return Ok(());
    }
    let db = |e: rusqlite::Error| MutationError { mutation_id: None, message: e.to_string() };
    let user = ctx.actor_id.to_string();
    let now_on = settings_of(tx, &user).map_err(db)?["enabled"].as_bool() == Some(true);
    let was_on = before.and_then(|b| b["enabled"].as_bool()) == Some(true);
    let team_changed = before.is_some_and(|b| {
        let after = tx.query_row("SELECT team_requests FROM review_settings WHERE user_id = ?1", [&user], |r| r.get::<_, i64>(0)).unwrap_or(1) != 0;
        b["team_requests"].as_bool().unwrap_or(true) != after
    });
    if now_on != was_on || team_changed {
        project_all(tx, ctx).map_err(db)?;
    }
    if now_on && !was_on {
        queue_backfill(tx, ctx.now_ms).map_err(db)?;
    }
    Ok(())
}

/// Server tick: time snoozes that are due come back; expired repository access is forgotten
/// (the rows it allowed go) and checked again; access close to expiry is checked ahead.
pub(crate) fn tick(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    expire_access(tx, ctx)?;
    let due: Vec<String> = tx
        .prepare("SELECT id FROM pull_requests WHERE snooze_mode = 'time' AND snoozed_until IS NOT NULL AND snoozed_until <= ?1")?
        .query_map([&ctx.ts], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in due {
        tx.execute("UPDATE pull_requests SET snoozed_until = NULL, snooze_mode = NULL, snoozed_at = NULL WHERE id = ?1", [&id])?;
        record(tx, ctx, &PULL_REQUESTS, &id, None)?;
    }
    Ok(())
}

fn expire_access(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let allowed_cut = crate::time::format_ts(ctx.now_ms - ACCESS_ALLOWED_MS);
    let denied_cut = crate::time::format_ts(ctx.now_ms - ACCESS_DENIED_MS);
    const EXPIRED: &str = "(checked_at IS NULL OR checked_at < CASE WHEN allowed != 0 THEN ?1 ELSE ?2 END)";
    let repos: Vec<(String, String, i64)> = tx
        .prepare(&format!("SELECT host, repo, MAX(allowed) FROM github_repo_access WHERE {EXPIRED} GROUP BY host, lower(repo)"))?
        .query_map(params![allowed_cut, denied_cut], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    if !repos.is_empty() {
        tx.execute(&format!("DELETE FROM github_repo_access WHERE {EXPIRED}"), params![allowed_cut, denied_cut])?;
        for (host, repo, allowed) in &repos {
            if *allowed != 0 {
                project_repo(tx, ctx, host, repo)?;
            }
        }
        queue_access_checks(tx, ctx.now_ms)?;
    }
    let refresh_cut = crate::time::format_ts(ctx.now_ms - ACCESS_REFRESH_MS);
    let ahead: Vec<(String, String, String)> = tx
        .prepare("SELECT host, repo, login FROM github_repo_access WHERE allowed != 0 AND checked_at < ?1")?
        .query_map([refresh_cut], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (host, repo, login) in ahead {
        queue(tx, "access", &format!("{host}/{repo}/{}", login.to_ascii_lowercase()), json!({ "host": host, "repo": repo, "login": login }))?;
    }
    Ok(())
}

// ---- HTTP API ----------------------------------------------------------------------------------

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/reviews/setup", get(setup))
        .route("/api/reviews/refresh", axum::routing::post(refresh))
        .route("/api/reviews/{id}/reviewers", get(suggestions).post(request_reviewers))
        // REV-21: a GitHub pull request address with the server's host opens it in the app.
        .route("/{owner}/{repo}/pull/{number}", get(open_pull))
}

fn member(store: &Store, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::auth::signed_in(store, headers)?;
    let role = store.with_conn(|c| crate::auth::role_of(c, &user)).map_err(internal)?;
    match role.as_deref() {
        None | Some("guest") => Err(error(StatusCode::FORBIDDEN, "reviews are for workspace members")),
        _ => Ok(user),
    }
}

/// `GET /api/reviews/setup`: whether my GitHub is connected and still accepted, how the last read
/// went, and what is missing (REV-02).
async fn setup(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match member(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match st.store.with_conn(|c| setup_json(c, &user)) {
        Ok(v) => reply(StatusCode::OK, v),
        Err(e) => internal(e),
    }
}

fn setup_json(c: &Connection, user: &str) -> rusqlite::Result<Json> {
    let linked: Option<(String, Option<String>)> = c.query_row("SELECT login, via FROM user_identities WHERE user_id = ?1 AND provider = 'github'", [user], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let status = crate::pr_detail::sign_in(c, user, "github.com")?;
    let settings = crate::github_app::Settings::read(c)?;
    let repos: Vec<Json> = settings.code_access.iter().map(|r| json!({ "host": r.host, "repo": r.repo })).collect();
    let mut missing = vec![];
    if linked.is_none() {
        missing.push("github_account");
    } else if status.as_deref() == Some("error") || (status.is_none() && repos.is_empty()) {
        missing.push("sign_in");
    }
    let (login, via) = linked.unzip();
    Ok(json!({
        "enabled": settings_of(c, user)?["enabled"], "github_login": login, "via": via.flatten(), "signed_in": status.as_deref() == Some("active"),
        "code_access": repos, "missing": missing, "ready": missing.is_empty(), "sync": personal::state(c, user)?,
    }))
}

/// `POST /api/reviews/refresh[?mine=1]`: read my pull requests now, and (without `mine`) backfill
/// the repositories opened to code access. Answers with `setup`'s state: a read that failed says
/// why there, and the list stays as it was.
async fn refresh(State(st): State<CompatState>, headers: HeaderMap, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let user = match member(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let _ = personal::sync(&st.store, &user, REFRESH_MIN_MS).await;
    let (mut queued, mut ran) = (0, 0);
    if !q.contains_key("mine") {
        let now = st.store.now_ms();
        queued = st.store.with_conn(|c| queue_backfill(c, now)).unwrap_or(0);
        ran = run_pending(&st.store).await;
    }
    match st.store.with_conn(|c| setup_json(c, &user)) {
        Ok(mut v) => {
            v["repositories"] = json!(queued);
            v["jobs"] = json!(ran);
            reply(StatusCode::OK, v)
        }
        Err(e) => internal(e),
    }
}

fn own_row(store: &Store, user: &str, id: &str) -> Result<Json, Response> {
    let row = store.with_conn(|c| read_row(c, &PULL_REQUESTS, id)).map_err(internal)?;
    match row {
        Some(r) if r["user_id"].as_str() == Some(user) => Ok(r),
        _ => Err(error(StatusCode::NOT_FOUND, "no such pull request in your reviews")),
    }
}

/// REV-39: people to ask for review, those inside their working hours first. Working hours are
/// a person's reachable hours (Settings › Notifications schedule) in their own time zone.
pub fn reviewer_candidates(conn: &Connection, row: &Json, now_ms: i64) -> rusqlite::Result<Vec<Json>> {
    let people: Vec<(String, String, String)> = conn
        .prepare(
            "SELECT u.id, u.name, i.login FROM users u JOIN user_identities i ON i.user_id = u.id AND i.provider = 'github'
             WHERE u.kind = 'person' AND COALESCE(u.active, 1) = 1 AND COALESCE(u.role, 'member') != 'guest' ORDER BY u.name",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    let (host, repo, author) = (s(row, "host"), s(row, "repo"), s(row, "author_login"));
    let private = row["private"].as_bool().unwrap_or(false);
    let requested: Vec<String> = row["reviewers"].as_array().into_iter().flatten().filter(|r| r["state"] == "requested").filter_map(|r| r["login"].as_str().map(str::to_string)).collect();
    let mut out = vec![];
    for (id, name, login) in people {
        if same(&login, author) {
            continue;
        }
        if private && repo_access(conn, host, repo, &login, now_ms)? != Some(true) {
            continue;
        }
        let prefs = crate::notify_channels::Prefs::load(conn, &id)?;
        let schedule = prefs.schedule();
        let working = schedule.as_ref().map(|s| s.reachable(now_ms));
        let local = schedule.as_ref().and_then(|s| {
            let tz = jiff::tz::TimeZone::get(&s.timezone).ok()?;
            let z = jiff::Timestamp::from_millisecond(now_ms).ok()?.to_zoned(tz);
            Some(format!("{:02}:{:02}", z.hour(), z.minute()))
        });
        out.push(json!({
            "user_id": id, "name": name, "login": login, "working_now": working, "local_time": local,
            "timezone": schedule.as_ref().map(|s| s.timezone.clone()),
            "requested": requested.iter().any(|r| same(r, &login)),
        }));
    }
    // Inside working hours first, then people without hours set, then those outside them.
    out.sort_by_key(|p| match p["working_now"].as_bool() {
        Some(true) => 0,
        None => 1,
        Some(false) => 2,
    });
    Ok(out)
}

async fn suggestions(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match member(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let row = match own_row(&st.store, &user, &id) {
        Ok(r) => r,
        Err(r) => return r,
    };
    // REV-39 on a private repository: everyone with a linked account is a candidate only when
    // GitHub says they can read it. People without a current answer (they may not use
    // personal reviews, so nothing checked them yet) are checked now.
    if row["private"].as_bool() == Some(true) {
        let (host, repo) = (s(&row, "host").to_string(), s(&row, "repo").to_string());
        let now = st.store.now_ms();
        let unknown: Vec<String> = st
            .store
            .with_conn(|c| -> rusqlite::Result<Vec<String>> {
                let logins: Vec<String> = c
                    .prepare("SELECT i.login FROM users u JOIN user_identities i ON i.user_id = u.id AND i.provider = 'github' WHERE u.kind = 'person' AND COALESCE(u.active, 1) = 1 AND COALESCE(u.role, 'member') != 'guest' AND i.login IS NOT NULL")?
                    .query_map([], |r| r.get(0))?
                    .collect::<Result<_, _>>()?;
                let mut out = vec![];
                for l in logins {
                    if repo_access(c, &host, &repo, &l, now)?.is_none() {
                        out.push(l);
                    }
                }
                Ok(out)
            })
            .unwrap_or_default();
        for login in unknown {
            if let Err(e) = check_access(&st.store, &json!({ "host": host, "repo": repo, "login": login })).await {
                tracing::warn!("reviewer suggestions: could not check {login} on {repo}: {e}");
            }
        }
    }
    let now = st.store.now_ms();
    match st.store.with_conn(|c| reviewer_candidates(c, &row, now)) {
        Ok(list) => reply(StatusCode::OK, json!({ "candidates": list })),
        Err(e) => internal(e),
    }
}

/// `POST /api/reviews/{id}/reviewers` `{logins: [...]}`: ask them on GitHub
/// (`POST /repos/{repo}/pulls/{n}/requested_reviewers`) as the person, with their own GitHub
/// user-to-server token, and only when GitHub would let them: the pull request's author, or
/// someone with write access (triage and up) to the repository. Without a connected account
/// the answer is 403: the app never asks on someone's behalf.
async fn request_reviewers(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let user = match member(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let row = match own_row(&st.store, &user, &id) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send {\"logins\": [\"github-login\"]}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let wanted: Vec<String> = input.get("logins").and_then(Json::as_array).into_iter().flatten().filter_map(|l| l.as_str().map(str::to_string)).collect();
    if wanted.is_empty() || wanted.iter().any(|l| l.is_empty() || l.len() > 39 || !l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')) {
        return error(StatusCode::BAD_REQUEST, "send {\"logins\": [\"github-login\"]}");
    }
    let (host, repo, number, key) = (s(&row, "host").to_string(), s(&row, "repo").to_string(), row["number"].as_i64().unwrap_or_default(), s(&row, "pr_key").to_string());
    let Some(h) = crate::pr_detail::person_host(&st.store, &host) else {
        return error(StatusCode::BAD_REQUEST, format!("Tangent isn’t connected to {host}. Ask for the review on GitHub."));
    };
    let Some((token, token_login)) = crate::pr_detail::user_token(&st.store, &h, &user).await else {
        return error(StatusCode::FORBIDDEN, format!("{} to request reviewers.", crate::pr_detail::CONNECT_GITHUB));
    };
    let login = match token_login {
        Some(l) => l,
        None => match st.store.with_conn(|c| c.query_row("SELECT login FROM user_identities WHERE user_id = ?1 AND provider = 'github'", [&user], |r| r.get::<_, Option<String>>(0)).optional()) {
            Ok(l) => l.flatten().unwrap_or_default(),
            Err(e) => return internal(e),
        },
    };
    // GitHub's rule: the author may ask for reviews on their own pull request; anyone else needs
    // triage, write, maintain or admin on the repository.
    let authored = row["authored"].as_bool() == Some(true) && same(s(&row, "author_login"), &login);
    // Without the workspace's app only GitHub can tell, and it does when asked.
    if !authored && target(&st.store, &host, &repo).is_ok() {
        match permission_of(&st.store, &host, &repo, &login).await {
            Ok(Some(p)) if matches!(p.as_str(), "admin" | "maintain" | "write" | "triage") => {}
            Ok(_) => return error(StatusCode::FORBIDDEN, format!("Only the author or people with write access to {repo} can request reviewers.")),
            Err(e) => return error(StatusCode::BAD_GATEWAY, format!("GitHub: {e}")),
        }
    }
    let url = format!("{}/repos/{repo}/pulls/{number}/requested_reviewers", h.api_url);
    let answer = match crate::pr_detail::call_as(&st.store, None, &token, reqwest::Method::POST, &url, Some(json!({ "reviewers": wanted }))).await {
        Ok((a, _)) => a,
        Err(e) => return e.explain(Some(&login), &repo),
    };
    let result = st.store.write_internal(crate::github::GITHUB_USER_ID, |tx, ctx| {
        if let Some((host, repo, private, mut d)) = load(tx, &key)? {
            if let Some(list) = answer["requested_reviewers"].as_array() {
                // What GitHub says is requested now (the rest of the answer is left alone).
                d.insert("requested".into(), Json::Array(list.iter().map(person).collect()));
            } else {
                let mut list = d.get("requested").and_then(Json::as_array).cloned().unwrap_or_default();
                for l in &wanted {
                    if !list.iter().any(|p| p["login"].as_str().is_some_and(|x| same(x, l))) {
                        list.push(json!({ "login": l }));
                    }
                }
                d.insert("requested".into(), Json::Array(list));
            }
            save(tx, &key, &host, &repo, number, private, None, &d, &ctx.ts.clone())?;
            let viewers = viewers(tx)?;
            project(tx, ctx, &key, &viewers)?;
        }
        Ok(())
    });
    if let Err(e) = result {
        return internal(e);
    }
    let audit_origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| crate::audit::log(c, &audit_origin, now, "reviews.request_reviewers", Some(&user), None, json!({ "pull_request": key, "logins": wanted, "as": "user", "github_login": login })));
    reply(StatusCode::OK, json!({ "pull_request": key, "requested": wanted, "as": login }))
}

/// `GET /<owner>/<repo>/pull/<n>` → `tangent://review/<owner>/<repo>/<n>` (REV-21). The app
/// opens it in Reviews when the pull request is in the person's list.
async fn open_pull(Path((owner, repo, number)): Path<(String, String, String)>) -> Response {
    let plain = |p: &str| !p.is_empty() && p.len() <= 100 && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) && !p.starts_with('.');
    if !plain(&owner) || !plain(&repo) || number.parse::<u64>().is_err() {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    }
    let to = format!("tangent://review/{owner}/{repo}/{number}");
    let html = format!("<!doctype html><meta charset=\"utf-8\"><title>Open in Tangent</title><p><a href=\"{to}\">Open this pull request in Tangent</a></p>");
    (StatusCode::FOUND, [(header::LOCATION, to), (header::CACHE_CONTROL, "no-store".into()), (header::CONTENT_TYPE, "text/html; charset=utf-8".into())], html).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_graphql_urls() {
        assert_eq!(pr_key("GitHub.com", "Tangent-Dev/Tangent", 7), "github.com/tangent-dev/tangent#7");
        assert_eq!(graphql_url("https://api.github.com"), "https://api.github.com/graphql");
        assert_eq!(graphql_url("https://git.example.com/api/v3"), "https://git.example.com/api/graphql");
        assert_ne!(row_id("u1", "k"), row_id("u2", "k"));
    }

    #[test]
    fn comments_do_not_undo_verdicts_and_checks_combine() {
        let mut d = Map::new();
        record_review(&mut d, "ada", "approved");
        record_review(&mut d, "ada", "commented");
        assert_eq!(d["reviews"]["ada"], "approved");
        record_review(&mut d, "ada", "changes_requested");
        assert_eq!(d["reviews"]["ada"], "changes_requested");
        record_check(&mut d, "build", "success");
        let (before, after) = record_check(&mut d, "lint", "failure");
        assert_eq!((before.as_deref(), after.as_deref()), (Some("success"), Some("failure")));
        assert_eq!(d["checks"]["failing"], json!(["lint"]));
        assert_eq!(d["checks"]["total"], 2);
    }

    #[test]
    fn checks_belong_to_one_commit() {
        let head = |sha: &str| json!({ "head": { "sha": sha } });
        let mut d = Map::new();
        merge_pr(&mut d, &head("a"));
        record_check(&mut d, "build", "success");
        assert_eq!(d["checks"]["sha"], "a");
        merge_pr(&mut d, &head("a"));
        merge_pr(&mut d, &json!({}));
        assert_eq!(d["checks"]["state"], "success", "the same commit, or an answer without one");
        d.insert("head_sha".into(), json!("a"));
        merge_pr(&mut d, &head("b"));
        assert!(!d.contains_key("checks"), "nothing ran on this commit yet");
        // A check that GitHub reports before the commit it ran on.
        early_check(&mut d, "c", "lint", "failure");
        early_check(&mut d, "a", "build", "success");
        assert!(!d.contains_key("checks"));
        merge_pr(&mut d, &head("c"));
        assert_eq!((&d["checks"]["state"], &d["checks"]["sha"], d.get("early")), (&json!("failure"), &json!("c"), None));
        for i in 0..20 {
            early_check(&mut d, &format!("old{i}"), "build", "success");
        }
        assert_eq!(d["early"].as_array().unwrap().len(), 8);
        merge_pr(&mut d, &head("d"));
        // Kept by an older version: nobody knows which commit those runs were for.
        d.insert("checks".into(), json!({ "state": "failure", "runs": { "lint": "failure" } }));
        record_check(&mut d, "build", "success");
        assert_eq!((&d["checks"]["state"], &d["checks"]["sha"]), (&json!("failure"), &Json::Null));
    }
}
