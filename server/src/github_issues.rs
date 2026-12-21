//! GitHub Issues sync (GIT-35 to GIT-38): GitHub repositories kept in step with Tangent teams,
//! through the GitHub App (`github_app.rs`) and its webhooks (`github.rs`).
//!
//! - **Repositories to teams** (GIT-35, GIT-36): an admin maps an installed repository to a team,
//!   one-way (`one_way`: issues opened on GitHub get a synced copy in the team) or two-way
//!   (`two_way`: issues created on either side get a synced copy on the other). Several
//!   repositories may feed one team one-way; a team has at most one two-way repository, and an
//!   admin can move two-way sync to another repository later (`PUT …/mappings/{id}` with
//!   `repo`). A repository maps to one team. GitHub Enterprise Server has no issue sync. Only
//!   issues opened after the mapping are synced (older ones come in with the GitHub importer).
//! - **Fields** (GIT-37): title, description (body), status (open / closed as completed or not
//!   planned), assignee (through each person's connected GitHub account, account.rs), labels,
//!   priority (as a `priority: <level>` label on GitHub) and the sub-issue tree (GitHub
//!   sub-issues; a parent that isn't synced leaves the child without a parent on the other
//!   side). Edits flow both ways for both directions; the direction only decides where new
//!   issues come from. Each link keeps the GitHub values last seen (`known`), so only what
//!   changed on one side is written to the other.
//! - **Comments** (GIT-37): every synced issue gets one thread, started by the GitHub user.
//!   Comments on GitHub arrive as replies in it; replies written in it post to GitHub (with
//!   the author's name) and follow edits and deletes. Other comments stay in Tangent. Replying
//!   in the thread needs a connected GitHub account (`guard_write`).
//! - **Management** (GIT-38): `GET /api/github/issue-sync/issues/{id}` answers the issue's
//!   banner: the repository and number, and the last sync error. A synced issue moved to another
//!   team keeps syncing with its repository; a GitHub issue transferred to another repository
//!   follows (the link, its attachment and, when the new repository is mapped to another team,
//!   the issue's team). Removing the issue's GitHub attachment stops the sync.
//!
//! Loop prevention: every write the sync makes is a `Store::mutate_connector` batch with client
//! id [`CLIENT_ID`] (so `Ctx::connector` marks it; a request can't claim it,
//! `store::CONNECTOR_IDS`), attributed to the GitHub system user (`system-github`) unless the
//! GitHub author is a connected person. The poster never sends those ops back. Deliveries sent
//! by the app's own bot (`<slug>[bot]`) are Tangent's echoes and are skipped, and an inbound
//! value equal to the last known GitHub value writes nothing.
//!
//! ```text
//! GET     /api/github/issue-sync                    mappings, installed repositories, your account
//! POST    /api/github/issue-sync/mappings           {host?, repo, team_id, direction}
//! PUT     /api/github/issue-sync/mappings/{id}      {repo?, direction?}
//! DELETE  /api/github/issue-sync/mappings/{id}
//! GET     /api/github/issue-sync/issues/{id}        the banner
//! ```

use crate::Store;
use crate::auth::{error, internal, json_body, reply};
use crate::compat::CompatState;
use crate::github::GITHUB_USER_ID;
use crate::github_app::{Host, Origin};
use crate::store::{Ctx, Mutation, MutationError, Op};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;
use std::time::Duration;

/// The client id every sync write carries (loop prevention).
pub const CLIENT_ID: &str = "github-issues";
pub const DIRECTIONS: &[&str] = &["one_way", "two_way"];
const META_KEY: &str = "github_issues_seq";
const ACCEPT: &str = "application/vnd.github+json";
/// How a reply posted from Tangent's synced thread is signed on GitHub.
const FROM_TANGENT: &str = "(from Tangent):";

/// Tangent priorities as GitHub labels (1 urgent … 4 low; 0 has none).
pub const PRIORITY_LABELS: &[(i64, &str)] = &[(1, "priority: urgent"), (2, "priority: high"), (3, "priority: medium"), (4, "priority: low")];

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS github_issue_repos (
           id TEXT PRIMARY KEY, host TEXT NOT NULL, repo TEXT NOT NULL, team_id TEXT NOT NULL,
           direction TEXT NOT NULL DEFAULT 'one_way', created_by TEXT, created_at TEXT NOT NULL);
         CREATE UNIQUE INDEX IF NOT EXISTS github_issue_repos_repo ON github_issue_repos(lower(host), lower(repo));
         CREATE TABLE IF NOT EXISTS github_issue_links (
           issue_id TEXT PRIMARY KEY, mapping_id TEXT, host TEXT NOT NULL, repo TEXT NOT NULL,
           number INTEGER, gh_id INTEGER, installation_id INTEGER, attachment_id TEXT, thread_id TEXT,
           state TEXT NOT NULL DEFAULT 'synced', error TEXT, error_at TEXT, synced_at TEXT, known TEXT);
         CREATE UNIQUE INDEX IF NOT EXISTS github_issue_links_gh ON github_issue_links(host, gh_id) WHERE gh_id IS NOT NULL;
         CREATE TABLE IF NOT EXISTS github_issue_comments (
           comment_id TEXT PRIMARY KEY, issue_id TEXT NOT NULL, gh_comment_id INTEGER, body_hash TEXT);
         CREATE TABLE IF NOT EXISTS github_issue_seen (id TEXT PRIMARY KEY);",
    )?;
    // A create or reply that failed is tried again (`attempts`, `retry_at`: due when set and
    // not in the future), and a synced comment records which side it came from (`origin`:
    // `github` comments are read-only in Tangent).
    for (table, col, decl) in [
        ("github_issue_links", "attempts", "INTEGER NOT NULL DEFAULT 0"),
        ("github_issue_links", "retry_at", "TEXT"),
        ("github_issue_comments", "origin", "TEXT"),
        ("github_issue_comments", "attempts", "INTEGER NOT NULL DEFAULT 0"),
        ("github_issue_comments", "retry_at", "TEXT"),
    ] {
        if conn.prepare(&format!("SELECT {col} FROM {table} LIMIT 0")).is_err() {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {decl}"))?;
        }
    }
    // Rows from before `origin`: a comment the sync itself created came from GitHub.
    conn.execute(
        "UPDATE github_issue_comments SET origin = CASE WHEN EXISTS (SELECT 1 FROM ops o WHERE o.entity = 'comments' AND o.entity_id = github_issue_comments.comment_id AND o.client_id = ?1) THEN 'github' ELSE 'tangent' END WHERE origin IS NULL",
        [CLIENT_ID],
    )?;
    Ok(())
}

// ---- mappings and links ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Mapping {
    pub id: String,
    pub host: String,
    pub repo: String,
    pub team_id: String,
    pub direction: String,
}

const MAPPING_COLS: &str = "id, host, repo, team_id, direction";

fn mapping_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Mapping> {
    Ok(Mapping { id: r.get(0)?, host: r.get(1)?, repo: r.get(2)?, team_id: r.get(3)?, direction: r.get(4)? })
}

pub fn mapping(c: &Connection, id: &str) -> Option<Mapping> {
    c.query_row(&format!("SELECT {MAPPING_COLS} FROM github_issue_repos WHERE id = ?1"), [id], mapping_row).optional().ok().flatten()
}

pub fn mapping_for_repo(c: &Connection, host: &str, repo: &str) -> Option<Mapping> {
    c.query_row(&format!("SELECT {MAPPING_COLS} FROM github_issue_repos WHERE lower(host) = lower(?1) AND lower(repo) = lower(?2)"), params![host, repo], mapping_row).optional().ok().flatten()
}

/// The repository a team creates into: its one two-way mapping.
pub fn two_way_for_team(c: &Connection, team: &str) -> Option<Mapping> {
    c.query_row(&format!("SELECT {MAPPING_COLS} FROM github_issue_repos WHERE team_id = ?1 AND direction = 'two_way' LIMIT 1"), [team], mapping_row).optional().ok().flatten()
}

#[derive(Clone, Debug)]
pub struct Link {
    pub issue_id: String,
    pub mapping_id: Option<String>,
    pub host: String,
    pub repo: String,
    pub number: Option<i64>,
    pub gh_id: Option<i64>,
    pub installation_id: Option<i64>,
    pub attachment_id: Option<String>,
    pub thread_id: Option<String>,
    pub state: String,
    pub known: Json,
}

const LINK_COLS: &str = "issue_id, mapping_id, host, repo, number, gh_id, installation_id, attachment_id, thread_id, state, known";

fn link_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Link> {
    Ok(Link {
        issue_id: r.get(0)?,
        mapping_id: r.get(1)?,
        host: r.get(2)?,
        repo: r.get(3)?,
        number: r.get(4)?,
        gh_id: r.get(5)?,
        installation_id: r.get(6)?,
        attachment_id: r.get(7)?,
        thread_id: r.get(8)?,
        state: r.get(9)?,
        known: r.get::<_, Option<String>>(10)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({})),
    })
}

fn link_where(c: &Connection, cond: &str, p: impl rusqlite::Params) -> Option<Link> {
    c.query_row(&format!("SELECT {LINK_COLS} FROM github_issue_links WHERE {cond}"), p, link_row).optional().ok().flatten()
}

pub fn link_by_issue(c: &Connection, id: &str) -> Option<Link> {
    link_where(c, "issue_id = ?1", [id])
}

pub fn link_by_gh(c: &Connection, host: &str, gh_id: i64) -> Option<Link> {
    link_where(c, "lower(host) = lower(?1) AND gh_id = ?2", params![host, gh_id])
}

fn link_by_thread(c: &Connection, thread: &str) -> Option<Link> {
    link_where(c, "thread_id = ?1", [thread])
}

fn link_by_attachment(c: &Connection, attachment: &str) -> Option<Link> {
    link_where(c, "attachment_id = ?1", [attachment])
}

/// Whether a link still syncs: its GitHub attachment is on the issue (removing it stops the
/// sync, GIT-38). A link whose attachment is gone is dropped here.
fn live(c: &Connection, link: &Link) -> bool {
    let Some(att) = &link.attachment_id else { return link.state == "creating" || link.gh_id.is_some() };
    let present = c.query_row("SELECT 1 FROM attachments WHERE id = ?1 AND issue_id = ?2", params![att, link.issue_id], |_| Ok(())).optional().ok().flatten().is_some();
    if !present {
        let _ = c.execute("DELETE FROM github_issue_links WHERE issue_id = ?1", [&link.issue_id]);
        let _ = c.execute("DELETE FROM github_issue_comments WHERE issue_id = ?1", [&link.issue_id]);
    }
    present
}

/// Two GitHub value lists (labels, logins) are the same, ignoring case.
fn same_list(a: &Json, b: &Json) -> bool {
    let low = |v: &Json| -> Vec<String> { v.as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_lowercase).collect() };
    a.is_array() && b.is_array() && low(a) == low(b)
}

/// The issue's Tangent assignee now, kept in `known` so the poster pushes the assignee only when
/// it changed in Tangent (a GitHub assignee with no connected account is left alone).
fn with_assignee(c: &Connection, issue: &str, mut known: Json) -> Json {
    let a: Option<String> = c.query_row("SELECT assignee_id FROM issues WHERE id = ?1", [issue], |r| r.get(0)).optional().ok().flatten().flatten();
    known["tangent_assignee"] = json!(a);
    known
}

/// Record a sync result on a link: `None` is success.
pub fn set_link_state(store: &Store, issue: &str, err: Option<&str>) {
    let now = crate::time::format_ts(store.now_ms());
    let _ = store.with_conn(|c| match err {
        None => c.execute("UPDATE github_issue_links SET state = 'synced', error = NULL, error_at = NULL, synced_at = ?2 WHERE issue_id = ?1", params![issue, now]),
        Some(e) => c.execute("UPDATE github_issue_links SET state = 'error', error = ?2, error_at = ?3 WHERE issue_id = ?1", params![issue, e.chars().take(500).collect::<String>(), now]),
    });
}

fn set_known(store: &Store, issue: &str, known: &Json) {
    let _ = store.with_conn(|c| c.execute("UPDATE github_issue_links SET known = ?2 WHERE issue_id = ?1", params![issue, known.to_string()]));
}

pub fn issue_url(web_url: &str, repo: &str, number: i64) -> String {
    format!("{}/{repo}/issues/{number}", web_url.trim_end_matches('/'))
}

fn web_url(store: &Store, host: &str) -> String {
    crate::github_app::host_by_domain(store, host).ok().flatten().map(|h| h.web_url).unwrap_or_else(|| format!("https://{host}"))
}

fn hash(s: &str) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, s.trim().as_bytes());
    d.as_ref().iter().take(12).map(|b| format!("{b:02x}")).collect()
}

fn mutation(entity: &str, id: &str, kind: &str, data: Json) -> Mutation {
    Mutation { mutation_id: None, entity: entity.into(), id: id.into(), kind: kind.into(), data: data.as_object().cloned().unwrap_or_default() }
}

// ---- people --------------------------------------------------------------------------------------

/// The active person whose connected GitHub account is `login`.
pub fn user_for_login(c: &Connection, login: &str) -> Option<String> {
    if login.is_empty() {
        return None;
    }
    c.query_row(
        "SELECT i.user_id FROM user_identities i JOIN users u ON u.id = i.user_id WHERE i.provider = 'github' AND lower(i.login) = lower(?1) AND u.kind = 'person' AND COALESCE(u.active, 1) = 1 LIMIT 1",
        [login],
        |r| r.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

/// GitHub.com account links store the stable user ID. A renamed account still
/// belongs to its owner, and the old login may now belong to somebody else.
/// Older deliveries without an ID only provide the login.
fn linked_person(c: &Connection, host: &str, person: &Json) -> Option<String> {
    if host.eq_ignore_ascii_case("github.com") && !person["id"].is_null() {
        let user = crate::account::linked_github_user(c, person).ok().flatten()?;
        // The outbound issue API uses logins. Refresh the label on the existing
        // connection from the same signed payload, never its owner or external ID.
        if let Some(login) = person["login"].as_str().filter(|l| !l.is_empty()) {
            c.execute("UPDATE user_identities SET login = ?1 WHERE user_id = ?2 AND provider = 'github' AND login != ?1", params![login, user]).ok()?;
        }
        return Some(user);
    }
    user_for_login(c, person["login"].as_str()?)
}

fn synced_assignee(c: &Connection, host: &str, issue: &Json) -> Option<String> {
    let mut people: Vec<_> = issue["assignees"].as_array()?.iter().collect();
    // Preserve the existing alphabetical tie-breaker for multiple GitHub assignees.
    people.sort_by_key(|p| p["login"].as_str().unwrap_or_default());
    people.into_iter().find_map(|p| linked_person(c, host, p))
}

/// The GitHub login a person connected.
pub fn login_for_user(c: &Connection, user: &str) -> Option<String> {
    c.query_row("SELECT login FROM user_identities WHERE user_id = ?1 AND provider = 'github' LIMIT 1", [user], |r| r.get(0)).optional().ok().flatten()
}

fn is_person(c: &Connection, user: &str) -> bool {
    c.query_row("SELECT kind FROM users WHERE id = ?1", [user], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten().as_deref() == Some("person")
}

// ---- the GitHub values a link compares --------------------------------------------------------------

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort_by_key(|s| s.to_lowercase());
    v.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    v
}

/// What Tangent compares of a GitHub issue: title, body, state, state reason, assignees and
/// labels (sorted).
pub fn gh_values(issue: &Json) -> Json {
    let closed = issue["state"].as_str() == Some("closed");
    json!({
        "title": issue["title"].as_str().unwrap_or_default(),
        "body": issue["body"].as_str().unwrap_or_default(),
        "state": if closed { "closed" } else { "open" },
        "state_reason": if closed { issue["state_reason"].as_str().filter(|r| *r == "not_planned" || *r == "duplicate").map(|_| "not_planned").unwrap_or("completed") } else { "" },
        "assignees": sorted(issue["assignees"].as_array().into_iter().flatten().filter_map(|a| a["login"].as_str()).map(str::to_string).collect()),
        "labels": sorted(issue["labels"].as_array().into_iter().flatten().filter_map(|l| l["name"].as_str().or(l.as_str())).map(str::to_string).collect()),
    })
}

pub fn priority_label(p: i64) -> Option<&'static str> {
    PRIORITY_LABELS.iter().find(|(n, _)| *n == p).map(|(_, l)| *l)
}

fn priority_of_label(name: &str) -> Option<i64> {
    PRIORITY_LABELS.iter().find(|(_, l)| l.eq_ignore_ascii_case(name.trim())).map(|(n, _)| *n)
}

fn state_type(c: &Connection, state: &str) -> Option<String> {
    c.query_row("SELECT type FROM workflow_states WHERE id = ?1", [state], |r| r.get(0)).optional().ok().flatten()
}

fn first_state_of(c: &Connection, team: &str, types: &[&str]) -> Option<String> {
    types.iter().find_map(|t| {
        c.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 AND COALESCE(locked, 0) = 0 ORDER BY position LIMIT 1", params![team, t], |r| r.get(0)).optional().ok().flatten()
    })
}

/// The Tangent status a GitHub state calls for, given the issue's current status: closed as
/// completed → the team's first completed status, as not planned → its first canceled one;
/// open → unchanged unless the issue is done or canceled, then the team's first unstarted one.
fn state_for(c: &Connection, team: &str, current: Option<&str>, v: &Json) -> Option<String> {
    let cur_type = current.and_then(|s| state_type(c, s));
    match (v["state"].as_str(), v["state_reason"].as_str()) {
        (Some("closed"), Some("not_planned")) if cur_type.as_deref() != Some("canceled") => first_state_of(c, team, &["canceled", "completed"]),
        (Some("closed"), Some("not_planned")) => None,
        (Some("closed"), _) if cur_type.as_deref() != Some("completed") => first_state_of(c, team, &["completed"]),
        (Some("open"), _) if matches!(cur_type.as_deref(), Some("completed" | "canceled")) => first_state_of(c, team, &["unstarted", "backlog", "started"]),
        _ => None,
    }
}

/// What a Tangent issue says GitHub should hold, in `gh_values`' shape. Assignees are `null`
/// when the assignee has no connected GitHub account (left as GitHub has them).
pub fn tangent_values(c: &Connection, row: &Json) -> Json {
    let state_t = row["state_id"].as_str().and_then(|s| state_type(c, s));
    let (state, reason) = match state_t.as_deref() {
        Some("completed") => ("closed", "completed"),
        Some("canceled") => ("closed", "not_planned"),
        _ => ("open", ""),
    };
    let assignees = match row["assignee_id"].as_str() {
        None => json!([]),
        Some(u) => login_for_user(c, u).map(|l| json!([l])).unwrap_or(Json::Null),
    };
    let mut labels: Vec<String> = row["label_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .filter_map(|id| c.query_row("SELECT name FROM labels WHERE id = ?1 AND COALESCE(is_group, 0) = 0", [id], |r| r.get::<_, String>(0)).optional().ok().flatten())
        .collect();
    if let Some(p) = row["priority"].as_i64().and_then(priority_label) {
        labels.push(p.to_string());
    }
    json!({
        "title": row["title"].as_str().unwrap_or_default(),
        "body": row["description"].as_str().unwrap_or_default(),
        "state": state, "state_reason": reason,
        "assignees": assignees,
        "labels": sorted(labels),
    })
}

/// The team label ids for GitHub label names (priority labels left out), making the missing
/// ones as team labels. Returns the label creates to put in the same batch.
fn label_ids_for(c: &Connection, team: &str, names: &[String]) -> (Vec<String>, Vec<Mutation>) {
    let mut ids = vec![];
    let mut creates = vec![];
    for n in names.iter().filter(|n| priority_of_label(n).is_none()) {
        let found: Option<String> = c
            .query_row(
                "SELECT id FROM labels WHERE lower(name) = lower(?1) AND (team_id = ?2 OR team_id IS NULL) AND COALESCE(is_group, 0) = 0 AND archived_at IS NULL ORDER BY team_id IS NULL LIMIT 1",
                params![n, team],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let id = found.unwrap_or_else(|| {
            let id = uuid::Uuid::new_v4().to_string();
            creates.push(mutation("labels", &id, "create", json!({"team_id": team, "name": n, "color": "#8B949E"})));
            id
        });
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    (ids, creates)
}

// ---- inbound: GitHub -> Tangent ------------------------------------------------------------------------

/// A delivery the app's own bot sent: Tangent's echo of its own write.
fn from_our_app(store: &Store, origin: &Origin, payload: &Json) -> bool {
    let sender = &payload["sender"];
    // A reply Tangent posted, whatever the app's name.
    if sender["type"].as_str() == Some("Bot") && payload["comment"]["body"].as_str().and_then(|b| b.lines().next()).is_some_and(|l| l.ends_with(FROM_TANGENT)) {
        return true;
    }
    let login = sender["login"].as_str().unwrap_or_default();
    if sender["type"].as_str() != Some("Bot") || !login.ends_with("[bot]") {
        return false;
    }
    crate::github_app::host_by_domain(store, &origin.domain).ok().flatten().and_then(|h| h.app_slug).is_some_and(|slug| login.eq_ignore_ascii_case(&format!("{slug}[bot]")))
}

fn repo_name(payload: &Json) -> String {
    payload["repository"]["full_name"].as_str().unwrap_or_default().to_string()
}

/// `issues`: an issue opened in a mapped repository gets a synced copy; changes to a synced one
/// follow; a transfer moves the link.
pub fn on_issues(store: &Store, origin: &Origin, payload: &Json) -> anyhow::Result<Json> {
    if origin.is_server() {
        return Ok(json!({ "ok": true, "ignored": "GitHub Enterprise Server has no issue sync" }));
    }
    if from_our_app(store, origin, payload) {
        return Ok(json!({ "ok": true, "ignored": "Tangent's own change" }));
    }
    let issue = &payload["issue"];
    if !issue["pull_request"].is_null() {
        return Ok(json!({ "ok": true, "ignored": "a pull request" }));
    }
    let Some(gh_id) = issue["id"].as_i64() else { return Ok(json!({ "ok": true, "ignored": "no issue" })) };
    let action = payload["action"].as_str().unwrap_or_default();
    let existing = store.with_conn(|c| Ok::<_, rusqlite::Error>(link_by_gh(c, &origin.domain, gh_id).filter(|l| live(c, l))))?;
    let msg = match (action, existing) {
        ("transferred", Some(link)) => transfer(store, origin, &link, payload),
        ("deleted", Some(link)) => {
            let now = crate::time::format_ts(store.now_ms());
            store.with_conn(|c| c.execute("UPDATE github_issue_links SET state = 'gone', error = 'The GitHub issue was deleted, so this issue no longer syncs.', error_at = ?2 WHERE issue_id = ?1", params![link.issue_id, now]))?;
            Ok("the GitHub issue was deleted".into())
        }
        ("opened", None) => {
            let Some(m) = store.with_conn(|c| Ok::<_, rusqlite::Error>(mapping_for_repo(c, &origin.domain, &repo_name(payload))))? else {
                return Ok(json!({ "ok": true, "ignored": "the repository isn't synced" }));
            };
            create_from_github(store, origin, &m, payload)
        }
        (_, Some(link)) if link.state != "gone" => update_from_github(store, &link, issue, &payload["sender"]),
        _ => return Ok(json!({ "ok": true, "ignored": "not a synced issue" })),
    };
    match msg {
        Ok(m) => Ok(json!({ "ok": true, "issue_sync": m })),
        Err(e) => Ok(json!({ "ok": false, "issue_sync": e })),
    }
}

fn attachment_link(store: &Store, issue_id: &str, host: &str, repo: &str, number: i64, url: &str, title: &str, state: &str) -> Option<String> {
    let link = crate::store::external_links::ExternalLink {
        issue_id: issue_id.to_string(),
        source: "github".into(),
        external_id: format!("{repo}#{number}"),
        url: url.to_string(),
        title: Some(title.chars().take(250).collect()),
        // The apps show the source and external id beside it ("GitHub #owner/name#41 · Open").
        subtitle: Some((if state == "closed" { "Closed" } else { "Open" }).to_string()),
        metadata: Some(json!({ "issue_sync": true, "host": host, "repo": repo, "number": number, "state": state })),
    };
    crate::store::external_links::upsert(store, GITHUB_USER_ID, Some(CLIENT_ID), &link).ok().map(|(id, _)| id)
}

const THREAD_BODY: &str = "Synced thread: replies here are posted to the GitHub issue, and its GitHub comments arrive here. Other comments on this issue stay in Tangent.";

/// The issue's synced thread, started now when it has none (or it was deleted).
fn ensure_thread(store: &Store, link_issue: &str) -> Option<String> {
    let current: Option<String> = store
        .with_conn(|c| c.query_row("SELECT l.thread_id FROM github_issue_links l JOIN comments c ON c.id = l.thread_id WHERE l.issue_id = ?1", [link_issue], |r| r.get(0)).optional())
        .ok()
        .flatten();
    if current.is_some() {
        return current;
    }
    let id = uuid::Uuid::new_v4().to_string();
    store.mutate_connector(GITHUB_USER_ID, CLIENT_ID, &[mutation("comments", &id, "create", json!({"issue_id": link_issue, "body": THREAD_BODY}))]).ok()?;
    let _ = store.with_conn(|c| c.execute("UPDATE github_issue_links SET thread_id = ?2 WHERE issue_id = ?1", params![link_issue, id]));
    Some(id)
}

fn set_created_as(store: &Store, entity: &'static crate::schema::Entity, id: &str, login: &str, avatar: Option<&str>) {
    let v = json!({ "name": login, "icon_url": avatar });
    let _ = store.write_internal(GITHUB_USER_ID, |tx, ctx| {
        tx.execute(&format!("UPDATE {} SET created_as = ?1 WHERE id = ?2", entity.name), params![v.to_string(), id])?;
        crate::store::record(tx, ctx, entity, id, None)
    });
}

fn create_from_github(store: &Store, origin: &Origin, m: &Mapping, payload: &Json) -> Result<String, String> {
    let issue = &payload["issue"];
    let gh_id = issue["id"].as_i64().unwrap_or_default();
    let number = issue["number"].as_i64().unwrap_or_default();
    let repo = repo_name(payload);
    let v = gh_values(issue);
    let installation = payload["installation"]["id"].as_i64();
    let login = issue["user"]["login"].as_str().unwrap_or_default().to_string();
    let id = uuid::Uuid::new_v4().to_string();
    let now = crate::time::format_ts(store.now_ms());
    let mut known = v.clone();
    known["parent"] = Json::Null;
    // The dispatcher can observe the issue as soon as mutate_connector commits,
    // before the attachment and thread have been created. Seed the comparison
    // with the incoming assignment so it cannot be mistaken for a local edit.
    let assignee = store.with_conn(|c| synced_assignee(c, &origin.domain, issue));
    known["tangent_assignee"] = json!(assignee);
    // Claim the link first so a second delivery doesn't create the issue twice.
    let claimed = store
        .with_conn(|c| {
            c.execute(
                "INSERT OR IGNORE INTO github_issue_links (issue_id, mapping_id, host, repo, number, gh_id, installation_id, synced_at, known) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![id, m.id, origin.domain, repo, number, gh_id, installation, now, known.to_string()],
            )
        })
        .map_err(|e| e.to_string())?;
    if claimed == 0 {
        return Ok(format!("{repo}#{number}: already linked"));
    }
    let (author, muts) = store.with_conn(|c| {
        let author = linked_person(c, &origin.domain, &issue["user"]);
        let names: Vec<String> = v["labels"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect();
        let (labels, creates) = label_ids_for(c, &m.team_id, &names);
        let priority = names.iter().find_map(|n| priority_of_label(n)).unwrap_or(0);
        let mut data = json!({ "team_id": m.team_id, "title": v["title"], "description": v["body"], "priority": priority, "label_ids": labels, "assignee_id": assignee });
        if let Some(s) = state_for(c, &m.team_id, None, &v) {
            data["state_id"] = json!(s);
        }
        let mut muts = creates;
        muts.push(mutation("issues", &id, "create", data));
        Ok::<_, rusqlite::Error>((author, muts))
    }).map_err(|e: rusqlite::Error| e.to_string())?;
    let actor = author.clone().unwrap_or_else(|| GITHUB_USER_ID.to_string());
    let _ = store.with_conn(|c| c.execute("INSERT OR IGNORE INTO github_issue_seen (id) VALUES (?1)", [&id]));
    let mut result = store.mutate_connector(&actor, CLIENT_ID, &muts);
    if let Err(e) = &result
        && author.is_some()
    {
        // The author may not be able to write in the team (a private team): file it as GitHub.
        tracing::debug!("GitHub issue sync: filing as the author failed ({}); filing as GitHub", e.message);
        result = store.mutate_connector(GITHUB_USER_ID, CLIENT_ID, &muts);
    }
    if let Err(e) = result {
        let _ = store.with_conn(|c| c.execute("DELETE FROM github_issue_links WHERE issue_id = ?1", [&id]));
        return Err(format!("{repo}#{number}: {}", e.message));
    }
    if author.is_none() && !login.is_empty() {
        set_created_as(store, &crate::schema::ISSUES, &id, &login, issue["user"]["avatar_url"].as_str());
    }
    let url = issue["html_url"].as_str().map(str::to_string).unwrap_or_else(|| issue_url(&web_url(store, &origin.domain), &repo, number));
    let att = attachment_link(store, &id, &origin.domain, &repo, number, &url, v["title"].as_str().unwrap_or_default(), v["state"].as_str().unwrap_or("open"));
    let _ = store.with_conn(|c| c.execute("UPDATE github_issue_links SET attachment_id = ?2 WHERE issue_id = ?1", params![id, att]));
    let _ = store.with_conn(|c| c.execute("UPDATE github_issue_links SET known = ?2 WHERE issue_id = ?1", params![id, with_assignee(c, &id, known.clone()).to_string()]));
    ensure_thread(store, &id);
    Ok(format!("{repo}#{number}: created {id}"))
}

/// GitHub's changes to a synced issue: only fields whose GitHub value differs from the last one
/// seen, and only when Tangent doesn't already hold that value.
fn update_from_github(store: &Store, link: &Link, issue: &Json, sender: &Json) -> Result<String, String> {
    let v = gh_values(issue);
    let changed = |k: &str| v[k] != link.known[k];
    let label = format!("{}#{}", link.repo, link.number.unwrap_or_default());
    let Some(row) = store.with_conn(|c| crate::store::read_row(c, &crate::schema::ISSUES, &link.issue_id)).ok().flatten() else {
        return Ok(format!("{label}: the issue is gone"));
    };
    let team = row["team_id"].as_str().unwrap_or_default().to_string();
    let mut data = Map::new();
    let mut creates = vec![];
    if changed("title") {
        data.insert("title".into(), v["title"].clone());
    }
    if changed("body") {
        let body = v["body"].as_str().unwrap_or_default();
        data.insert("description".into(), if body.is_empty() { Json::Null } else { json!(body) });
    }
    store
        .with_conn(|c| {
            if changed("state") || changed("state_reason") {
                if let Some(s) = state_for(c, &team, row["state_id"].as_str(), &v) {
                    data.insert("state_id".into(), json!(s));
                }
            }
            if changed("assignees") {
                let logins: Vec<&str> = v["assignees"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
                if logins.is_empty() {
                    data.insert("assignee_id".into(), Json::Null);
                } else if let Some(u) = synced_assignee(c, &link.host, issue) {
                    data.insert("assignee_id".into(), json!(u));
                }
            }
            if changed("labels") {
                let names: Vec<String> = v["labels"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect();
                let (ids, made) = label_ids_for(c, &team, &names);
                creates = made;
                data.insert("label_ids".into(), json!(ids));
                data.insert("priority".into(), json!(names.iter().find_map(|n| priority_of_label(n)).unwrap_or(0)));
            }
            Ok::<_, rusqlite::Error>(())
        })
        .map_err(|e| e.to_string())?;
    data.retain(|k, val| {
        let cur = &row[k.as_str()];
        if k == "label_ids" {
            let mut a: Vec<&str> = cur.as_array().into_iter().flatten().filter_map(Json::as_str).collect();
            let mut b: Vec<&str> = val.as_array().into_iter().flatten().filter_map(Json::as_str).collect();
            a.sort();
            b.sort();
            return a != b;
        }
        if k == "priority" {
            return cur.as_i64().unwrap_or(0) != val.as_i64().unwrap_or(0);
        }
        cur != val
    });
    let mut known = link.known.clone();
    for k in ["title", "body", "state", "state_reason", "assignees", "labels"] {
        known[k] = v[k].clone();
    }
    if data.is_empty() {
        set_known(store, &link.issue_id, &known);
        return Ok(format!("{label}: nothing changed"));
    }
    if data.contains_key("label_ids") {
        let used: Vec<&str> = data["label_ids"].as_array().into_iter().flatten().filter_map(Json::as_str).collect();
        creates.retain(|m| used.contains(&m.id.as_str()));
    } else {
        creates.clear();
    }
    let actor = store.with_conn(|c| Ok::<_, rusqlite::Error>(linked_person(c, &link.host, sender))).ok().flatten().unwrap_or_else(|| GITHUB_USER_ID.to_string());
    let fields: Vec<String> = data.keys().cloned().collect();
    let mut muts = creates;
    muts.push(mutation("issues", &link.issue_id, "update", Json::Object(data)));
    let mut result = store.mutate_connector(&actor, CLIENT_ID, &muts);
    if result.is_err() && actor != GITHUB_USER_ID {
        result = store.mutate_connector(GITHUB_USER_ID, CLIENT_ID, &muts);
    }
    let known = store.with_conn(|c| with_assignee(c, &link.issue_id, known));
    set_known(store, &link.issue_id, &known);
    match result {
        Ok(_) => {
            set_link_state(store, &link.issue_id, None);
            if let Some(n) = link.number {
                let url = issue["html_url"].as_str().map(str::to_string).unwrap_or_else(|| issue_url(&web_url(store, &link.host), &link.repo, n));
                attachment_link(store, &link.issue_id, &link.host, &link.repo, n, &url, v["title"].as_str().unwrap_or_default(), v["state"].as_str().unwrap_or("open"));
            }
            Ok(format!("{label}: updated {}", fields.join(",")))
        }
        Err(e) => {
            set_link_state(store, &link.issue_id, Some(&format!("A change from GitHub couldn't be applied: {}", e.message)));
            Err(e.message)
        }
    }
}

/// `issues` `transferred`: the link, its attachment and (when the new repository is mapped to
/// another team) the issue's team follow the issue to its new repository.
fn transfer(store: &Store, origin: &Origin, link: &Link, payload: &Json) -> Result<String, String> {
    let new_issue = &payload["changes"]["new_issue"];
    let new_repo = payload["changes"]["new_repository"]["full_name"].as_str().unwrap_or_default().to_string();
    let (Some(gh_id), Some(number)) = (new_issue["id"].as_i64(), new_issue["number"].as_i64()) else {
        return Err("the transfer names no new issue".into());
    };
    if new_repo.is_empty() {
        return Err("the transfer names no new repository".into());
    }
    let (mapping, installation) = store
        .with_conn(|c| Ok::<_, rusqlite::Error>((mapping_for_repo(c, &origin.domain, &new_repo), crate::github_app::installation_for_repo(c, &origin.domain, &new_repo).ok().flatten())))
        .map_err(|e| e.to_string())?;
    store
        .with_conn(|c| {
            c.execute(
                "UPDATE github_issue_links SET repo = ?2, number = ?3, gh_id = ?4, mapping_id = COALESCE(?5, mapping_id), installation_id = COALESCE(?6, installation_id) WHERE issue_id = ?1",
                params![link.issue_id, new_repo, number, gh_id, mapping.as_ref().map(|m| m.id.clone()), installation],
            )
        })
        .map_err(|e| e.to_string())?;
    let url = new_issue["html_url"].as_str().map(str::to_string).unwrap_or_else(|| issue_url(&web_url(store, &origin.domain), &new_repo, number));
    let state = new_issue["state"].as_str().unwrap_or("open");
    let mut muts = vec![];
    if let Some(att) = &link.attachment_id {
        muts.push(mutation(
            "attachments",
            att,
            "update",
            json!({
                "url": url, "external_id": format!("{new_repo}#{number}"),
                "subtitle": if state == "closed" { "Closed" } else { "Open" },
                "metadata": { "issue_sync": true, "host": origin.domain, "repo": new_repo, "number": number, "state": state },
            }),
        ));
    }
    let team_now: Option<String> = store.with_conn(|c| c.query_row("SELECT team_id FROM issues WHERE id = ?1", [&link.issue_id], |r| r.get(0)).optional()).ok().flatten();
    let mut moved = false;
    if let Some(m) = &mapping
        && team_now.as_deref() != Some(m.team_id.as_str())
    {
        muts.push(mutation("issues", &link.issue_id, "update", json!({"team_id": m.team_id})));
        moved = true;
    }
    if !muts.is_empty() {
        store.mutate_connector(GITHUB_USER_ID, CLIENT_ID, &muts).map_err(|e| e.message)?;
    }
    set_link_state(store, &link.issue_id, None);
    Ok(format!("moved to {new_repo}#{number}{}", if moved { " and its team" } else { "" }))
}

/// `issue_comment` on a synced issue: its comments arrive in the synced thread.
pub fn on_comment(store: &Store, origin: &Origin, payload: &Json) -> anyhow::Result<Json> {
    if origin.is_server() || from_our_app(store, origin, payload) {
        return Ok(json!({ "ok": true, "ignored": "not synced here" }));
    }
    let Some(gh_issue) = payload["issue"]["id"].as_i64() else { return Ok(json!({ "ok": true, "ignored": "no issue" })) };
    let Some(link) = store.with_conn(|c| Ok::<_, rusqlite::Error>(link_by_gh(c, &origin.domain, gh_issue).filter(|l| live(c, l))))?.filter(|l| l.state != "gone") else {
        return Ok(json!({ "ok": true, "ignored": "not a synced issue" }));
    };
    let comment = &payload["comment"];
    let gh_comment = comment["id"].as_i64().unwrap_or_default();
    let body = comment["body"].as_str().unwrap_or_default().to_string();
    let mine: Option<(String, Option<String>)> = store.with_conn(|c| c.query_row("SELECT comment_id, body_hash FROM github_issue_comments WHERE gh_comment_id = ?1", [gh_comment], |r| Ok((r.get(0)?, r.get(1)?))).optional())?;
    let action = payload["action"].as_str().unwrap_or_default();
    let out = match (action, mine) {
        ("created", None) => {
            let Some(thread) = ensure_thread(store, &link.issue_id) else { return Ok(json!({ "ok": false, "issue_sync": "no synced thread" })) };
            let login = comment["user"]["login"].as_str().unwrap_or_default().to_string();
            let author = store.with_conn(|c| Ok::<_, rusqlite::Error>(linked_person(c, &link.host, &comment["user"])))?;
            let id = uuid::Uuid::new_v4().to_string();
            store.with_conn(|c| c.execute("INSERT OR IGNORE INTO github_issue_comments (comment_id, issue_id, gh_comment_id, body_hash, origin) VALUES (?1, ?2, ?3, ?4, 'github')", params![id, link.issue_id, gh_comment, hash(&body)]))?;
            let m = [mutation("comments", &id, "create", json!({"issue_id": link.issue_id, "parent_id": thread, "body": body}))];
            let mut r = store.mutate_connector(author.as_deref().unwrap_or(GITHUB_USER_ID), CLIENT_ID, &m);
            if r.is_err() && author.is_some() {
                r = store.mutate_connector(GITHUB_USER_ID, CLIENT_ID, &m);
            }
            match r {
                Ok(_) => {
                    if author.is_none() {
                        set_created_as(store, &crate::schema::COMMENTS, &id, &login, comment["user"]["avatar_url"].as_str());
                    }
                    format!("comment {gh_comment} arrived")
                }
                Err(e) => {
                    store.with_conn(|c| c.execute("DELETE FROM github_issue_comments WHERE comment_id = ?1", [&id]))?;
                    set_link_state(store, &link.issue_id, Some(&format!("A GitHub comment couldn't be added: {}", e.message)));
                    e.message
                }
            }
        }
        ("edited", Some((id, h))) if h.as_deref() != Some(hash(&body).as_str()) => {
            store.with_conn(|c| c.execute("UPDATE github_issue_comments SET body_hash = ?2 WHERE comment_id = ?1", params![id, hash(&body)]))?;
            // Applied as the comment's author: a matched person's comment is theirs, and only its
            // author may change it.
            let author = comment_author(store, &id);
            let _ = store.mutate_connector(&author, CLIENT_ID, &[mutation("comments", &id, "update", json!({"body": body}))]);
            format!("comment {gh_comment} edited")
        }
        ("deleted", Some((id, _))) => {
            store.with_conn(|c| c.execute("DELETE FROM github_issue_comments WHERE comment_id = ?1", [&id]))?;
            let author = comment_author(store, &id);
            let _ = store.mutate_connector(&author, CLIENT_ID, &[mutation("comments", &id, "delete", json!({}))]);
            format!("comment {gh_comment} deleted")
        }
        _ => "nothing to do".into(),
    };
    Ok(json!({ "ok": true, "issue_sync": out }))
}

/// Who wrote a synced comment in Tangent: the matched person, or the GitHub stand-in.
fn comment_author(store: &Store, comment_id: &str) -> String {
    store
        .with_conn(|c| c.query_row("SELECT user_id FROM comments WHERE id = ?1", [comment_id], |r| r.get::<_, String>(0)).optional())
        .ok()
        .flatten()
        .unwrap_or_else(|| GITHUB_USER_ID.to_string())
}

/// `sub_issues`: GitHub's sub-issue tree, between synced issues, becomes the Tangent one.
pub fn on_sub_issues(store: &Store, origin: &Origin, payload: &Json) -> anyhow::Result<Json> {
    if origin.is_server() || from_our_app(store, origin, payload) {
        return Ok(json!({ "ok": true, "ignored": "not synced here" }));
    }
    let (Some(parent_gh), Some(child_gh)) = (payload["parent_issue"]["id"].as_i64(), payload["sub_issue"]["id"].as_i64()) else {
        return Ok(json!({ "ok": true, "ignored": "no issues" }));
    };
    let added = matches!(payload["action"].as_str(), Some("sub_issue_added" | "parent_issue_added"));
    let (child, parent) = store.with_conn(|c| Ok::<_, rusqlite::Error>((link_by_gh(c, &origin.domain, child_gh).filter(|l| live(c, l)), link_by_gh(c, &origin.domain, parent_gh).filter(|l| live(c, l)))))?;
    let Some(child) = child else { return Ok(json!({ "ok": true, "ignored": "the sub-issue isn't synced" })) };
    let current: Option<String> = store.with_conn(|c| c.query_row("SELECT parent_id FROM issues WHERE id = ?1", [&child.issue_id], |r| r.get(0)).optional())?.flatten();
    let mut known = child.known.clone();
    let target = match (&parent, added) {
        (Some(p), true) => {
            known["parent"] = json!(parent_gh);
            Some(Some(p.issue_id.clone()))
        }
        (Some(p), false) if current.as_deref() == Some(p.issue_id.as_str()) => {
            known["parent"] = Json::Null;
            Some(None)
        }
        (None, true) => {
            known["parent"] = json!(parent_gh);
            None
        }
        _ => {
            known["parent"] = Json::Null;
            None
        }
    };
    set_known(store, &child.issue_id, &known);
    let out = match target {
        Some(t) if t != current => match store.mutate_connector(GITHUB_USER_ID, CLIENT_ID, &[mutation("issues", &child.issue_id, "update", json!({"parent_id": t}))]) {
            Ok(_) => "parent changed".to_string(),
            Err(e) => {
                set_link_state(store, &child.issue_id, Some(&format!("GitHub's sub-issue change couldn't be applied: {}", e.message)));
                e.message
            }
        },
        _ => "nothing to do".into(),
    };
    Ok(json!({ "ok": true, "issue_sync": out }))
}

// ---- the thread guard ------------------------------------------------------------------------------

/// Called for every write: a reply in a synced thread posts to GitHub with its author's name, so
/// it needs the author's connected GitHub account. A comment that came from GitHub belongs to
/// GitHub: only GitHub's own edits and deletes reach it, so Tangent never rewrites
/// or deletes someone's GitHub comment through the app's bot.
pub(crate) fn guard_write(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &crate::schema::Entity, data: &Map<String, Json>) -> Result<(), MutationError> {
    if entity.name != "comments" || ctx.connector.is_some() {
        return Ok(());
    }
    if m.kind == "delete" || (m.kind == "update" && ["body", "parent_id", "issue_id"].iter().any(|k| data.contains_key(*k))) {
        let from_github = tx.query_row("SELECT 1 FROM github_issue_comments WHERE comment_id = ?1 AND origin = 'github'", [&m.id], |_| Ok(())).optional().ok().flatten().is_some();
        if from_github {
            return Err(MutationError { mutation_id: m.mutation_id.clone(), message: "This comment came from GitHub, so it can only be edited or deleted on GitHub.".into() });
        }
        return Ok(());
    }
    if m.kind != "create" {
        return Ok(());
    }
    let Some(parent) = data.get("parent_id").and_then(Json::as_str) else { return Ok(()) };
    let synced: bool = tx.query_row("SELECT 1 FROM github_issue_links WHERE thread_id = ?1 AND state != 'gone'", [parent], |_| Ok(())).optional().ok().flatten().is_some();
    if !synced || !is_person(tx, ctx.actor_id) || login_for_user(tx, ctx.actor_id).is_some() {
        return Ok(());
    }
    Err(MutationError { mutation_id: m.mutation_id.clone(), message: "Connect your GitHub account (Settings › Preferences › Connected accounts) to reply in a thread that syncs with GitHub.".into() })
}

// ---- outbound: Tangent -> GitHub ------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Work {
    PushIssue(String),
    CreateIssue { issue: String, mapping: String },
    PostComment { comment: String, issue: String },
    EditComment { comment: String, issue: String },
    DeleteComment { issue: String, gh_comment: i64 },
}

/// Where the poster starts: the end of the op log on first start (everything existing counts as
/// seen, so nothing is created on GitHub for it).
pub fn start(store: &Store) -> i64 {
    store.with_conn(|c| match crate::compat::db::meta_get(c, META_KEY).ok().flatten().and_then(|s| s.parse().ok()) {
        Some(s) => s,
        None => {
            let _ = c.execute_batch(
                "INSERT OR IGNORE INTO github_issue_seen (id) SELECT id FROM issues;
                 INSERT OR IGNORE INTO github_issue_seen (id) SELECT 'comment:' || id FROM comments;",
            );
            let end: i64 = c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0)).unwrap_or(0);
            let _ = crate::compat::db::meta_set(c, META_KEY, &end.to_string());
            end
        }
    })
}

/// What one op calls for.
pub fn plan(c: &Connection, op: &Op) -> Option<Work> {
    let ours = op.client_id.as_deref() == Some(CLIENT_ID);
    match (op.entity.as_str(), op.kind.as_str()) {
        // Removing the GitHub attachment stops the sync (GIT-38).
        ("attachments", "delete") => {
            if let Some(link) = link_by_attachment(c, &op.id) {
                let _ = c.execute("DELETE FROM github_issue_links WHERE issue_id = ?1", [&link.issue_id]);
                let _ = c.execute("DELETE FROM github_issue_comments WHERE issue_id = ?1", [&link.issue_id]);
            }
            None
        }
        ("issues", "upsert") => {
            let row = op.data.as_ref()?;
            let first = c.execute("INSERT OR IGNORE INTO github_issue_seen (id) VALUES (?1)", [&op.id]).map(|n| n == 1).unwrap_or(false);
            if ours {
                return None;
            }
            if let Some(l) = link_by_issue(c, &op.id) {
                return (l.gh_id.is_some() && l.state != "gone" && live(c, &l)).then(|| Work::PushIssue(op.id.clone()));
            }
            // Created directly in a two-way team (not moved in, not from before the poster ran).
            let fresh = row["created_at"].as_str() == Some(op.created_at.as_str());
            if first && fresh && row["trashed_at"].is_null() {
                // Queued with the cursor, so a failed (or interrupted) create is tried again.
                let m = two_way_for_team(c, row["team_id"].as_str()?)?;
                let queued = c
                    .execute(
                        "INSERT OR IGNORE INTO github_issue_links (issue_id, mapping_id, host, repo, state, synced_at, retry_at) VALUES (?1, ?2, ?3, ?4, 'creating', ?5, ?5)",
                        params![op.id, m.id, m.host, m.repo, op.created_at],
                    )
                    .unwrap_or(0);
                return (queued == 1).then(|| Work::CreateIssue { issue: op.id.clone(), mapping: m.id });
            }
            None
        }
        ("comments", "upsert") => {
            let row = op.data.as_ref()?;
            let first = c.execute("INSERT OR IGNORE INTO github_issue_seen (id) VALUES (?1)", [format!("comment:{}", op.id)]).map(|n| n == 1).unwrap_or(false);
            if ours {
                return None;
            }
            let link = link_by_thread(c, row["parent_id"].as_str()?)?;
            if link.gh_id.is_none() || link.state == "gone" || !live(c, &link) {
                return None;
            }
            let mapped: Option<(Option<i64>, Option<String>, Option<String>)> =
                c.query_row("SELECT gh_comment_id, body_hash, origin FROM github_issue_comments WHERE comment_id = ?1", [&op.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().ok().flatten();
            match mapped {
                // Queued with the cursor; a reply still waiting to be posted goes with its latest text.
                None if first => {
                    let queued = c
                        .execute("INSERT OR IGNORE INTO github_issue_comments (comment_id, issue_id, origin, retry_at) VALUES (?1, ?2, 'tangent', ?3)", params![op.id, link.issue_id, op.created_at])
                        .unwrap_or(0);
                    (queued == 1).then(|| Work::PostComment { comment: op.id.clone(), issue: link.issue_id })
                }
                Some((Some(_), h, origin)) if origin.as_deref() != Some("github") && h.as_deref() != Some(hash(row["body"].as_str().unwrap_or_default()).as_str()) => {
                    Some(Work::EditComment { comment: op.id.clone(), issue: link.issue_id })
                }
                _ => None,
            }
        }
        ("comments", "delete") => {
            let (issue, gh, origin): (String, Option<i64>, Option<String>) =
                c.query_row("SELECT issue_id, gh_comment_id, origin FROM github_issue_comments WHERE comment_id = ?1", [&op.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().ok().flatten()?;
            let _ = c.execute("DELETE FROM github_issue_comments WHERE comment_id = ?1", [&op.id]);
            if ours || origin.as_deref() == Some("github") {
                return None;
            }
            gh.map(|g| Work::DeleteComment { issue, gh_comment: g })
        }
        _ => None,
    }
}

/// Send everything planned since the last run, then the creates and replies due for another
/// try. Returns how many GitHub writes succeeded.
///
/// The cursor moves before the work runs, so creates and thread replies are queued in their
/// own rows as they are planned (`retry_at`): one that fails, or is cut short, stays queued and
/// is tried again after a backoff (`backoff_ms`), up to `MAX_ATTEMPTS` times. A row is claimed
/// before it is sent, and a success records GitHub's id, so nothing is posted twice.
pub async fn dispatch_pending(store: &Store) -> usize {
    let mut last = start(store);
    let mut sent = 0;
    loop {
        let Ok(batch) = store.ops_since(last, 500) else { break };
        let Some(end) = batch.last().map(|o| o.seq) else { break };
        let mut work: Vec<Work> = vec![];
        store.with_conn(|c| {
            for op in &batch {
                if let Some(w) = plan(c, op)
                    && !work.contains(&w)
                {
                    work.push(w);
                }
            }
        });
        last = end;
        let _ = store.with_conn(|c| crate::compat::db::meta_set(c, META_KEY, &last.to_string()));
        for w in work {
            sent += run(store, &w).await;
        }
    }
    sent + run_due(store).await
}

/// How many times a create or reply is tried before Tangent stops (and says so on the banner).
pub const MAX_ATTEMPTS: i64 = 6;

/// The wait after the `attempts`-th failure: one minute, doubling, at most an hour.
pub fn backoff_ms(attempts: i64) -> i64 {
    (60_000_i64 << (attempts - 1).clamp(0, 10)).min(3_600_000)
}

/// Queued creates and replies whose time has come, oldest first.
async fn run_due(store: &Store) -> usize {
    let now = crate::time::format_ts(store.now_ms());
    let (creates, replies): (Vec<String>, Vec<(String, String)>) = store.with_conn(|c| {
        let creates = c
            .prepare("SELECT issue_id FROM github_issue_links WHERE gh_id IS NULL AND retry_at IS NOT NULL AND retry_at <= ?1 ORDER BY retry_at, rowid")
            .and_then(|mut q| q.query_map([&now], |r| r.get(0))?.collect())
            .unwrap_or_default();
        let replies = c
            .prepare("SELECT comment_id, issue_id FROM github_issue_comments WHERE gh_comment_id IS NULL AND retry_at IS NOT NULL AND retry_at <= ?1 ORDER BY retry_at, rowid")
            .and_then(|mut q| q.query_map([&now], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .unwrap_or_default();
        (creates, replies)
    });
    let mut sent = 0;
    for id in creates {
        sent += create_on_github(store, &id).await;
    }
    for (comment, issue) in replies {
        sent += post_comment(store, &comment, &issue).await;
    }
    sent
}

/// A queued create or reply failed: try again after the backoff, or stop after `MAX_ATTEMPTS`
/// (or at once when trying again could post twice). Returns what the banner adds.
fn reschedule(store: &Store, table: &str, key: &str, id: &str, again: bool) -> String {
    let now = store.now_ms();
    store.with_conn(|c| {
        let attempts: i64 = c.query_row(&format!("UPDATE {table} SET attempts = attempts + 1, retry_at = NULL WHERE {key} = ?1 RETURNING attempts"), [id], |r| r.get(0)).unwrap_or(MAX_ATTEMPTS);
        if again && attempts < MAX_ATTEMPTS {
            let wait = backoff_ms(attempts);
            let _ = c.execute(&format!("UPDATE {table} SET retry_at = ?2 WHERE {key} = ?1"), params![id, crate::time::format_ts(now + wait)]);
            let minutes = wait / 60_000;
            format!("Tangent tries again in {minutes} minute{}.", if minutes == 1 { "" } else { "s" })
        } else {
            format!("Tangent stopped trying after {attempts} attempt{}.", if attempts == 1 { "" } else { "s" })
        }
    })
}

pub fn spawn(store: Arc<Store>) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    start(&store);
    tokio::spawn(async move {
        loop {
            dispatch_pending(&store).await;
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

/// The app host and installation a link's repository is reached through.
fn target(store: &Store, host: &str, repo: &str, installation: Option<i64>) -> Result<(Host, i64), String> {
    let h = crate::github_app::host_by_domain(store, host).map_err(|e| e.to_string())?.ok_or_else(|| format!("no GitHub App is registered for {host}"))?;
    if h.is_server() {
        return Err("GitHub Enterprise Server has no issue sync".into());
    }
    let inst = match installation {
        Some(i) => i,
        None => store.with_conn(|c| crate::github_app::installation_for_repo(c, host, repo)).map_err(|e| e.to_string())?.ok_or_else(|| format!("the GitHub App isn't installed on {repo}"))?,
    };
    Ok((h, inst))
}

/// GitHub's refusal as one readable line.
fn refusal(e: &str) -> String {
    let e = e.split_once("attempt(s): ").map_or(e, |(_, rest)| rest);
    let msg = serde_json::from_str::<Json>(e).ok().and_then(|v| v["message"].as_str().map(str::to_string)).unwrap_or_else(|| e.chars().take(200).collect());
    format!("GitHub refused the last change: {msg}")
}

async fn run(store: &Store, w: &Work) -> usize {
    match w {
        Work::PushIssue(id) => push_issue(store, id).await,
        Work::CreateIssue { issue, .. } => create_on_github(store, issue).await,
        Work::PostComment { comment, issue } => post_comment(store, comment, issue).await,
        Work::EditComment { comment, issue } => edit_comment(store, comment, issue).await,
        Work::DeleteComment { issue, gh_comment } => {
            let Some(link) = store.with_conn(|c| Ok::<_, rusqlite::Error>(link_by_issue(c, issue))).ok().flatten() else { return 0 };
            let Ok((h, inst)) = target(store, &link.host, &link.repo, link.installation_id) else { return 0 };
            match crate::github_app::call(store, &h, inst, reqwest::Method::DELETE, &format!("/repos/{}/issues/comments/{gh_comment}", link.repo), ACCEPT, None).await {
                Ok(_) => 1,
                Err(e) => {
                    set_link_state(store, issue, Some(&refusal(&e)));
                    0
                }
            }
        }
    }
}

/// The GitHub issue a synced parent is (repo, number, id), when it is on the same host.
fn parent_target(c: &Connection, row: &Json, host: &str) -> Option<(String, i64, i64)> {
    let p = link_by_issue(c, row["parent_id"].as_str()?)?;
    if !p.host.eq_ignore_ascii_case(host) || p.state == "gone" {
        return None;
    }
    Some((p.repo, p.number?, p.gh_id?))
}

/// Tangent's edits to a synced issue: the fields that differ from the GitHub values last seen,
/// then the sub-issue parent.
async fn push_issue(store: &Store, id: &str) -> usize {
    let Some((link, row, want, parent)) = store
        .with_conn(|c| {
            let link = link_by_issue(c, id)?;
            let row = crate::store::read_row(c, &crate::schema::ISSUES, id).ok().flatten()?;
            let want = tangent_values(c, &row);
            let parent = parent_target(c, &row, &link.host);
            Some((link, row, want, parent))
        })
    else {
        return 0;
    };
    let (Some(number), Some(gh_id)) = (link.number, link.gh_id) else { return 0 };
    let (h, inst) = match target(store, &link.host, &link.repo, link.installation_id) {
        Ok(t) => t,
        Err(e) => {
            set_link_state(store, id, Some(&e));
            return 0;
        }
    };
    let mut known = link.known.clone();
    let mut patch = Map::new();
    for k in ["title", "body"] {
        if want[k] != known[k] {
            patch.insert(k.into(), want[k].clone());
        }
    }
    if !same_list(&want["labels"], &known["labels"]) {
        patch.insert("labels".into(), want["labels"].clone());
    }
    // The assignee only when it changed in Tangent, and only to someone with a GitHub account.
    let assignee_now = row["assignee_id"].clone();
    if assignee_now != known["tangent_assignee"] && !want["assignees"].is_null() && !same_list(&want["assignees"], &known["assignees"]) {
        patch.insert("assignees".into(), want["assignees"].clone());
    }
    known["tangent_assignee"] = assignee_now;
    if want["state"] != known["state"] || (want["state"] == "closed" && want["state_reason"] != known["state_reason"]) {
        patch.insert("state".into(), want["state"].clone());
        patch.insert("state_reason".into(), if want["state"] == "closed" { want["state_reason"].clone() } else { json!("reopened") });
    }
    let mut sent = 0;
    if patch.is_empty() {
        set_known(store, id, &known);
    } else {
        let path = format!("/repos/{}/issues/{number}", link.repo);
        match crate::github_app::call(store, &h, inst, reqwest::Method::PATCH, &path, ACCEPT, Some(Json::Object(patch.clone()))).await {
            Ok(_) => {
                for (k, v) in &patch {
                    known[k.as_str()] = if k == "state_reason" && want["state"] == "open" { json!("") } else { v.clone() };
                }
                set_known(store, id, &known);
                set_link_state(store, id, None);
                let url = issue_url(&h.web_url, &link.repo, number);
                attachment_link(store, id, &link.host, &link.repo, number, &url, want["title"].as_str().unwrap_or_default(), want["state"].as_str().unwrap_or("open"));
                sent += 1;
            }
            Err(e) => {
                set_link_state(store, id, Some(&refusal(&e)));
                return sent;
            }
        }
    }
    // The sub-issue tree (GIT-37).
    let want_parent = parent.as_ref().map(|p| p.2);
    let known_parent = known["parent"].as_i64();
    if want_parent != known_parent {
        let res = match (&parent, known_parent) {
            (Some((repo, pnum, _)), _) => {
                crate::github_app::call(store, &h, inst, reqwest::Method::POST, &format!("/repos/{repo}/issues/{pnum}/sub_issues"), ACCEPT, Some(json!({"sub_issue_id": gh_id, "replace_parent": true}))).await.map(|_| ())
            }
            (None, Some(old)) => match store.with_conn(|c| Ok::<_, rusqlite::Error>(link_by_gh(c, &link.host, old))).ok().flatten() {
                Some(op) if op.number.is_some() => crate::github_app::call(store, &h, inst, reqwest::Method::DELETE, &format!("/repos/{}/issues/{}/sub_issue", op.repo, op.number.unwrap_or_default()), ACCEPT, Some(json!({"sub_issue_id": gh_id})))
                    .await
                    .map(|_| ()),
                _ => Ok(()),
            },
            (None, None) => Ok(()),
        };
        match res {
            Ok(()) => {
                known["parent"] = want_parent.map(|p| json!(p)).unwrap_or(Json::Null);
                set_known(store, id, &known);
                set_link_state(store, id, None);
                sent += 1;
            }
            Err(e) => {
                set_link_state(store, id, Some(&refusal(&e)));
                return sent;
            }
        }
    } else if patch.is_empty() && link.state == "error" {
        // Nothing to send: Tangent and GitHub agree again, so the last refusal no longer applies.
        set_link_state(store, id, None);
    }
    sent
}

/// A new issue in a two-way team: created in its repository, linked, attached and given its
/// synced thread (GIT-36). `plan` queued it; this claims it (so it is sent once), and a failure
/// leaves it queued for another try (`reschedule`).
async fn create_on_github(store: &Store, id: &str) -> usize {
    let now = crate::time::format_ts(store.now_ms());
    let claimed = store
        .with_conn(|c| c.execute("UPDATE github_issue_links SET retry_at = NULL, state = 'creating' WHERE issue_id = ?1 AND gh_id IS NULL AND retry_at IS NOT NULL AND retry_at <= ?2", params![id, now]))
        .unwrap_or(0);
    if claimed == 0 {
        return 0;
    }
    // The issue as it is now, and its team's two-way repository now: a trashed issue, or one
    // whose team no longer creates on GitHub, is dropped from the queue.
    let found = store.with_conn(|c| {
        let row = crate::store::read_row(c, &crate::schema::ISSUES, id).ok().flatten().filter(|r| r["trashed_at"].is_null())?;
        let m = two_way_for_team(c, row["team_id"].as_str()?)?;
        let want = tangent_values(c, &row);
        let _ = c.execute("UPDATE github_issue_links SET mapping_id = ?2, host = ?3, repo = ?4 WHERE issue_id = ?1", params![id, m.id, m.host, m.repo]);
        Some((m, row, want))
    });
    let Some((m, row, want)) = found else {
        let _ = store.with_conn(|c| c.execute("DELETE FROM github_issue_links WHERE issue_id = ?1 AND gh_id IS NULL", [id]));
        return 0;
    };
    let failed = |msg: String, again: bool| {
        let next = reschedule(store, "github_issue_links", "issue_id", id, again);
        set_link_state(store, id, Some(&format!("{msg} {next}")));
    };
    let (h, inst) = match target(store, &m.host, &m.repo, None) {
        Ok(t) => t,
        Err(e) => {
            failed(format!("The issue couldn't be created on GitHub: {e}."), true);
            return 0;
        }
    };
    let mut body = json!({ "title": want["title"], "body": want["body"], "labels": want["labels"] });
    if want["assignees"].is_array() {
        body["assignees"] = want["assignees"].clone();
    }
    let created = match crate::github_app::call(store, &h, inst, reqwest::Method::POST, &format!("/repos/{}/issues", m.repo), ACCEPT, Some(body)).await {
        Ok(text) => serde_json::from_str::<Json>(&text).unwrap_or(Json::Null),
        Err(e) => {
            failed(format!("The issue couldn't be created on GitHub. {}", refusal(&e)), true);
            return 0;
        }
    };
    let (Some(number), Some(gh_id)) = (created["number"].as_i64(), created["id"].as_i64()) else {
        // GitHub may have created it: trying again could make a second copy.
        failed("GitHub answered without an issue number.".into(), false);
        return 0;
    };
    let mut known = want.clone();
    known["parent"] = Json::Null;
    if !known["assignees"].is_array() {
        known["assignees"] = json!([]);
    }
    known["tangent_assignee"] = row["assignee_id"].clone();
    let _ = store.with_conn(|c| c.execute("UPDATE github_issue_links SET number = ?2, gh_id = ?3, installation_id = ?4, known = ?5 WHERE issue_id = ?1", params![id, number, gh_id, inst, known.to_string()]));
    // GitHub opens every new issue: close it now when Tangent already has it done or canceled.
    let url = created["html_url"].as_str().map(str::to_string).unwrap_or_else(|| issue_url(&h.web_url, &m.repo, number));
    if want["state"] == "closed" {
        let mut k = known.clone();
        k["state"] = json!("open");
        k["state_reason"] = json!("");
        set_known(store, id, &k);
    }
    let att = attachment_link(store, id, &m.host, &m.repo, number, &url, want["title"].as_str().unwrap_or_default(), "open");
    let _ = store.with_conn(|c| c.execute("UPDATE github_issue_links SET attachment_id = ?2 WHERE issue_id = ?1", params![id, att]));
    ensure_thread(store, id);
    set_link_state(store, id, None);
    1 + push_issue(store, id).await
}

/// A thread reply as GitHub shows it: signed with the author's name. An `@` in the name gets a
/// zero-width joiner after it, so a display name like "Ops @octocat" never pings anyone.
fn comment_body(c: &Connection, comment: &Json) -> String {
    let user = comment["user_id"].as_str().unwrap_or_default();
    let name: String = c.query_row("SELECT name FROM users WHERE id = ?1", [user], |r| r.get(0)).unwrap_or_else(|_| "Someone".into());
    let name = name.replace('@', "@\u{200d}");
    format!("**{name}** {FROM_TANGENT}\n\n{}", comment["body"].as_str().unwrap_or_default())
}

/// A thread reply posted to GitHub. `plan` queued it; this claims it (so it is posted once) and
/// posts its text as it is now. A failure leaves it queued for another try (`reschedule`).
async fn post_comment(store: &Store, comment: &str, issue: &str) -> usize {
    let now = crate::time::format_ts(store.now_ms());
    let claimed = store
        .with_conn(|c| c.execute("UPDATE github_issue_comments SET retry_at = NULL WHERE comment_id = ?1 AND gh_comment_id IS NULL AND retry_at IS NOT NULL AND retry_at <= ?2", params![comment, now]))
        .unwrap_or(0);
    if claimed == 0 {
        return 0;
    }
    let found = store.with_conn(|c| {
        let link = link_by_issue(c, issue)?;
        let number = link.number?;
        let row = crate::store::read_row(c, &crate::schema::COMMENTS, comment).ok().flatten()?;
        let body = comment_body(c, &row);
        Some((link, number, row, body))
    });
    // The reply, or the issue's sync, is gone: nothing to post.
    let Some((link, number, row, body)) = found else {
        let _ = store.with_conn(|c| c.execute("DELETE FROM github_issue_comments WHERE comment_id = ?1 AND gh_comment_id IS NULL", [comment]));
        return 0;
    };
    let failed = |msg: String, again: bool| {
        let next = reschedule(store, "github_issue_comments", "comment_id", comment, again);
        set_link_state(store, issue, Some(&format!("{msg} {next}")));
    };
    let (host, inst) = match target(store, &link.host, &link.repo, link.installation_id) {
        Ok(t) => t,
        Err(e) => {
            failed(format!("A reply couldn't be posted to GitHub: {e}."), true);
            return 0;
        }
    };
    match crate::github_app::call(store, &host, inst, reqwest::Method::POST, &format!("/repos/{}/issues/{number}/comments", link.repo), ACCEPT, Some(json!({"body": body}))).await {
        Ok(text) => {
            let gh = serde_json::from_str::<Json>(&text).ok().and_then(|v| v["id"].as_i64());
            let h = hash(row["body"].as_str().unwrap_or_default());
            let _ = store.with_conn(|c| c.execute("UPDATE github_issue_comments SET gh_comment_id = ?2, body_hash = ?3 WHERE comment_id = ?1", params![comment, gh, h]));
            set_link_state(store, issue, None);
            1
        }
        Err(e) => {
            failed(format!("A reply couldn't be posted to GitHub. {}", refusal(&e)), true);
            0
        }
    }
}

async fn edit_comment(store: &Store, comment: &str, issue: &str) -> usize {
    let Some((link, row, body, gh)) = store.with_conn(|c| {
        let link = link_by_issue(c, issue)?;
        let row = crate::store::read_row(c, &crate::schema::COMMENTS, comment).ok().flatten()?;
        let gh: i64 = c.query_row("SELECT gh_comment_id FROM github_issue_comments WHERE comment_id = ?1", [comment], |r| r.get::<_, Option<i64>>(0)).ok().flatten()?;
        let body = comment_body(c, &row);
        Some((link, row, body, gh))
    }) else {
        return 0;
    };
    let Ok((host, inst)) = target(store, &link.host, &link.repo, link.installation_id) else { return 0 };
    match crate::github_app::call(store, &host, inst, reqwest::Method::PATCH, &format!("/repos/{}/issues/comments/{gh}", link.repo), ACCEPT, Some(json!({"body": body}))).await {
        Ok(_) => {
            let _ = store.with_conn(|c| c.execute("UPDATE github_issue_comments SET body_hash = ?2 WHERE comment_id = ?1", params![comment, hash(row["body"].as_str().unwrap_or_default())]));
            1
        }
        Err(e) => {
            set_link_state(store, issue, Some(&refusal(&e)));
            0
        }
    }
}

// ---- HTTP ---------------------------------------------------------------------------------------------

pub fn routes() -> Router<CompatState> {
    Router::new()
        .route("/api/github/issue-sync", get(overview))
        .route("/api/github/issue-sync/mappings", post(add_mapping))
        .route("/api/github/issue-sync/mappings/{id}", put(change_mapping).delete(remove_mapping))
        .route("/api/github/issue-sync/issues/{id}", get(item_status))
}

fn member(store: &Store, headers: &HeaderMap) -> Result<(String, bool), Response> {
    let user = crate::auth::signed_in(store, headers)?;
    let role = store.with_conn(|c| crate::auth::role_of(c, &user)).map_err(internal)?;
    match role.as_deref() {
        None | Some("guest") => Err(error(StatusCode::FORBIDDEN, "guests can't use GitHub issue sync")),
        Some(_) => {
            let manage = store.with_conn(|c| crate::members::allowed(c, "manage_integrations", &user)).unwrap_or(false);
            Ok((user, manage))
        }
    }
}

fn audit(st: &CompatState, headers: &HeaderMap, user: &str, data: Json) {
    let origin = crate::audit::Origin::from_headers(headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, "integration.github_issue_sync_changed", Some(user), None, data));
}

/// Installed repositories issue sync can use (not on GitHub Enterprise Server).
fn installed_repos(store: &Store) -> Vec<Json> {
    let server: Vec<String> = crate::github_app::hosts(store).unwrap_or_default().into_iter().filter(|h| h.is_server()).map(|h| h.domain).collect();
    let rows: Vec<(String, Option<String>)> = store
        .with_conn(|c| c.prepare("SELECT COALESCE(host, 'github.com'), repositories FROM github_installations WHERE suspended_at IS NULL ORDER BY created_at, rowid")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>())
        .unwrap_or_default();
    let mut out = vec![];
    for (host, repos) in rows {
        if server.contains(&host) {
            continue;
        }
        for r in repos.and_then(|s| serde_json::from_str::<Vec<Json>>(&s).ok()).unwrap_or_default() {
            if let Some(f) = r["full_name"].as_str() {
                out.push(json!({ "host": host, "repo": f, "private": r["private"].as_bool().unwrap_or(false) }));
            }
        }
    }
    out
}

/// The links of teams `viewer` can see (a private team's links, names and counts stay hidden).
fn overview_json(store: &Store, viewer: &str, manage: bool) -> Json {
    store.with_conn(|c| {
        let access = crate::access::Access::for_user(c, viewer).ok();
        let mappings: Vec<Json> = c
            .prepare(
                "SELECT m.id, m.host, m.repo, m.team_id, t.key, t.name, m.direction, m.created_at,
                        (SELECT COUNT(*) FROM github_issue_links l WHERE l.mapping_id = m.id),
                        (SELECT COUNT(*) FROM github_issue_links l WHERE l.mapping_id = m.id AND l.state = 'error')
                 FROM github_issue_repos m LEFT JOIN teams t ON t.id = m.team_id ORDER BY t.key, m.repo",
            )
            .and_then(|mut q| {
                q.query_map([], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>(0)?, "host": r.get::<_, String>(1)?, "repo": r.get::<_, String>(2)?,
                        "team_id": r.get::<_, String>(3)?, "team_key": r.get::<_, Option<String>>(4)?, "team_name": r.get::<_, Option<String>>(5)?,
                        "direction": r.get::<_, String>(6)?, "created_at": r.get::<_, String>(7)?,
                        "synced": r.get::<_, i64>(8)?, "errors": r.get::<_, i64>(9)?,
                    }))
                })?
                .collect::<rusqlite::Result<Vec<Json>>>()
            })
            .unwrap_or_default()
            .into_iter()
            .filter(|m| m["team_id"].as_str().is_some_and(|t| access.as_ref().is_some_and(|a| a.sees_team(t))))
            .collect();
        json!({
            "may_manage": manage,
            "mappings": mappings,
            "account_linked": login_for_user(c, viewer).is_some(),
        })
    })
}

async fn overview(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let (user, manage) = match member(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let mut out = overview_json(&st.store, &user, manage);
    out["repos"] = if manage { json!(installed_repos(&st.store)) } else { json!([]) };
    reply(StatusCode::OK, out)
}

/// Whether `user` can see `team` (a private team they aren't in is out of reach, as for intake
/// addresses, inbound tokens and Jira).
fn sees_team(store: &Store, user: &str, team: &str) -> bool {
    store.with_conn(|c| crate::access::Access::for_user(c, user).map(|a| a.sees_team(team))).unwrap_or(false)
}

fn admin(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let (user, manage) = member(&st.store, headers)?;
    if manage { Ok(user) } else { Err(error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace")) }
}

/// Check a repository can be synced: on a non-Enterprise-Server host with the app installed.
fn check_repo(store: &Store, host: &str, repo: &str) -> Result<(), String> {
    if !crate::github_app::valid_repo(repo) {
        return Err("repo must be owner/name".into());
    }
    if crate::github_app::host_by_domain(store, host).ok().flatten().is_some_and(|h| h.is_server()) {
        return Err("GitHub Enterprise Server doesn't support issue sync".into());
    }
    let installed = installed_repos(store).iter().any(|r| r["host"].as_str().is_some_and(|h| h.eq_ignore_ascii_case(host)) && r["repo"].as_str().is_some_and(|f| f.eq_ignore_ascii_case(repo)));
    if !installed {
        return Err(format!("the GitHub App isn't installed on {repo}"));
    }
    Ok(())
}

fn check_direction(c: &Connection, team: &str, direction: &str, except: Option<&str>) -> Result<(), String> {
    if !DIRECTIONS.contains(&direction) {
        return Err("direction must be one_way or two_way".into());
    }
    if direction == "two_way"
        && let Some(other) = two_way_for_team(c, team).filter(|m| Some(m.id.as_str()) != except)
    {
        return Err(format!("this team already syncs two ways with {}; a team has one two-way repository (edit that link to move it)", other.repo));
    }
    Ok(())
}

async fn add_mapping(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send {repo, team_id, direction}") {
        Ok(v) => v,
        Err(r) => return r,
    };
    let s = |k: &str| input.get(k).and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let host = s("host").unwrap_or_else(|| "github.com".into());
    let (Some(repo), Some(team)) = (s("repo"), s("team_id")) else { return error(StatusCode::BAD_REQUEST, "send repo and team_id") };
    let direction = s("direction").unwrap_or_else(|| "one_way".into());
    if let Err(e) = check_repo(&st.store, &host, &repo) {
        return error(StatusCode::BAD_REQUEST, e);
    }
    let checked = st.store.with_conn(|c| -> rusqlite::Result<Result<(), (StatusCode, String)>> {
        let exists = c.query_row("SELECT 1 FROM teams WHERE id = ?1", [&team], |_| Ok(())).optional()?.is_some();
        if !exists || !crate::access::Access::for_user(c, &user)?.sees_team(&team) {
            return Ok(Err((StatusCode::NOT_FOUND, "no such team".into())));
        }
        if let Some(m) = mapping_for_repo(c, &host, &repo) {
            return Ok(Err((StatusCode::BAD_REQUEST, format!("{} already syncs with a team; a repository syncs with one team", m.repo))));
        }
        Ok(check_direction(c, &team, &direction, None).map_err(|e| (StatusCode::BAD_REQUEST, e)))
    });
    match checked {
        Ok(Ok(())) => {}
        Ok(Err((status, e))) => return error(status, e),
        Err(e) => return internal(e),
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = crate::time::format_ts(st.store.now_ms());
    if let Err(e) = st.store.with_conn(|c| c.execute("INSERT INTO github_issue_repos (id, host, repo, team_id, direction, created_by, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)", params![id, host, repo, team, direction, user, now])) {
        return internal(e);
    }
    audit(&st, &headers, &user, json!({ "action": "added", "repo": repo, "host": host, "team_id": team, "direction": direction }));
    let mut out = overview_json(&st.store, &user, true);
    out["repos"] = json!(installed_repos(&st.store));
    out["id"] = json!(id);
    reply(StatusCode::OK, out)
}

async fn change_mapping(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send {repo} and/or {direction}") {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(m) = st.store.with_conn(|c| Ok::<_, rusqlite::Error>(mapping(c, &id))).ok().flatten().filter(|m| sees_team(&st.store, &user, &m.team_id)) else {
        return error(StatusCode::NOT_FOUND, "no such mapping");
    };
    let repo = input.get("repo").and_then(Json::as_str).map(str::trim).filter(|r| !r.is_empty()).map(str::to_string).unwrap_or_else(|| m.repo.clone());
    let direction = input.get("direction").and_then(Json::as_str).unwrap_or(&m.direction).to_string();
    if !repo.eq_ignore_ascii_case(&m.repo) {
        if let Err(e) = check_repo(&st.store, &m.host, &repo) {
            return error(StatusCode::BAD_REQUEST, e);
        }
        if let Some(other) = st.store.with_conn(|c| Ok::<_, rusqlite::Error>(mapping_for_repo(c, &m.host, &repo))).ok().flatten() {
            return error(StatusCode::BAD_REQUEST, format!("{} already syncs with a team", other.repo));
        }
    }
    if let Ok(Err(e)) = st.store.with_conn(|c| Ok::<_, rusqlite::Error>(check_direction(c, &m.team_id, &direction, Some(&m.id)))) {
        return error(StatusCode::BAD_REQUEST, e);
    }
    if let Err(e) = st.store.with_conn(|c| c.execute("UPDATE github_issue_repos SET repo = ?2, direction = ?3 WHERE id = ?1", params![id, repo, direction])) {
        return internal(e);
    }
    audit(&st, &headers, &user, json!({ "action": "changed", "from_repo": m.repo, "repo": repo, "team_id": m.team_id, "direction": direction }));
    let mut out = overview_json(&st.store, &user, true);
    out["repos"] = json!(installed_repos(&st.store));
    reply(StatusCode::OK, out)
}

async fn remove_mapping(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Some(m) = st.store.with_conn(|c| Ok::<_, rusqlite::Error>(mapping(c, &id))).ok().flatten().filter(|m| sees_team(&st.store, &user, &m.team_id)) else {
        return error(StatusCode::NOT_FOUND, "no such mapping");
    };
    // Issues already linked keep syncing (their attachment holds the link); no new ones come.
    if let Err(e) = st.store.with_conn(|c| c.execute("DELETE FROM github_issue_repos WHERE id = ?1", [&id])) {
        return internal(e);
    }
    audit(&st, &headers, &user, json!({ "action": "removed", "repo": m.repo, "team_id": m.team_id }));
    let mut out = overview_json(&st.store, &user, true);
    out["repos"] = json!(installed_repos(&st.store));
    reply(StatusCode::OK, out)
}

/// The banner on a synced issue (GIT-38).
pub fn item_json(store: &Store, viewer: &str, issue: &str) -> Option<Json> {
    store.with_conn(|c| {
        let team: String = c.query_row("SELECT team_id FROM issues WHERE id = ?1", [issue], |r| r.get(0)).optional().ok().flatten()?;
        let access = crate::access::Access::for_user(c, viewer).ok()?;
        if !access.sees_team(&team) {
            return None;
        }
        let account = login_for_user(c, viewer).is_some();
        let Some(l) = link_by_issue(c, issue) else { return Some(json!({ "linked": false, "account_linked": account })) };
        let (err, synced_at): (Option<String>, Option<String>) = c.query_row("SELECT error, synced_at FROM github_issue_links WHERE issue_id = ?1", [issue], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or((None, None));
        let direction = l.mapping_id.as_deref().and_then(|m| mapping(c, m)).map(|m| m.direction);
        Some(json!({
            "linked": true, "host": l.host, "repo": l.repo, "number": l.number,
            "url": l.number.map(|n| format!("https://{}/{}/issues/{n}", l.host, l.repo)),
            "state": l.state, "error": err, "synced_at": synced_at, "direction": direction,
            "thread_id": l.thread_id, "attachment_id": l.attachment_id, "account_linked": account,
        }))
    })
}

async fn item_status(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let (user, _) = match member(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match item_json(&st.store, &user, &id) {
        Some(mut v) => {
            if let (Some(host), Some(repo), Some(n)) = (v["host"].as_str().map(str::to_string), v["repo"].as_str().map(str::to_string), v["number"].as_i64()) {
                v["url"] = json!(issue_url(&web_url(&st.store, &host), &repo, n));
            }
            reply(StatusCode::OK, v)
        }
        None => error(StatusCode::NOT_FOUND, "no such issue"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_values_are_normalised() {
        let v = gh_values(&json!({"title": "T", "body": null, "state": "closed", "state_reason": "not_planned", "assignees": [{"login": "b"}, {"login": "a"}], "labels": [{"name": "bug"}, {"name": "Area"}]}));
        assert_eq!(v, json!({"title": "T", "body": "", "state": "closed", "state_reason": "not_planned", "assignees": ["a", "b"], "labels": ["Area", "bug"]}));
        let o = gh_values(&json!({"title": "T", "state": "open", "state_reason": "reopened"}));
        assert_eq!(o["state_reason"], "");
    }

    #[test]
    fn priority_labels_round_trip() {
        for p in 1..=4 {
            assert_eq!(priority_of_label(priority_label(p).unwrap()), Some(p));
        }
        assert_eq!(priority_label(0), None);
        assert_eq!(priority_of_label("Priority: High"), Some(2));
        assert_eq!(priority_of_label("bug"), None);
    }
}
