//! A person's own pull requests, read with their own GitHub sign-in, without webhooks.
//!
//! - **What is read.** Every open pull request GitHub says waits on them, that they wrote or that
//!   they reviewed, in every repository they can see, and the last few of theirs that finished.
//!   GitHub decides what they may see, so no admin has to open a repository first.
//! - **When.** Right after connecting, every five minutes in the background, when Reviews asks
//!   (`POST /api/reviews/refresh`), and for one pull request right after acting on it.
//! - **How.** One search per list returns ids only; the details follow in small parallel chunks,
//!   each saved as it arrives. GitHub gives up after ten seconds, and fifty full rows in one search
//!   take longer than that.
//! - **Who sees the rows.** Only the person whose sign-in found them (`github_personal_prs`).
//!   Someone else needs their own sign-in, or a repository opened to code access.
//! - A failed read changes nothing on the list: it says what to do next (`github_personal_sync`).
//!
//! The lists' search qualifiers and the choice of fields per row follow T3 Code's GitHub client
//! (`packages/source-control-github`), MIT License, Copyright (c) 2026 T3 Tools Inc.

use super::*;
use crate::github_app::Host;
use crate::pr_detail::GhError;
use futures_util::StreamExt;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

/// How often each person's lists are read in the background.
pub const POLL_MS: i64 = 5 * 60_000;
/// Pull requests per detail request, and requests at once.
const CHUNK: usize = 15;
const PARALLEL: usize = 4;
const PAGES: usize = 3;
/// How long a merged or closed pull request stays on the list.
const FINISHED_MS: i64 = 30 * 86_400_000;

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS github_personal_prs (
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  key TEXT NOT NULL,
  node_id TEXT NOT NULL,
  requested INTEGER NOT NULL DEFAULT 0,
  authored INTEGER NOT NULL DEFAULT 0,
  open INTEGER NOT NULL DEFAULT 1,
  seen_ms INTEGER NOT NULL,
  PRIMARY KEY (user_id, key)
);
CREATE INDEX IF NOT EXISTS github_personal_prs_key ON github_personal_prs(key);
CREATE TABLE IF NOT EXISTS github_personal_sync (
  user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
  tried_ms INTEGER NOT NULL DEFAULT 0,
  synced_ms INTEGER,
  code TEXT,
  message TEXT
);";

pub(super) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(TABLES)?;
    for column in ["merge_state", "review_decision"] {
        let has: bool = conn.query_row("SELECT COUNT(*) > 0 FROM pragma_table_info('pull_requests') WHERE name = ?1", [column], |r| r.get(0))?;
        if !has {
            conn.execute_batch(&format!("ALTER TABLE pull_requests ADD COLUMN {column} TEXT"))?;
        }
    }
    Ok(())
}

const ROW: &str = "... on PullRequest {
  id number title url bodyText isDraft state createdAt updatedAt mergedAt closedAt additions deletions changedFiles
  headRefName headRefOid baseRefName mergeable mergeStateStatus reviewDecision isInMergeQueue
  repository { nameWithOwner isPrivate }
  author { __typename login avatarUrl ... on User { databaseId } ... on Bot { databaseId } }
  labels(first: 20) { nodes { name color } }
  reviewRequests(first: 20) { nodes { requestedReviewer { __typename ... on User { login databaseId avatarUrl } ... on Team @include(if: $teams) { slug name } } } }
  latestReviews(first: 20) { nodes { state author { __typename login } } }
  latestOpinionatedReviews(first: 20) { nodes { state author { __typename login } } }
  comments(last: 1) { nodes { createdAt bodyText author { __typename login } } }
  statusCheckRollup { state contexts { totalCount } }
}";
const IDS: &str = "query($q: String!, $after: String) { search(query: $q, type: ISSUE, first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes { ... on PullRequest { id } } } }";
const FAILING: &str = "query($ids: [ID!]!) { nodes(ids: $ids) { ... on PullRequest { id statusCheckRollup { contexts(first: 100) { nodes {
  __typename ... on CheckRun { name status conclusion } ... on StatusContext { context state } } } } } } }";

// ---- what can go wrong ------------------------------------------------------------------------

/// Why a read failed, as the app shows it: what happened and what to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trouble {
    NotConnected,
    SignIn,
    Limited,
    Offline,
    Refused,
}

impl Trouble {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Trouble::NotConnected => "not_connected",
            Trouble::SignIn => "sign_in",
            Trouble::Limited => "rate_limited",
            Trouble::Offline => "offline",
            Trouble::Refused => "refused",
        }
    }

    pub(crate) fn message(self) -> &'static str {
        match self {
            Trouble::NotConnected => "Connect GitHub to see your pull requests.",
            Trouble::SignIn => crate::pr_detail::RECONNECT,
            Trouble::Limited => "GitHub is limiting requests from your account. Tangent tries again on its own in a few minutes.",
            Trouble::Offline => "GitHub didn’t answer. Your list may be out of date. Tangent tries again on its own.",
            Trouble::Refused => "GitHub refused to list your pull requests. Reconnect GitHub, and allow access to your repositories.",
        }
    }

    fn of(e: &GhError) -> Self {
        let m = e.message.to_ascii_lowercase();
        match e.status {
            Some(401) => Trouble::SignIn,
            Some(403 | 429) if m.contains("rate limit") || m.contains("abuse") => Trouble::Limited,
            Some(429) => Trouble::Limited,
            None => Trouble::Offline,
            Some(s) if s >= 500 => Trouble::Offline,
            _ => Trouble::Refused,
        }
    }
}

// ---- asking GitHub ----------------------------------------------------------------------------

struct Who {
    user: String,
    host: Host,
    token: String,
    login: String,
}

/// The person's sign-in, if they connected GitHub: their own token on github.com.
async fn who(store: &Store, user: &str) -> Result<Who, Trouble> {
    let host = crate::pr_detail::person_host(store, "github.com").ok_or(Trouble::NotConnected)?;
    let saved = store.with_conn(|c| crate::pr_detail::sign_in(c, user, &host.domain)).ok().flatten();
    if saved.is_none() {
        return Err(Trouble::NotConnected);
    }
    // It is there but can't be used or renewed any more: only signing in again helps.
    let (token, login) = crate::pr_detail::user_token(store, &host, user).await.ok_or(Trouble::SignIn)?;
    let linked = || store.with_conn(|c| c.query_row("SELECT login FROM user_identities WHERE user_id = ?1 AND provider = 'github'", [user], |r| r.get::<_, String>(0)).optional()).ok().flatten();
    let login = login.or_else(linked).ok_or(Trouble::NotConnected)?;
    Ok(Who { user: user.into(), host, token, login })
}

/// One GraphQL read. GitHub answers with data and errors side by side: what it could read counts.
async fn ask(store: &Store, w: &Who, query: &str, vars: Json) -> Result<(Json, Vec<Json>), Trouble> {
    let url = crate::pr_detail::graphql_url(&w.host.api_url);
    let (v, _) = crate::pr_detail::call_as(store, None, &w.token, reqwest::Method::POST, &url, Some(json!({ "query": query, "variables": vars }))).await.map_err(|e| Trouble::of(&e))?;
    let errors = v["errors"].as_array().cloned().unwrap_or_default();
    if v["data"].is_object() {
        return Ok((v["data"].clone(), errors));
    }
    Err(if errors.iter().any(|e| e["type"] == "RATE_LIMITED") { Trouble::Limited } else if errors.is_empty() { Trouble::Offline } else { Trouble::Refused })
}

/// The ids a search finds, newest change first.
async fn search(store: &Store, w: &Who, q: &str, pages: usize) -> Result<Vec<String>, Trouble> {
    let mut out = vec![];
    let mut after = Json::Null;
    for _ in 0..pages {
        let (data, _) = ask(store, w, IDS, json!({ "q": q, "after": after })).await?;
        let found = &data["search"];
        out.extend(found["nodes"].as_array().into_iter().flatten().filter_map(|n| n["id"].as_str().map(str::to_string)));
        if found["pageInfo"]["hasNextPage"] != true {
            break;
        }
        after = found["pageInfo"]["endCursor"].clone();
    }
    Ok(out)
}

/// The details of `ids`: each pull request, and the ids GitHub says are gone or closed to me.
async fn details(store: &Store, w: &Who, ids: &[String]) -> Result<(Vec<Json>, Vec<String>), Trouble> {
    let mut nodes = vec![];
    let mut lost = vec![];
    let mut left = vec![ids.to_vec()];
    while let Some(part) = left.pop() {
        let ask_with = |teams: bool| {
            let q = format!("query($ids: [ID!]!, $teams: Boolean!) {{ nodes(ids: $ids) {{ {ROW} }} }}");
            let vars = json!({ "ids": part, "teams": teams });
            async move { ask(store, w, &q, vars).await }
        };
        // A sign-in that may not read teams still reads everything else.
        let answer = match ask_with(true).await {
            Err(Trouble::Refused) => ask_with(false).await,
            other => other,
        };
        let (data, errors) = match answer {
            // Too much for one answer: halves.
            Err(Trouble::Offline) if part.len() > 3 => {
                let (a, b) = part.split_at(part.len() / 2);
                left.push(b.to_vec());
                left.push(a.to_vec());
                continue;
            }
            other => other?,
        };
        for (i, id) in part.iter().enumerate() {
            let node = &data["nodes"][i];
            if node["number"].is_i64() {
                nodes.push(node.clone());
            } else {
                let why = errors.iter().find(|e| e["path"][0] == "nodes" && e["path"][1] == i);
                if why.is_none_or(|e| matches!(e["type"].as_str(), Some("NOT_FOUND" | "FORBIDDEN"))) {
                    lost.push(id.clone());
                }
            }
        }
    }
    name_failing(store, w, &mut nodes).await;
    Ok((nodes, lost))
}

/// The names of failing checks, asked only for pull requests that have one.
async fn name_failing(store: &Store, w: &Who, nodes: &mut [Json]) {
    let ids: Vec<&str> = nodes.iter().filter(|n| rollup_state(n) == Some("failure")).filter_map(|n| n["id"].as_str()).collect();
    if ids.is_empty() {
        return;
    }
    // Without the names the list still says that checks fail.
    let Ok((data, _)) = ask(store, w, FAILING, json!({ "ids": ids })).await else { return };
    let mut names: HashMap<String, Vec<String>> = HashMap::new();
    for n in data["nodes"].as_array().into_iter().flatten() {
        let failing = n["statusCheckRollup"]["contexts"]["nodes"].as_array().into_iter().flatten().filter(|c| crate::pr_detail::check_state(c) == "failure");
        names.insert(s(n, "id").into(), failing.filter_map(|c| c["name"].as_str().or(c["context"].as_str()).map(str::to_string)).collect());
    }
    for n in nodes.iter_mut() {
        if let Some(list) = names.remove(s(n, "id")) {
            n["failing"] = json!(list);
        }
    }
}

// ---- keeping what it said ---------------------------------------------------------------------

fn rollup_state(n: &Json) -> Option<&'static str> {
    match n["statusCheckRollup"]["state"].as_str()? {
        "SUCCESS" => Some("success"),
        "PENDING" | "EXPECTED" => Some("pending"),
        _ => Some("failure"),
    }
}

/// GraphQL names a bot without the `[bot]` REST and webhooks add.
fn login_of(a: &Json) -> String {
    let login = s(a, "login");
    if a["__typename"] == "Bot" && !login.ends_with("[bot]") { format!("{login}[bot]") } else { login.to_string() }
}

/// How the pull request can merge: `clean`, `conflicts`, `behind`, `blocked`, `unstable` or, while
/// GitHub still works it out, nothing.
fn merge_state(n: &Json) -> Option<&'static str> {
    if n["mergeable"] == "CONFLICTING" {
        return Some("conflicts");
    }
    super::merge_word(n["mergeStateStatus"].as_str()?)
}

/// Copy a GraphQL pull request into the kept data. `checks`: whether to take its checks too (a
/// repository whose webhooks reach this server already keeps every run by name).
fn merge_node(d: &mut Map<String, Json>, n: &Json, checks: bool) {
    let sha = n["headRefOid"].clone();
    new_head(d, &sha);
    let people = |list: &Json| -> Vec<Json> { list["nodes"].as_array().cloned().unwrap_or_default() };
    let requested: Vec<Json> = people(&n["reviewRequests"]).into_iter().map(|r| r["requestedReviewer"].clone()).collect();
    let mut set = |k: &str, v: Json| {
        d.insert(k.into(), v);
    };
    set("title", n["title"].clone());
    set("body", json!(s(n, "bodyText").chars().take(4000).collect::<String>()));
    set("url", n["url"].clone());
    set("state", json!(s(n, "state").to_ascii_lowercase()));
    set("draft", json!(n["isDraft"] == true));
    set("node_id", n["id"].clone());
    set("author", json!({ "login": login_of(&n["author"]), "id": n["author"]["databaseId"], "avatar": n["author"]["avatarUrl"], "bot": n["author"]["__typename"] == "Bot" }));
    set("requested", requested.iter().filter(|r| r["login"].is_string()).map(|r| json!({ "login": r["login"], "id": r["databaseId"], "avatar": r["avatarUrl"] })).collect());
    set("teams", requested.iter().filter(|r| r["slug"].is_string()).map(|r| json!({ "slug": r["slug"], "name": r["name"] })).collect());
    set("labels", people(&n["labels"]).iter().map(|l| json!({ "name": l["name"], "color": l["color"] })).collect());
    for (k, from) in [("head_sha", "headRefOid"), ("branch", "headRefName"), ("base", "baseRefName"), ("created_at", "createdAt"), ("updated_at", "updatedAt"), ("merged_at", "mergedAt"), ("closed_at", "closedAt"), ("additions", "additions"), ("deletions", "deletions"), ("changed_files", "changedFiles")] {
        set(k, n[from].clone());
    }
    set("merge_state", json!(merge_state(n)));
    set("review_decision", json!(n["reviewDecision"].as_str().map(str::to_ascii_lowercase)));
    if let Some(at) = people(&n["comments"]).first().map(|c| c["createdAt"].clone()) {
        set("last_comment_at", at);
    }
    if n["isInMergeQueue"] == true { d.insert("queue".into(), json!("queued")) } else { d.remove("queue") };
    // Everyone's latest word, then their latest verdict, which a later comment doesn't undo.
    d.insert("reviews".into(), json!({}));
    for r in people(&n["latestReviews"]).iter().chain(people(&n["latestOpinionatedReviews"]).iter()) {
        let (login, state) = (login_of(&r["author"]), s(r, "state").to_ascii_lowercase());
        if !login.is_empty() && matches!(state.as_str(), "approved" | "changes_requested" | "commented" | "dismissed") {
            record_review(d, &login, &state);
            add_participant(d, &login);
        }
    }
    if checks {
        d.remove("checks_incomplete");
        match rollup_state(n) {
            Some(state) => {
                let failing = n["failing"].as_array().cloned().unwrap_or_default();
                d.insert("checks".into(), json!({ "state": state, "failing": failing, "total": n["statusCheckRollup"]["contexts"]["totalCount"], "sha": sha }));
            }
            None => {
                d.remove("checks");
            }
        }
    }
}

/// What GitHub's searches said a pull request is to someone, beyond the names on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Mine {
    /// It waits on them, perhaps through a team.
    pub(super) requested: bool,
    /// It is theirs, perhaps written by an agent for them (Copilot): then the author is the bot.
    pub(super) authored: bool,
}

/// What it is to `user`, when their own sign-in found it.
pub(super) fn mine(c: &Connection, user: &str, key: &str) -> rusqlite::Result<Option<Mine>> {
    c.prepare_cached("SELECT requested, authored FROM github_personal_prs WHERE user_id = ?1 AND key = ?2")?
        .query_row([user, key], |r| Ok(Mine { requested: r.get(0)?, authored: r.get(1)? }))
        .optional()
}

/// Save pull requests as `w`'s own, bring their rows in line and, unless this is their first read,
/// tell them what changed. `relation`: what GitHub's lists made of it, from what was known before.
fn keep(store: &Store, w: &Who, nodes: &[Json], first: bool, relation: impl Fn(&Json, Mine) -> Mine) -> anyhow::Result<()> {
    let host = w.host.domain.to_ascii_lowercase();
    store.write_internal(crate::github::GITHUB_USER_ID, |tx, ctx| {
        // They may have disconnected while GitHub answered.
        let all = viewers(tx)?;
        let Some(v) = all.iter().find(|v| v.user == w.user && same(&v.login, &w.login)) else { return Ok(()) };
        for n in nodes {
            let repo = s(&n["repository"], "nameWithOwner").to_string();
            let number = n["number"].as_i64().unwrap_or_default();
            let key = pr_key(&host, &repo, number);
            let row = row_id(&w.user, &key);
            let before = read_row(tx, &PULL_REQUESTS, &row)?;
            let hooked: bool = tx.query_row("SELECT installation_id IS NOT NULL FROM github_pull_requests WHERE key = ?1", [&key], |r| r.get(0)).optional()?.unwrap_or(false);
            let mut d = load(tx, &key)?.map(|(_, _, _, d)| d).unwrap_or_default();
            merge_node(&mut d, n, !hooked);
            save(tx, &key, &host, &repo, number, n["repository"]["isPrivate"] == true, None, &d, &ctx.ts.clone())?;
            let is = relation(n, mine(tx, &w.user, &key)?.unwrap_or_default());
            tx.execute(
                "INSERT INTO github_personal_prs (user_id, key, node_id, requested, authored, open, seen_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(user_id, key) DO UPDATE SET node_id = excluded.node_id, requested = excluded.requested, authored = excluded.authored, open = excluded.open, seen_ms = excluded.seen_ms",
                params![w.user, key, s(n, "id"), is.requested, is.authored, n["state"] == "OPEN", ctx.now_ms],
            )?;
            project(tx, ctx, &key, &all)?;
            match read_row(tx, &PULL_REQUESTS, &row)? {
                Some(after) if !first && !hooked => tell(tx, ctx, v, before.as_ref(), &after, n)?,
                Some(_) => {}
                // It no longer concerns them.
                None => {
                    tx.execute("DELETE FROM github_personal_prs WHERE user_id = ?1 AND key = ?2", [&w.user, &key])?;
                }
            }
            // The author's switch: a draft goes ready once review is requested or an approval lands.
            let wants = v.settings["auto_ready"] == true && d.get("author").is_some_and(|a| same(s(a, "login"), &w.login));
            let nudged = d.get("reviews").and_then(Json::as_object).is_some_and(|r| r.values().any(|s| s == "approved")) || ["requested", "teams"].iter().any(|k| d.get(*k).and_then(Json::as_array).is_some_and(|l| !l.is_empty()));
            if wants && nudged && d.get("draft") == Some(&json!(true)) && n["state"] == "OPEN" {
                queue(tx, "ready", &key, json!({ "host": host, "repo": repo, "key": key, "node_id": n["id"], "user": w.user }))?;
            }
        }
        Ok(())
    })
}

/// What a webhook would have announced: a new request, a verdict, a comment, checks that failed.
fn tell(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, v: &Viewer, before: Option<&Json>, after: &Json, n: &Json) -> rusqlite::Result<()> {
    let was = |k: &str| before.is_some_and(|b| b[k] == true);
    let author = s(after, "author_login").to_string();
    if after["requested"] == true && !was("requested") {
        if let Some(b) = before {
            wake(tx, ctx, b, &["rerequest"])?;
        }
        notify(tx, ctx, v, after, "pr_review_requested", json!({ "actor": author }))?;
    } else if after["team_requested"] == true && !was("team_requested") {
        if let Some(b) = before {
            wake(tx, ctx, b, &["rerequest"])?;
        }
        let team = after["team_requests"].as_array().into_iter().flatten().find(|t| t["mine"] == true).map(|t| t["name"].clone());
        notify(tx, ctx, v, after, "pr_team_review_requested", json!({ "actor": author, "team": team }))?;
    }
    let Some(before) = before else { return Ok(()) };
    let said = |row: &Json, login: &str| row["reviewers"].as_array().into_iter().flatten().find(|r| s(r, "login") == login).map(|r| s(r, "state").to_string());
    for r in after["reviewers"].as_array().into_iter().flatten() {
        let (login, state) = (s(r, "login"), s(r, "state"));
        if same(login, &v.login) || !matches!(state, "approved" | "changes_requested") || said(before, login).as_deref() == Some(state) {
            continue;
        }
        wake(tx, ctx, before, &["comment"])?;
        if after["authored"] == true {
            notify(tx, ctx, v, after, "pr_review", json!({ "actor": login, "review": state, "body": "", "bot": login.ends_with("[bot]") }))?;
        }
    }
    let comment = &n["comments"]["nodes"][0];
    let at = |v: &Json| v.as_str().and_then(crate::time::parse_ts);
    let writer = login_of(&comment["author"]);
    // Only what came since: the comment is newer than the last one, or than what we last knew.
    let known = at(&before["last_comment_at"]).or(at(&before["updated_at"]));
    if at(&comment["createdAt"]).zip(known).is_some_and(|(new, old)| new > old) && !same(&writer, &v.login) {
        wake(tx, ctx, before, &["comment"])?;
        let snippet: String = s(comment, "bodyText").chars().take(140).collect();
        notify(tx, ctx, v, after, "pr_comment", json!({ "actor": writer, "body": snippet, "bot": writer.ends_with("[bot]") }))?;
    }
    if after["authored"] == true && after["checks"]["state"] == "failure" && before["checks"]["state"] != "failure" {
        notify(tx, ctx, v, after, "pr_checks", json!({ "checks": "failure", "failing": after["checks"]["failing"] }))?;
    }
    Ok(())
}

// ---- reading my lists -------------------------------------------------------------------------

/// One read per person at a time: a second one waits, then finds the list fresh.
fn turn(user: &str) -> Arc<tokio::sync::Mutex<()>> {
    static TURNS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    TURNS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner()).entry(user.into()).or_default().clone()
}

/// Read `user`'s pull requests from GitHub, unless that happened less than `min_age_ms` ago.
pub(crate) async fn sync(store: &Store, user: &str, min_age_ms: i64) -> Result<(), Trouble> {
    let turn = turn(user);
    let _mine = turn.lock().await;
    let now = store.now_ms();
    let (on, last) = store
        .with_conn(|c| -> rusqlite::Result<(bool, Option<i64>)> {
            let last = c.query_row("SELECT synced_ms FROM github_personal_sync WHERE user_id = ?1", [user], |r| r.get(0)).optional()?.flatten();
            Ok((settings_of(c, user)?["enabled"] == true, last))
        })
        .map_err(|_| Trouble::Offline)?;
    if !on || last.is_some_and(|l| now - l < min_age_ms) {
        return Ok(());
    }
    let result = read_lists(store, user, last.is_none()).await;
    let _ = store.with_conn(|c| {
        c.execute(
            "INSERT INTO github_personal_sync (user_id, tried_ms, synced_ms, code, message) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(user_id) DO UPDATE SET tried_ms = excluded.tried_ms, synced_ms = COALESCE(excluded.synced_ms, synced_ms), code = excluded.code, message = excluded.message",
            params![user, now, result.is_ok().then_some(now), result.err().map(Trouble::code), result.err().map(Trouble::message)],
        )
    });
    if result == Err(Trouble::SignIn) {
        crate::pr_detail::mark_refused(store, user, "github.com");
    }
    result
}

async fn read_lists(store: &Store, user: &str, first: bool) -> Result<(), Trouble> {
    let w = who(store, user).await?;
    // News is told in GitHub's name. Without the workspace's app nothing else has made that user.
    store.ensure_system_user(crate::github::GITHUB_USER_ID, "GitHub", "#24292F").map_err(|_| Trouble::Offline)?;
    const OPEN: &str = "is:pr is:open archived:false sort:updated-desc";
    let (asked, authored, reviewed, finished) = (
        format!("{OPEN} review-requested:@me"),
        format!("{OPEN} author:@me"),
        format!("{OPEN} reviewed-by:@me -author:@me"),
        "is:pr is:closed archived:false sort:updated-desc author:@me".to_string(),
    );
    let (asked, authored, reviewed, mut finished) =
        tokio::try_join!(search(store, &w, &asked, PAGES), search(store, &w, &authored, PAGES), search(store, &w, &reviewed, PAGES), search(store, &w, &finished, 1))?;
    finished.truncate(20);
    // The ones that left every list (merged, closed, no longer mine): what became of them.
    let known: Vec<(String, bool)> = store
        .with_conn(|c| c.prepare("SELECT node_id, open FROM github_personal_prs WHERE user_id = ?1")?.query_map([user], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>())
        .map_err(|_| Trouble::Offline)?;
    let settled: HashSet<&String> = known.iter().filter(|(_, open)| !open).map(|(id, _)| id).collect();
    finished.retain(|id| !settled.contains(id));
    let mut seen = HashSet::new();
    let ids: Vec<String> = asked.iter().chain(&authored).chain(&reviewed).chain(known.iter().filter(|(_, open)| *open).map(|(id, _)| id)).chain(&finished).filter(|id| seen.insert((*id).clone())).cloned().collect();
    let waiting: HashSet<String> = asked.into_iter().collect();
    let written: HashSet<String> = authored.into_iter().chain(finished).collect();
    let (w, waiting, written) = (&w, &waiting, &written);
    let chunks: Vec<Vec<String>> = ids.chunks(CHUNK).map(<[String]>::to_vec).collect();
    let mut reads = futures_util::stream::iter(chunks).map(|chunk| async move { details(store, w, &chunk).await }).buffer_unordered(PARALLEL);
    let mut trouble = None;
    let mut lost: Vec<String> = vec![];
    while let Some(read) = reads.next().await {
        match read {
            Ok((nodes, gone)) => {
                lost.extend(gone);
                if let Err(e) = keep(store, w, &nodes, first, |n, was| Mine { requested: waiting.contains(s(n, "id")), authored: was.authored || written.contains(s(n, "id")) }) {
                    tracing::warn!("reviews: could not save pull requests: {e}");
                    trouble = Some(Trouble::Offline);
                }
            }
            Err(t) => trouble = Some(t),
        }
    }
    let old = store.now_ms() - FINISHED_MS;
    let _ = store.write_internal(crate::github::GITHUB_USER_ID, |tx, ctx| {
        let mut gone: Vec<String> = tx.prepare("SELECT key FROM github_personal_prs WHERE user_id = ?1 AND open = 0 AND seen_ms < ?2")?.query_map(params![user, old], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for id in &lost {
            gone.extend(tx.query_row("SELECT key FROM github_personal_prs WHERE user_id = ?1 AND node_id = ?2", [user, id], |r| r.get::<_, String>(0)).optional()?);
        }
        let viewers = viewers(tx)?;
        for key in gone {
            tx.execute("DELETE FROM github_personal_prs WHERE user_id = ?1 AND key = ?2", [user, &key])?;
            project(tx, ctx, &key, &viewers)?;
        }
        Ok(())
    });
    trouble.map_or(Ok(()), Err)
}

/// One pull request again, right after acting on it, so the list agrees at once.
pub(crate) async fn refresh_one(store: &Store, user: &str, repo: &str, number: i64) {
    if !store.with_conn(|c| settings_of(c, user)).is_ok_and(|s| s["enabled"] == true) {
        return;
    }
    let Ok(w) = who(store, user).await else { return };
    let Some((owner, name)) = repo.split_once('/') else { return };
    let q = format!("query($owner: String!, $name: String!, $number: Int!, $teams: Boolean!) {{ repository(owner: $owner, name: $name) {{ pullRequest(number: $number) {{ {ROW} }} }} }}");
    let Ok((data, _)) = ask(store, &w, &q, json!({ "owner": owner, "name": name, "number": number, "teams": true })).await else { return };
    let mut nodes = [data["repository"]["pullRequest"].clone()];
    if !nodes[0]["number"].is_i64() {
        return;
    }
    name_failing(store, &w, &mut nodes).await;
    // Still waiting on me only while GitHub names me or one of the teams it counted me in.
    let relation = |n: &Json, was: Mine| {
        let open = n["reviewRequests"]["nodes"].as_array().into_iter().flatten().map(|r| &r["requestedReviewer"]);
        let requested = open.into_iter().any(|r| same(s(r, "login"), &w.login) || (r["slug"].is_string() && was.requested));
        Mine { requested, authored: was.authored }
    };
    if let Err(e) = keep(store, &w, &nodes, true, relation) {
        tracing::warn!("reviews: could not save {repo}#{number}: {e}");
    }
}

/// People whose lists are due. A refused sign-in waits for the person, not for the clock.
fn due(store: &Store) -> Vec<String> {
    let now = store.now_ms();
    store
        .with_conn(|c| {
            c.prepare(
                "SELECT s.user_id FROM review_settings s
                 JOIN users u ON u.id = s.user_id
                 JOIN integration_connections i ON i.provider = 'github_user' AND i.user_id = s.user_id AND lower(COALESCE(i.account, 'github.com')) = 'github.com'
                 LEFT JOIN github_personal_sync g ON g.user_id = s.user_id
                 WHERE s.enabled = 1 AND COALESCE(u.active, 1) = 1 AND COALESCE(u.role, 'member') != 'guest' AND i.status != 'error' AND COALESCE(g.tried_ms, 0) <= ?1
                 ORDER BY COALESCE(g.tried_ms, 0)",
            )?
            .query_map([now - POLL_MS], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()
        })
        .unwrap_or_default()
}

pub(super) async fn poll(store: &Store) {
    for user in due(store) {
        if let Err(t) = sync(store, &user, POLL_MS).await {
            tracing::info!("reviews: a person's pull requests could not be read ({})", t.code());
        }
    }
}

// ---- connecting and disconnecting --------------------------------------------------------------

/// Connecting GitHub is all it takes: Reviews is on, and the next read is a first one.
pub(crate) fn connected(store: &Store, user: &str) -> anyhow::Result<()> {
    store.write_internal(user, |tx, ctx| {
        // What another account found before is not this one's to see.
        tx.execute("DELETE FROM github_personal_prs WHERE user_id = ?1", [user])?;
        tx.execute("DELETE FROM github_personal_sync WHERE user_id = ?1", [user])?;
        let row: Option<(String, bool)> = tx.query_row("SELECT id, enabled FROM review_settings WHERE user_id = ?1", [user], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let id = row.as_ref().map(|(id, _)| id.clone()).unwrap_or_else(|| format!("rs-{}", uuid::Uuid::new_v4()));
        match row {
            Some((_, true)) => {}
            Some(_) => {
                tx.execute("UPDATE review_settings SET enabled = 1, updated_at = ?2 WHERE id = ?1", params![id, ctx.ts])?;
                record(tx, ctx, &REVIEW_SETTINGS, &id, None)?;
            }
            None => {
                tx.execute("INSERT INTO review_settings (id, user_id, enabled, created_at, updated_at) VALUES (?1, ?2, 1, ?3, ?3)", params![id, user, ctx.ts])?;
                record(tx, ctx, &REVIEW_SETTINGS, &id, None)?;
            }
        }
        project_all(tx, ctx)?;
        queue_backfill(tx, ctx.now_ms)?;
        Ok(())
    })
}

/// Disconnecting takes the person's pull requests off their devices at once.
pub(crate) fn disconnected(store: &Store, user: &str) -> anyhow::Result<()> {
    store.write_internal(crate::github::GITHUB_USER_ID, |tx, ctx| {
        tx.execute("DELETE FROM github_personal_prs WHERE user_id = ?1", [user])?;
        tx.execute("DELETE FROM github_personal_sync WHERE user_id = ?1", [user])?;
        let rows: Vec<String> = tx.prepare("SELECT id FROM pull_requests WHERE user_id = ?1")?.query_map([user], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for id in rows {
            delete_row(tx, ctx, &id)?;
        }
        Ok(())
    })
}

/// How the last read went: `{at, code, message}`.
pub(super) fn state(c: &Connection, user: &str) -> rusqlite::Result<Json> {
    Ok(c.query_row("SELECT synced_ms, code, message FROM github_personal_sync WHERE user_id = ?1", [user], |r| {
        Ok(json!({ "at": r.get::<_, Option<i64>>(0)?.map(crate::time::format_ts), "code": r.get::<_, Option<String>>(1)?, "message": r.get::<_, Option<String>>(2)? }))
    })
    .optional()?
    .unwrap_or_else(|| json!({ "at": null, "code": null, "message": null })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_reads_like_a_webhooks() {
        let n = json!({
            "id": "PR_1", "number": 7, "title": "T", "url": "u", "bodyText": "b", "isDraft": false, "state": "OPEN", "headRefOid": "abc", "mergeable": "CONFLICTING", "mergeStateStatus": "DIRTY",
            "reviewDecision": "CHANGES_REQUESTED", "isInMergeQueue": true, "author": { "__typename": "Bot", "login": "dependabot" },
            "reviewRequests": { "nodes": [{ "requestedReviewer": { "__typename": "User", "login": "ada" } }, { "requestedReviewer": { "__typename": "Team", "slug": "core", "name": "Core" } }, { "requestedReviewer": null }] },
            "latestReviews": { "nodes": [{ "state": "COMMENTED", "author": { "login": "bo" } }] },
            "latestOpinionatedReviews": { "nodes": [{ "state": "APPROVED", "author": { "login": "bo" } }] },
            "statusCheckRollup": { "state": "ERROR", "contexts": { "totalCount": 3 } }, "failing": ["lint"],
        });
        let mut d = Map::new();
        merge_node(&mut d, &n, true);
        assert_eq!(d["author"]["login"], "dependabot[bot]");
        assert_eq!((logins(d.get("requested")), &d["teams"]), (vec!["ada".to_string()], &json!([{ "slug": "core", "name": "Core" }])));
        assert_eq!(d["reviews"], json!({ "bo": "approved" }), "a comment does not undo a verdict");
        assert_eq!(d["checks"], json!({ "state": "failure", "failing": ["lint"], "total": 3, "sha": "abc" }));
        assert_eq!((&d["merge_state"], &d["review_decision"], &d["queue"], &d["state"]), (&json!("conflicts"), &json!("changes_requested"), &json!("queued"), &json!("open")));
    }

    #[test]
    fn every_trouble_says_what_happens_next() {
        let e = |status, m: &str| GhError { status, message: m.into() };
        assert_eq!(Trouble::of(&e(Some(401), "Bad credentials")), Trouble::SignIn);
        assert_eq!(Trouble::of(&e(Some(403), "API rate limit exceeded")), Trouble::Limited);
        assert_eq!(Trouble::of(&e(Some(502), "<html>")), Trouble::Offline);
        assert_eq!(Trouble::of(&e(None, "dns")), Trouble::Offline);
        for t in [Trouble::NotConnected, Trouble::SignIn, Trouble::Limited, Trouble::Offline, Trouble::Refused] {
            assert!(t.message().ends_with('.') && !t.message().contains("HTTP") && !t.message().contains("40"), "{t:?}");
        }
    }
}
