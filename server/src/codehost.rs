//! Provider-agnostic code-host linking: how pull requests and commits find the issues they
//! name, what each link does to an issue's status, and the extras a connector records on a
//! pull request attachment (reviewers, checks, deploy previews). `github.rs` turns GitHub
//! webhooks into these calls; a GitLab connector can reuse them as they are.
//!
//! - **Keywords**: closing words ("Fixes TNG-1") link and complete on merge; contributing words
//!   ("Part of TNG-2") link and follow the pre-merge rules but never complete; reference words
//!   ("Relates to TNG-3") only link, with no status change at all; "skip TNG-4" / "ignore TNG-4"
//!   blocks linking and automation for that issue, even when the branch carries its key.
//! - **Many to many**: a pull request may name several issues, and an issue may hold several
//!   pull requests. An issue follows the least advanced of its open pull requests, so it only
//!   completes when the last closing one merges.
//! - **Status rules** live in `teams.github_pr_states`: `{stage: state id | null}`, plus
//!   `branches: [{pattern, states: {stage: state id | null}}]`, overrides for pull requests
//!   whose target branch fully matches `pattern` (a regular expression). A stage missing from
//!   an override falls back to the team's rule. `ready_to_merge` applies only once checks and
//!   reviews report the PR mergeable, and only while a `review_requested` rule is set.
//! - **Commits** pushed with a keyword link to the issue (a `commit` attachment): pushing
//!   starts it, landing a closing commit on the default branch completes it.
//! - **Suggestions** (workspace setting `auto_link`): a pull request that names no issue is
//!   compared with open issue titles; a confident, unambiguous match links, weaker ones are
//!   attached as suggestions (`link: "suggested"`) that people accept or dismiss. Word overlap
//!   answers at once (`matched_by: "words"`); when the workspace has an AI provider, the pull
//!   request is also queued (`codehost_semantic`) for the model to match by meaning, and its
//!   answer replaces the word suggestions (`matched_by: "semantic"`, same thresholds). When the
//!   model fails or answers nonsense, the word suggestions stay.
//! - **Auto-create** (`auto_create_team_id`): a merged pull request with no issue (and no skipped
//!   one) files one in that team, completed and linked as closing; once per pull request URL.
//! - **Events**: pull request activity in repositories an admin allows (`automation_repos`) is
//!   kept in `codehost_events` for an automation engine to consume (`GET /api/codehost/events`),
//!   for [`EVENT_RETENTION_DAYS`] days.
//!
//! Settings live in `workspace_settings.codehost` (`GET`/`PUT /api/codehost/settings`).

use crate::audit;
use crate::auth::{error, internal, json_body, reply};
use crate::compat::db::rows;
use crate::lookup;
use crate::schema;
use crate::store::{Mutation, Store};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

// ---- keywords ------------------------------------------------------------------------------

/// Words that, right before an issue identifier or URL, mean "complete this issue on merge".
const CLOSING: &[&str] = &[
    "close", "closes", "closed", "closing", "fix", "fixes", "fixed", "fixing", "resolve", "resolves", "resolved", "resolving", "complete", "completes",
    "completed", "completing",
];
/// Link, follow the pre-merge status rules, but never complete on merge.
const CONTRIBUTING: &[&str] = &["part of", "contributes to", "contributing to", "toward", "towards", "implements", "addresses"];
/// Link only: no status change at all.
const REFERENCING: &[&str] = &["ref", "refs", "references", "related to", "relates to", "relating to", "see also"];
/// Never link this issue, even when the branch names it.
const SKIPPING: &[&str] = &["skip", "ignore"];

/// The label a custom merge queue puts on a pull request it merged and then closed.
pub const DEFAULT_MERGE_LABEL: &str = "tangent-merged";
/// Previews nobody refreshed for this long disappear.
pub const PREVIEW_EXPIRY_DAYS: i64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keyword {
    Close,
    Contribute,
    Reference,
    Skip,
}

fn normalize(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_ascii_alphanumeric()).to_ascii_lowercase()
}

/// The keyword starting at `words[i]`, and how many words it spans.
fn keyword_at(words: &[&str], i: usize) -> Option<(Keyword, usize)> {
    let one = normalize(words[i]);
    let two = words.get(i + 1).map(|w| format!("{one} {}", normalize(w)));
    let lists: [(&[&str], Keyword); 4] = [(CLOSING, Keyword::Close), (CONTRIBUTING, Keyword::Contribute), (REFERENCING, Keyword::Reference), (SKIPPING, Keyword::Skip)];
    if let Some(two) = &two {
        for (list, kind) in lists {
            if list.contains(&two.as_str()) {
                return Some((kind, 2));
            }
        }
    }
    lists.iter().find(|(list, _)| list.contains(&one.as_str())).map(|(_, kind)| (*kind, 1))
}

/// Candidate identifiers in `text`: an alphanumeric key of 1-7 characters, `-`, digits, with no
/// letter or digit directly before or after (so `sam/tng-12-fix` and `[TNG-12]` match, but
/// `TNG-12a` does not; a longer word such as `prefixedTNG-12` is not a key). Returns (upper-case key, number), in order.
pub fn identifiers(text: &str) -> Vec<(String, i64)> {
    let b = text.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_alphanumeric() || (i > 0 && b[i - 1].is_ascii_alphanumeric()) {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = i;
        while j < b.len() && b[j].is_ascii_alphanumeric() {
            j += 1;
        }
        if j - start <= 7 && j < b.len() && b[j] == b'-' {
            let mut k = j + 1;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            if k > j + 1
                && (k == b.len() || !b[k].is_ascii_alphanumeric())
                && let Ok(n) = text[j + 1..k].parse::<i64>()
            {
                out.push((text[start..j].to_ascii_uppercase(), n));
                i = k;
                continue;
            }
        }
        i = j;
    }
    out
}

/// Identifiers (or issue URLs) that follow a keyword: `Fixes TNG-1`, `part of: TNG-2`,
/// `Relates to TNG-3, TNG-4 and TNG-5`, `skip TNG-6`, `fixed https://tangent.example/issue/TNG-7`.
/// A list keeps the keyword until a word that is neither an identifier nor "and".
pub fn keyword_refs(text: &str) -> Vec<(String, i64, Keyword)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut out = vec![];
    let mut active: Option<Keyword> = None;
    let mut i = 0;
    while i < words.len() {
        if let Some((kind, span)) = keyword_at(&words, i) {
            active = Some(kind);
            i += span;
            continue;
        }
        let raw = words[i];
        i += 1;
        let Some(kind) = active else { continue };
        let found = identifiers(raw);
        if !found.is_empty() {
            out.extend(found.into_iter().map(|(k, n)| (k, n, kind))); // stay active: a list may follow
        } else {
            let word = normalize(raw);
            if !(word.is_empty() || word == "and") {
                active = None;
            }
        }
    }
    out
}

/// Identifiers after a closing keyword only.
pub fn closing_identifiers(text: &str) -> Vec<(String, i64)> {
    keyword_refs(text).into_iter().filter(|r| r.2 == Keyword::Close).map(|(k, n, _)| (k, n)).collect()
}

/// `TEAM-NEW` placeholders in a pull request's description: the team key (upper-case) and the
/// keyword before it, if any. `NEW` must be written in capitals.
pub fn placeholders(text: &str) -> Vec<(String, Option<Keyword>)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut out = vec![];
    for (i, w) in words.iter().enumerate() {
        let token = w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
        let Some(key) = token.strip_suffix("-NEW") else { continue };
        if key.is_empty() || key.len() > 7 || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let kind = if i >= 2 && keyword_at(&words, i - 2).is_some_and(|(_, n)| n == 2) {
            keyword_at(&words, i - 2).map(|(k, _)| k)
        } else if i >= 1 {
            keyword_at(&words, i - 1).filter(|(_, n)| *n == 1).map(|(k, _)| k)
        } else {
            None
        };
        out.push((key.to_ascii_uppercase(), kind));
    }
    out
}

/// How a pull request or commit refers to an issue (`metadata.link`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// A closing keyword precedes it: link, and complete the issue on merge.
    Closes,
    /// A contributing keyword: link and follow the pre-merge rules, never complete.
    Contributes,
    /// The identifier is in the branch name or title: link and follow the pre-merge rules.
    Mentions,
    /// A reference keyword: link only, no status change.
    References,
    /// Guessed from similar wording; waiting for someone to accept or dismiss it.
    Suggested,
    /// A suggestion someone dismissed; kept so it is not suggested again.
    Dismissed,
}

impl Link {
    pub fn as_str(self) -> &'static str {
        match self {
            Link::Closes => "closes",
            Link::Contributes => "contributes",
            Link::Mentions => "mentions",
            Link::References => "references",
            Link::Suggested => "suggested",
            Link::Dismissed => "dismissed",
        }
    }

    pub fn parse(s: &str) -> Option<Link> {
        [Link::Closes, Link::Contributes, Link::Mentions, Link::References, Link::Suggested, Link::Dismissed].into_iter().find(|l| l.as_str() == s)
    }

    /// Whether the pre-merge status rules (draft … ready to merge) apply.
    pub fn moves(self) -> bool {
        matches!(self, Link::Closes | Link::Contributes | Link::Mentions)
    }
}

/// What a pull request's text names: links in priority order (closing first), and the
/// identifiers it asks to skip.
#[derive(Debug, Default)]
pub struct Refs {
    pub links: Vec<((String, i64), Link)>,
    pub skipped: Vec<(String, i64)>,
}

/// Read a pull request's title, branch and description. Keywords count in the title and the
/// description; a bare identifier counts in the branch and the title only.
pub fn references(title: &str, branch: &str, body: &str) -> Refs {
    let keyed: Vec<(String, i64, Keyword)> = keyword_refs(title).into_iter().chain(keyword_refs(body)).collect();
    let in_title_keywords: Vec<(String, i64)> = keyword_refs(title).into_iter().map(|(k, n, _)| (k, n)).collect();
    let pick = |kind: Keyword| keyed.iter().filter(move |r| r.2 == kind).map(|(k, n, _)| (k.clone(), *n));
    let mentions = identifiers(branch).into_iter().chain(identifiers(title).into_iter().filter(|r| !in_title_keywords.contains(r)));
    let links = pick(Keyword::Close)
        .map(|r| (r, Link::Closes))
        .chain(pick(Keyword::Contribute).map(|r| (r, Link::Contributes)))
        .chain(mentions.map(|r| (r, Link::Mentions)))
        .chain(pick(Keyword::Reference).map(|r| (r, Link::References)))
        .collect();
    Refs { links, skipped: pick(Keyword::Skip).collect() }
}

/// The existing issues `refs` names (each once, its strongest link first), and the ids of
/// issues it asks to skip. A skipped issue is never in the first list.
pub fn linked_issues(conn: &Connection, refs: &Refs) -> Result<(Vec<(Json, Link)>, Vec<String>), String> {
    let mut skipped = vec![];
    for (key, number) in &refs.skipped {
        if let Some(issue) = lookup::issue_by_number(conn, key, *number)? {
            skipped.push(issue["id"].as_str().unwrap_or_default().to_string());
        }
    }
    let mut out: Vec<(Json, Link)> = vec![];
    for ((key, number), link) in &refs.links {
        let Some(issue) = lookup::issue_by_number(conn, key, *number)? else { continue };
        let id = issue["id"].as_str().unwrap_or_default();
        if skipped.iter().any(|s| s == id) || out.iter().any(|(i, _)| i["id"] == issue["id"]) {
            continue;
        }
        out.push((issue, *link));
    }
    Ok((out, skipped))
}

// ---- stages and status rules ---------------------------------------------------------------

/// `teams.github_pr_states` stages, least advanced first.
pub const STAGES: &[&str] = &["draft", "open", "review_requested", "ready_to_merge", "merged"];

fn stage_rank(stage: &str) -> usize {
    STAGES.iter().position(|s| *s == stage).unwrap_or(usize::MAX)
}

/// Whether checks or the host's mergeability say an approved PR cannot merge yet.
fn merge_blocked(meta: &Json) -> bool {
    if meta["mergeable_state"] == "clean" {
        return false;
    }
    matches!(meta["checks"].as_str(), Some("pending" | "failure")) || matches!(meta["mergeable_state"].as_str(), Some("blocked" | "dirty" | "behind" | "unstable"))
}

/// The status-rule stage a pull request attachment is at, from its `metadata`. A closed,
/// unmerged pull request has none. Approved counts as ready to merge once nothing blocks it;
/// before that it is still in review.
pub fn stage_of(meta: &Json) -> Option<&'static str> {
    match meta["state"].as_str()? {
        "merged" => Some("merged"),
        "closed" => None,
        "draft" => Some("draft"),
        "approved" if merge_blocked(meta) => Some("review_requested"),
        "approved" => Some("ready_to_merge"),
        "review_requested" | "changes_requested" => Some("review_requested"),
        _ => Some("open"),
    }
}

/// A team's rule for `stage` on pull requests into `base`: `None` when not configured,
/// `Some(None)` for "no action", `Some(Some(id))` for a state. A branch override whose pattern
/// fully matches `base` and names the stage wins.
pub fn rule_for(settings: &Map<String, Json>, stage: &str, base: Option<&str>) -> Option<Option<String>> {
    let as_rule = |v: &Json| match v {
        Json::String(id) => Some(id.clone()),
        _ => None,
    };
    if let (Some(base), Some(Json::Array(branches))) = (base, settings.get("branches")) {
        for b in branches {
            let Some(pattern) = b["pattern"].as_str() else { continue };
            if branch_matches(pattern, base)
                && let Some(v) = b["states"].get(stage)
            {
                return Some(as_rule(v));
            }
        }
    }
    settings.get(stage).map(as_rule)
}

/// Whether `pattern` (a regular expression) matches the whole branch name.
pub fn branch_matches(pattern: &str, branch: &str) -> bool {
    regex::Regex::new(&format!("^(?:{pattern})$")).is_ok_and(|re| re.is_match(branch))
}

fn team_rules(conn: &Connection, team_id: &str) -> rusqlite::Result<Map<String, Json>> {
    let raw: Option<String> = conn.query_row("SELECT github_pr_states FROM teams WHERE id = ?1", [team_id], |r| r.get(0)).optional()?;
    Ok(raw.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
}

fn first_state(conn: &Connection, team_id: &str, kind: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 ORDER BY position LIMIT 1", [team_id, kind], |r| r.get(0)).optional()
}

/// Whether a target `state` is valid for the issue now: a state of its team, different from
/// its current one, and the issue not finished (finished issues never move back).
fn movable(conn: &Connection, issue: &Json, target: &str) -> rusqlite::Result<bool> {
    let team_id = issue["team_id"].as_str().unwrap_or_default();
    let valid: i64 = conn.query_row("SELECT COUNT(*) FROM workflow_states WHERE id = ?1 AND team_id = ?2", [target, team_id], |r| r.get(0))?;
    let current: Option<String> = conn.query_row("SELECT type FROM workflow_states WHERE id = ?1", [issue["state_id"].as_str()], |r| r.get(0)).optional()?;
    let finished = matches!(current.as_deref(), Some("completed" | "canceled"));
    Ok(valid == 1 && !finished && issue["state_id"].as_str() != Some(target))
}

/// The state a linked issue should move to for `stage`, if any. Pre-merge rules apply to every
/// link that moves; the merge rule only to closing links, defaulting to the team's first
/// completed state. Ready to merge needs a review-requested rule too.
pub fn target_state(conn: &Connection, issue: &Json, link: Link, stage: &str, base: Option<&str>) -> rusqlite::Result<Option<String>> {
    if !link.moves() {
        return Ok(None);
    }
    let team_id = issue["team_id"].as_str().unwrap_or_default();
    let settings = team_rules(conn, team_id)?;
    let configured = rule_for(&settings, stage, base);
    if stage == "ready_to_merge" && !matches!(rule_for(&settings, "review_requested", base), Some(Some(_))) {
        return Ok(None);
    }
    let target = match (stage, configured) {
        ("merged", _) if link != Link::Closes => None,
        ("merged", None) => first_state(conn, team_id, "completed")?,
        (_, Some(t)) => t,
        (_, None) => None,
    };
    let Some(target) = target else { return Ok(None) };
    Ok(movable(conn, issue, &target)?.then_some(target))
}

/// Where an issue stands across all its pull requests: the least advanced stage among the open
/// and merged ones that move it, the link that stage acts with (closing when any merged one
/// closes it) and that pull request's target branch. `replace` swaps in metadata not yet
/// written: (attachment url, metadata).
pub fn issue_stage(conn: &Connection, issue_id: &str, replace: &[(String, Json)]) -> rusqlite::Result<Option<(&'static str, Link, Option<String>)>> {
    let mut metas: Vec<Json> = rows(conn, &schema::ATTACHMENTS, "WHERE issue_id = ?1 AND kind = 'pull_request'", [issue_id])?
        .into_iter()
        .filter(|a| !replace.iter().any(|(url, _)| a["url"].as_str() == Some(url)))
        .map(|a| a["metadata"].clone())
        .collect();
    metas.extend(replace.iter().map(|(_, m)| m.clone()));
    let active: Vec<(&'static str, Link, &Json)> = metas
        .iter()
        .filter_map(|m| {
            let link = Link::parse(m["link"].as_str().unwrap_or("mentions"))?;
            Some((stage_of(m)?, link, m))
        })
        .filter(|(_, link, _)| link.moves())
        .collect();
    let Some(min) = active.iter().map(|(s, _, _)| *s).min_by_key(|s| stage_rank(s)) else { return Ok(None) };
    let at_min: Vec<&(&str, Link, &Json)> = active.iter().filter(|(s, _, _)| *s == min).collect();
    let link = if min == "merged" && at_min.iter().any(|(_, l, _)| *l == Link::Closes) {
        Link::Closes
    } else {
        at_min.iter().map(|(_, l, _)| *l).find(|l| *l == Link::Closes).unwrap_or(at_min[0].1)
    };
    let base = at_min.iter().find_map(|(_, _, m)| m["base"].as_str().map(str::to_string));
    Ok(Some((min, link, base)))
}

/// The state change (if any) for `issue` once `replace` is written.
fn status_move(conn: &Connection, issue: &Json, replace: &[(String, Json)]) -> rusqlite::Result<Option<String>> {
    let id = issue["id"].as_str().unwrap_or_default();
    match issue_stage(conn, id, replace)? {
        Some((stage, link, base)) => target_state(conn, issue, link, stage, base.as_deref()),
        None => Ok(None),
    }
}

/// Check `teams.github_pr_states.branches` as a client writes it. Returns a message on error.
/// `valid_state` says whether an id is a state of this team.
pub fn check_branch_rules(value: &Json, valid_state: &mut dyn FnMut(&str) -> rusqlite::Result<bool>) -> rusqlite::Result<Result<(), String>> {
    let Json::Array(list) = value else { return Ok(Err("github_pr_states.branches must be a list".into())) };
    if list.len() > 50 {
        return Ok(Err("github_pr_states.branches holds at most 50 rules".into()));
    }
    for b in list {
        let Some(pattern) = b["pattern"].as_str().map(str::trim).filter(|p| !p.is_empty()) else {
            return Ok(Err("each branch rule needs a pattern".into()));
        };
        if pattern.chars().count() > 200 {
            return Ok(Err("a branch pattern is at most 200 characters".into()));
        }
        if regex::Regex::new(&format!("^(?:{pattern})$")).is_err() {
            return Ok(Err(format!("branch pattern '{pattern}' is not a valid regular expression")));
        }
        let Json::Object(states) = &b["states"] else { return Ok(Err("each branch rule needs a states object".into())) };
        for (stage, state) in states {
            if !STAGES.contains(&stage.as_str()) {
                return Ok(Err(format!("branch rule stages must be among {}", STAGES.join(", "))));
            }
            match state {
                Json::Null => {}
                Json::String(id) if valid_state(id)? => {}
                Json::String(_) => return Ok(Err(format!("branch rule {stage} must be a workflow state of this team"))),
                _ => return Ok(Err(format!("branch rule {stage} must be a state id or null"))),
            }
        }
        if b.as_object().is_some_and(|o| o.keys().any(|k| k != "pattern" && k != "states")) {
            return Ok(Err("a branch rule has only pattern and states".into()));
        }
    }
    Ok(Ok(()))
}

// ---- settings ------------------------------------------------------------------------------

/// Workspace-wide code-host settings (`workspace_settings.codehost`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Suggest and auto-link issues for pull requests that name none.
    pub auto_link: bool,
    /// File a completed issue in this team for a merged pull request that has none.
    pub auto_create_team_id: Option<String>,
    /// Repositories (`owner/name`, or `*`) whose pull request activity is kept for automations.
    pub automation_repos: Vec<String>,
    /// The label a custom merge queue adds to a pull request it merged and closed.
    pub merge_label: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { auto_link: false, auto_create_team_id: None, automation_repos: vec![], merge_label: DEFAULT_MERGE_LABEL.into() }
    }
}

impl Settings {
    pub fn read(conn: &Connection) -> rusqlite::Result<Settings> {
        let raw = audit::setting(conn, "codehost")?;
        let v: Json = raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Json::Null);
        let mut s = Settings::default();
        s.auto_link = v["auto_link"].as_bool().unwrap_or(false);
        s.auto_create_team_id = v["auto_create_team_id"].as_str().map(str::to_string);
        s.automation_repos = v["automation_repos"].as_array().into_iter().flatten().filter_map(|r| r.as_str().map(str::to_string)).collect();
        if let Some(l) = v["merge_label"].as_str().filter(|l| !l.trim().is_empty()) {
            s.merge_label = l.to_string();
        }
        Ok(s)
    }

    pub fn to_json(&self) -> Json {
        json!({
            "auto_link": self.auto_link,
            "auto_create_team_id": self.auto_create_team_id,
            "automation_repos": self.automation_repos,
            "merge_label": self.merge_label,
        })
    }

    fn allows_events(&self, repo: &str) -> bool {
        self.automation_repos.iter().any(|r| r == "*" || r.eq_ignore_ascii_case(repo))
    }
}

pub fn router(store: Arc<Store>) -> Router {
    Router::new()
        .route("/api/codehost/settings", get(get_settings).put(put_settings))
        .route("/api/codehost/events", get(list_events))
        .with_state(store)
}

/// `GET /api/codehost/settings`: the settings and whether the caller may change them.
async fn get_settings(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let result = store.with_conn(|c| -> rusqlite::Result<Json> {
        let mut v = Settings::read(c)?.to_json();
        let role = crate::auth::role_of(c, &user)?.unwrap_or_default();
        v["editable"] = json!(crate::access::is_admin_role(&role));
        Ok(v)
    });
    match result {
        Ok(j) => reply(StatusCode::OK, j),
        Err(e) => internal(e),
    }
}

/// `PUT /api/codehost/settings` (admins): any of `auto_link`, `auto_create_team_id` (null
/// turns it off), `automation_repos`, `merge_label`.
async fn put_settings(State(store): State<Arc<Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with the settings to change") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let origin = audit::Origin::from_headers(&headers);
    let now = store.now_ms();
    let result = store.with_conn(|c| -> rusqlite::Result<Result<Json, String>> {
        let mut s = Settings::read(c)?;
        let before = s.to_json();
        for (k, v) in &input {
            match (k.as_str(), v) {
                ("auto_link", Json::Bool(b)) => s.auto_link = *b,
                ("auto_create_team_id", Json::Null) => s.auto_create_team_id = None,
                ("auto_create_team_id", Json::String(id)) => {
                    let n: i64 = c.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1 AND deleted_at IS NULL AND retired_at IS NULL", [id], |r| r.get(0))?;
                    if n == 0 {
                        return Ok(Err(format!("no active team has id '{id}'")));
                    }
                    s.auto_create_team_id = Some(id.clone());
                }
                ("automation_repos", Json::Array(list)) => {
                    let repos: Option<Vec<String>> = list.iter().map(|r| r.as_str().map(|s| s.trim().to_string()).filter(|s| s == "*" || s.split('/').count() == 2)).collect();
                    let Some(repos) = repos else { return Ok(Err("automation_repos holds owner/name strings or \"*\"".into())) };
                    s.automation_repos = repos;
                }
                ("merge_label", Json::String(l)) if !l.trim().is_empty() && l.chars().count() <= 50 => s.merge_label = l.trim().to_string(),
                ("merge_label", Json::Null) => s.merge_label = DEFAULT_MERGE_LABEL.into(),
                _ => return Ok(Err(format!("'{k}' is not a code-host setting of that type"))),
            }
        }
        let after = s.to_json();
        if after != before {
            audit::set_setting(c, "codehost", Some(&after.to_string()))?;
            audit::log(c, &origin, now, "workspace.codehost_changed", Some(&user), None, json!({ "from": before, "to": after }))?;
        }
        let mut v = after;
        v["editable"] = json!(true);
        Ok(Ok(v))
    });
    match result {
        Ok(Ok(j)) => reply(StatusCode::OK, j),
        Ok(Err(m)) => error(StatusCode::BAD_REQUEST, m),
        Err(e) => internal(e),
    }
}

// ---- automation events ---------------------------------------------------------------------

fn ensure_events(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS codehost_events (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           provider TEXT NOT NULL,
           repo TEXT NOT NULL,
           event TEXT NOT NULL,
           number INTEGER,
           issue_ids TEXT NOT NULL DEFAULT '[]',
           data TEXT NOT NULL DEFAULT '{}',
           created_at TEXT NOT NULL
         )",
    )
}

/// How long `codehost_events` are kept: older ones are pruned by the store's tick.
pub const EVENT_RETENTION_DAYS: i64 = 90;

/// Drop automation events older than [`EVENT_RETENTION_DAYS`] (run from `Store::tick`).
pub(crate) fn prune_events(conn: &Connection, now_ms: i64) -> rusqlite::Result<usize> {
    let exists: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'codehost_events'", [], |r| r.get(0))?;
    if exists == 0 {
        return Ok(0);
    }
    let cutoff = crate::time::format_ts(now_ms - EVENT_RETENTION_DAYS * 86_400_000);
    conn.execute("DELETE FROM codehost_events WHERE created_at < ?1", [cutoff])
}

/// Keep one pull request event for automations, when an admin allows its repository.
/// `event` reads like `pull_request.merged`, `pull_request.labeled`, `review.approved`.
pub fn record_event(conn: &Connection, now: &str, provider: &str, repo: &str, event: &str, number: Option<i64>, issue_ids: &[String], data: Json) -> rusqlite::Result<bool> {
    if !Settings::read(conn)?.allows_events(repo) {
        return Ok(false);
    }
    ensure_events(conn)?;
    // The pull request as it is after this change (labels, author, base), for automation filters.
    let data = crate::automations::pr_facts::enrich(conn, provider, repo, number, data);
    conn.execute(
        "INSERT INTO codehost_events (provider, repo, event, number, issue_ids, data, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![provider, repo, event, number, json!(issue_ids).to_string(), data.to_string(), now],
    )?;
    Ok(true)
}

/// Claim the auto-created issue for pull request `url` (GIT-19), inside the transaction that
/// creates it: false when one was filed already or the pull request is linked by now.
fn claim_auto_create(conn: &Connection, url: &str, issue_id: &str, now: &str) -> rusqlite::Result<bool> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS codehost_auto_created (url TEXT PRIMARY KEY, issue_id TEXT NOT NULL, created_at TEXT NOT NULL)")?;
    let linked: i64 = conn.query_row("SELECT COUNT(*) FROM attachments WHERE kind = 'pull_request' AND url = ?1", [url], |r| r.get(0))?;
    if linked > 0 {
        return Ok(false);
    }
    Ok(conn.execute("INSERT OR IGNORE INTO codehost_auto_created (url, issue_id, created_at) VALUES (?1, ?2, ?3)", params![url, issue_id, now])? == 1)
}

/// Events after `after` (an event id), oldest first.
pub fn events(conn: &Connection, after: i64, limit: i64) -> rusqlite::Result<Vec<Json>> {
    ensure_events(conn)?;
    let mut stmt = conn.prepare("SELECT id, provider, repo, event, number, issue_ids, data, created_at FROM codehost_events WHERE id > ?1 ORDER BY id LIMIT ?2")?;
    let out = stmt.query_map(params![after, limit], |r| {
        let parse = |s: String| serde_json::from_str::<Json>(&s).unwrap_or(Json::Null);
        Ok(json!({
            "id": r.get::<_, i64>(0)?,
            "provider": r.get::<_, String>(1)?,
            "repo": r.get::<_, String>(2)?,
            "event": r.get::<_, String>(3)?,
            "number": r.get::<_, Option<i64>>(4)?,
            "issue_ids": parse(r.get(5)?),
            "data": parse(r.get(6)?),
            "created_at": r.get::<_, String>(7)?,
        }))
    })?;
    out.collect()
}

#[derive(serde::Deserialize)]
struct EventsQuery {
    after: Option<i64>,
    limit: Option<i64>,
}

/// `GET /api/codehost/events?after=<id>&limit=<n>` (admins): what an automation engine reads.
async fn list_events(State(store): State<Arc<Store>>, headers: HeaderMap, Query(q): Query<EventsQuery>) -> Response {
    if let Err(r) = crate::auth::admin(&store, &headers) {
        return r;
    }
    match store.with_conn(|c| events(c, q.after.unwrap_or(0), q.limit.unwrap_or(100).clamp(1, 500))) {
        Ok(list) => reply(StatusCode::OK, json!({ "events": list })),
        Err(e) => internal(e),
    }
}

// ---- similarity ----------------------------------------------------------------------------

const STOPWORDS: &[&str] = &[
    "the", "and", "for", "with", "from", "into", "this", "that", "when", "then", "than", "are", "was", "were", "not", "but", "add", "adds", "use", "uses",
    "fix", "fixes", "fixed", "update", "updates", "make", "makes", "via", "its", "our", "your", "new",
];

fn stem(w: &str) -> String {
    for suffix in ["ing", "ed", "s"] {
        if w.len() > suffix.len() + 3
            && !w.ends_with("ss")
            && let Some(s) = w.strip_suffix(suffix)
        {
            return s.to_string();
        }
    }
    w.to_string()
}

/// The words that carry meaning in `text`: lower-case, stemmed, no stopwords, numbers or
/// issue identifiers.
pub fn tokens(text: &str) -> BTreeSet<String> {
    let ids: Vec<String> = identifiers(text).into_iter().map(|(k, _)| k.to_ascii_lowercase()).collect();
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|w| w.len() >= 3 && !w.chars().all(|c| c.is_ascii_digit()) && !STOPWORDS.contains(&w.as_str()) && !ids.contains(w))
        .map(|w| stem(&w))
        .collect()
}

/// How alike two texts are, 0 to 1 (Dice's coefficient over their meaningful words).
pub fn similarity(a: &str, b: &str) -> f64 {
    let (a, b) = (tokens(a), tokens(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    2.0 * a.intersection(&b).count() as f64 / (a.len() + b.len()) as f64
}

/// A score this high, with a clear lead over the next issue, links on its own.
pub const AUTO_LINK_SCORE: f64 = 0.75;
pub const AUTO_LINK_LEAD: f64 = 0.15;
/// Scores from here up are offered as suggestions.
pub const SUGGEST_SCORE: f64 = 0.4;

// A webhook without an explicit issue reference carries no private team grant.
// Use the same boundary for lexical guesses, the model prompt and its eventual result.
const MATCHABLE_ISSUE: &str = "archived_at IS NULL AND trashed_at IS NULL
    AND team_id IN (SELECT id FROM teams WHERE private = 0 AND deleted_at IS NULL AND retired_at IS NULL)
    AND state_id IN (SELECT id FROM workflow_states WHERE type NOT IN ('completed', 'canceled'))";

/// Open issues whose titles look like `text`, best first: (issue, score), at most 3.
pub fn similar_issues(conn: &Connection, text: &str) -> rusqlite::Result<Vec<(Json, f64)>> {
    let open = rows(
        conn,
        &schema::ISSUES,
        &format!("WHERE {MATCHABLE_ISSUE}"),
        [],
    )?;
    let mut scored: Vec<(Json, f64)> =
        open.into_iter().map(|i| (similarity(text, i["title"].as_str().unwrap_or_default()), i)).filter(|(s, _)| *s >= SUGGEST_SCORE).map(|(s, i)| (i, s)).collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored.truncate(3);
    Ok(scored)
}

// ---- semantic matching (GIT-18) -------------------------------------------------------------

/// Open issues offered to the model, most recently updated first.
pub const SEMANTIC_CANDIDATES: usize = 150;

fn ensure_semantic(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS codehost_semantic (
           url TEXT PRIMARY KEY,
           pr TEXT NOT NULL,
           done INTEGER NOT NULL DEFAULT 0,
           error TEXT,
           created_at TEXT NOT NULL
         )",
    )
}

/// Queue a pull request for the model; a redelivery with new text asks again.
fn queue_semantic(conn: &Connection, pr: &PullRequest, now: &str) -> rusqlite::Result<()> {
    ensure_semantic(conn)?;
    let data = json!({
        "provider": pr.provider, "actor": pr.actor, "author_id": pr.author_id, "url": pr.url, "repo": pr.repo, "number": pr.number,
        "title": pr.title, "body": pr.body, "branch": pr.branch, "base": pr.base, "author": pr.author, "updated_at": pr.updated_at, "event": pr.event,
    });
    conn.execute(
        "INSERT INTO codehost_semantic (url, pr, done, created_at) VALUES (?1, ?2, 0, ?3)
         ON CONFLICT(url) DO UPDATE SET pr = excluded.pr, done = 0, error = NULL WHERE json_extract(pr, '$.title') != json_extract(excluded.pr, '$.title') OR json_extract(pr, '$.body') != json_extract(excluded.pr, '$.body')",
        params![pr.url, data.to_string(), now],
    )?;
    Ok(())
}

/// The model's matches as open issues with their confidence, best first, at most 3.
fn semantic_issues(conn: &Connection, list: &[(String, f64)]) -> rusqlite::Result<Vec<(Json, f64)>> {
    let mut out = vec![];
    for (id, score) in list {
        let open = rows(
            conn,
            &schema::ISSUES,
            &format!("WHERE id = ?1 AND {MATCHABLE_ISSUE}"),
            [id],
        )?;
        if let Some(i) = open.into_iter().next()
            && *score >= SUGGEST_SCORE
        {
            out.push((i, *score));
        }
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.truncate(3);
    Ok(out)
}

const SEMANTIC_SYSTEM: &str = "You match a pull request to the issue it works on in an issue tracker. You get the pull request and a list of open issues as `IDENTIFIER: title`. \
Answer with one JSON object and nothing else: {\"matches\": [{\"issue\": IDENTIFIER, \"confidence\": 0 to 1}]}, at most three, best first. \
Match by meaning, not by shared words. Leave the list empty when no issue fits.";

/// Ask the workspace's model about each queued pull request and apply its matches, replacing the
/// word suggestions. A model that fails or answers nonsense leaves them. Returns how many pull
/// requests were asked about.
pub async fn run_semantic_matches(store: &Store) -> usize {
    let pending: Vec<(String, String)> = store
        .with_conn(|c| -> rusqlite::Result<_> {
            ensure_semantic(c)?;
            c.prepare("SELECT url, pr FROM codehost_semantic WHERE done = 0 ORDER BY created_at LIMIT 10")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
        })
        .unwrap_or_default();
    let mut n = 0;
    for (url, raw) in pending {
        // An edited PR can replace the queued work while a previous request is in flight.
        let claimed = store.with_conn(|c| c.execute(
            "UPDATE codehost_semantic SET done = 2 WHERE url = ?1 AND pr = ?2 AND done = 0", params![url, raw],
        ));
        if !matches!(claimed, Ok(1)) { continue; }
        n += 1;
        let v: Json = serde_json::from_str(&raw).unwrap_or_default();
        let result = semantic_match(store, &v).await;
        let current = store.with_conn(|c| c.query_row(
            "SELECT EXISTS(SELECT 1 FROM codehost_semantic WHERE url = ?1 AND pr = ?2 AND done = 2)",
            params![url, raw], |row| row.get::<_, bool>(0),
        ));
        if !matches!(current, Ok(true)) { continue; }
        let error = match result {
            Ok(list) => {
                let st = |k: &str| v[k].as_str().unwrap_or_default().to_string();
                let pr = PullRequest {
                    provider: st("provider"),
                    actor: st("actor"),
                    author_id: v["author_id"].as_str().map(str::to_string),
                    url: st("url"),
                    repo: st("repo"),
                    number: v["number"].as_i64().unwrap_or_default(),
                    title: st("title"),
                    body: st("body"),
                    branch: st("branch"),
                    base: st("base"),
                    author: v["author"].as_str().map(str::to_string),
                    updated_at: st("updated_at"),
                    event: st("event"),
                    semantic: Some(list),
                };
                // Everything else on the attachment stays as the last event left it.
                apply_pull_request(store, &pr, &|prev| prev.cloned().unwrap_or_else(|| {
                    let mut m = Map::new();
                    m.insert("state".into(), json!("open"));
                    m
                }))
                .err()
                .map(|e| e.to_string())
            }
            Err(e) => Some(e),
        };
        if let Some(e) = &error {
            tracing::warn!("semantic PR match for {url} failed: {e}");
        }
        let _ = store.with_conn(|c| c.execute("UPDATE codehost_semantic SET done = 1, error = ?2 WHERE url = ?1 AND pr = ?3 AND done = 2", params![url, error, raw]));
    }
    n
}

async fn semantic_match(store: &Store, pr: &Json) -> Result<Vec<(String, f64)>, String> {
    let candidates: Vec<(String, String, String)> = store
        .with_conn(|c| -> rusqlite::Result<_> {
            // Recheck consent when taking work off the queue, before sending any titles.
            if !Settings::read(c)?.auto_link { return Ok(Vec::new()); }
            let open = rows(
                c,
                &schema::ISSUES,
                &format!(
                    "WHERE {MATCHABLE_ISSUE} ORDER BY updated_at DESC LIMIT {SEMANTIC_CANDIDATES}"
                ),
                [],
            )?;
            Ok(open.iter().map(|i| (i["id"].as_str().unwrap_or_default().to_string(), lookup::identifier(c, i), i["title"].as_str().unwrap_or_default().to_string())).collect())
        })
        .map_err(|e| e.to_string())?;
    if candidates.is_empty() {
        return Ok(vec![]);
    }
    let s = |k: &str| pr[k].as_str().unwrap_or_default();
    let prompt = format!(
        "Pull request {} #{}: {}\nBranch: {}\n\nDescription:\n{}\n\nOpen issues:\n{}",
        s("repo"),
        pr["number"],
        s("title"),
        s("branch"),
        s("body").chars().take(4000).collect::<String>(),
        candidates.iter().map(|(_, k, t)| format!("{k}: {t}")).collect::<Vec<_>>().join("\n")
    );
    let run = crate::ai::gateway::Run {
        user_id: s("actor").to_string(),
        feature: "pr_issue_match".into(),
        system: Some(SEMANTIC_SYSTEM.into()),
        prompt,
        ..Default::default()
    };
    let outcome = crate::ai::gateway::start(store, run).await.map_err(|e| format!("{e:?}"))?;
    let text = outcome.text;
    let start = text.find('{').ok_or("the model did not answer with JSON")?;
    let end = text.rfind('}').ok_or("the model did not answer with JSON")?;
    let v: Json = serde_json::from_str(text.get(start..=end).ok_or("malformed model response")?).map_err(|_| "the model did not answer with JSON".to_string())?;
    let list = v["matches"].as_array().ok_or("the answer has no matches list")?;
    Ok(list
        .iter()
        .filter_map(|m| {
            let key = m["issue"].as_str()?;
            let id = candidates.iter().find(|(_, k, _)| k.eq_ignore_ascii_case(key))?.0.clone();
            Some((id, m["confidence"].as_f64()?.clamp(0.0, 1.0)))
        })
        .take(3)
        .collect())
}

/// Ask the model whenever ops arrive (a pull request event queues work) and every minute.
pub fn spawn_semantic(store: Arc<Store>) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    let _ = store.with_conn(|c| ensure_semantic(c).and_then(|_| c.execute("UPDATE codehost_semantic SET done = 0 WHERE done = 2", []).map(|_| ())));
    tokio::spawn(async move {
        loop {
            run_semantic_matches(&store).await;
            tokio::select! {
                r = rx.recv() => {
                    if matches!(r, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        return;
                    }
                }
                _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}
            }
        }
    })
}

// ---- previews ------------------------------------------------------------------------------

/// The hosting product a preview URL belongs to, by host.
/// The connector name a code host's writes carry (`Store::mutate_connector`).
fn connector_id(provider: &str) -> &'static str {
    match provider {
        "github" => crate::github_app::PROVIDER,
        "gitlab" => crate::gitlab::PROVIDER,
        "origin" => crate::origin::PROVIDER,
        "bitbucket" => "bitbucket",
        _ => "codehost",
    }
}

pub fn preview_provider(url: &str) -> Option<&'static str> {
    let host = url.split("://").nth(1)?.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    let host = host.split(':').next().unwrap_or_default();
    [("vercel.app", "vercel"), ("netlify.app", "netlify"), ("pages.dev", "cloudflare"), ("workers.dev", "cloudflare"), ("amplifyapp.com", "amplify")]
        .into_iter()
        .find(|(suffix, _)| host.ends_with(&format!(".{suffix}")))
        .map(|(_, p)| p)
}

/// A pull request as its host writes it: `group/project !7` for a GitLab merge request,
/// `owner/repo #7` for GitHub and Origin.
pub fn reference(provider: &str, repo: &str, number: i64) -> String {
    format!("{repo} {}{number}", if provider == "gitlab" { "!" } else { "#" })
}

pub(crate) fn urls_in(text: &str) -> Vec<String> {
    let mut out = vec![];
    for start in text.match_indices("https://").map(|(i, _)| i) {
        let url: String = text[start..].chars().take_while(|c| !c.is_whitespace() && !matches!(c, ')' | '(' | '<' | '>' | '"' | '\'' | '`' | '[' | ']' | '|')).collect();
        let url = url.trim_end_matches(['.', ',', ';', ':']).to_string();
        if url.len() > "https://".len() && !out.contains(&url) {
            out.push(url);
        }
    }
    out
}

/// Preview links in a description or comment: Markdown links whose label ends in "Preview"
/// (any host), and, in a bot's comment, bare URLs on a known preview host. (label, url, provider).
pub fn previews_in(text: &str, from_bot: bool) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = vec![];
    // [Label Preview](https://…)
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some(close) = after.find("](") else { break };
        let label = after[..close].trim();
        let tail = &after[close + 2..];
        let Some(end) = tail.find(')') else { break };
        let url = tail[..end].trim();
        if label.to_ascii_lowercase().ends_with("preview") && url.starts_with("https://") && !label.contains('[') {
            let provider = preview_provider(url).unwrap_or("custom");
            out.push((label.to_string(), url.to_string(), provider.to_string()));
        }
        rest = &tail[end..];
    }
    if from_bot {
        for url in urls_in(text) {
            if let Some(p) = preview_provider(&url)
                && !out.iter().any(|(_, u, _)| *u == url)
            {
                out.push(("Preview".into(), url, p.into()));
            }
        }
    }
    out
}

/// Add or refresh `found` previews in `meta.previews` (by URL), stamping them `now`, and drop
/// any nobody refreshed in `PREVIEW_EXPIRY_DAYS`. Returns whether anything changed.
pub fn merge_previews(meta: &mut Map<String, Json>, found: &[(String, String, String)], now: &str) -> bool {
    let before = meta.get("previews").cloned().unwrap_or(Json::Null);
    let mut list: Vec<Json> = before.as_array().cloned().unwrap_or_default();
    for (label, url, provider) in found {
        match list.iter_mut().find(|p| p["url"] == url.as_str()) {
            Some(p) => {
                p["label"] = json!(label);
                p["provider"] = json!(provider);
                p["seen_at"] = json!(now);
            }
            None => list.push(json!({ "label": label, "url": url, "provider": provider, "seen_at": now })),
        }
    }
    let cutoff = crate::time::parse_ts(now).map(|ms| crate::time::format_ts(ms - PREVIEW_EXPIRY_DAYS * 86_400_000));
    if let Some(cutoff) = cutoff {
        list.retain(|p| p["seen_at"].as_str().is_some_and(|s| s >= cutoff.as_str()));
    }
    let after = if list.is_empty() && before.is_null() { Json::Null } else { Json::Array(list) };
    if after != before {
        meta.insert("previews".into(), after);
        true
    } else {
        false
    }
}

// ---- reviewers -----------------------------------------------------------------------------

/// A pull request's requested reviewers (people and teams), as the host lists them now.
pub struct Requested {
    pub people: Vec<(String, Option<String>)>,
    pub teams: Vec<(String, Option<String>)>,
}

/// Sync `meta.reviewers` with the current review requests: requested people and teams show as
/// requested (a re-request resets someone's review), people whose request was withdrawn
/// without a review drop out, and reviews already given stay.
pub fn sync_requested(meta: &mut Map<String, Json>, requested: &Requested) {
    let mut list: Vec<Json> = meta.get("reviewers").and_then(Json::as_array).cloned().unwrap_or_default();
    list.retain(|r| {
        let login = r["login"].as_str().unwrap_or_default();
        let team = r["team"].as_bool().unwrap_or(false);
        let still = if team { requested.teams.iter().any(|(l, _)| l == login) } else { requested.people.iter().any(|(l, _)| l == login) };
        r["state"] != "requested" || still
    });
    for (people, team) in [(&requested.people, false), (&requested.teams, true)] {
        for (login, avatar) in people {
            match list.iter_mut().find(|r| r["login"] == login.as_str() && r["team"].as_bool().unwrap_or(false) == team) {
                Some(r) => r["state"] = json!("requested"),
                None => list.push(json!({ "login": login, "avatar_url": avatar, "team": team, "state": "requested" })),
            }
        }
    }
    let value = if list.is_empty() && !meta.contains_key("reviewers") { None } else { Some(Json::Array(list)) };
    if let Some(v) = value {
        meta.insert("reviewers".into(), v);
    }
}

/// Record a submitted review: `state` is approved, changes_requested, commented or dismissed.
/// A comment never replaces an approval or a change request.
pub fn record_review(meta: &mut Map<String, Json>, login: &str, avatar: Option<&str>, state: &str) {
    let mut list: Vec<Json> = meta.get("reviewers").and_then(Json::as_array).cloned().unwrap_or_default();
    match list.iter_mut().find(|r| r["login"] == login && !r["team"].as_bool().unwrap_or(false)) {
        Some(r) => {
            let keeps = state == "commented" && matches!(r["state"].as_str(), Some("approved" | "changes_requested"));
            if !keeps {
                r["state"] = json!(state);
            }
            if avatar.is_some() {
                r["avatar_url"] = json!(avatar);
            }
        }
        None => list.push(json!({ "login": login, "avatar_url": avatar, "team": false, "state": state })),
    }
    meta.insert("reviewers".into(), Json::Array(list));
}

// ---- applying pull requests ----------------------------------------------------------------

/// One pull request as the host reports it in an event, independent of the host.
pub struct PullRequest {
    pub provider: String,
    /// The system user the connector writes as.
    pub actor: String,
    /// The Tangent person who linked the PR author's code-host account (`account.rs`): writes go
    /// as them when they may make them, else as `actor`.
    pub author_id: Option<String>,
    pub url: String,
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub body: String,
    pub branch: String,
    pub base: String,
    pub author: Option<String>,
    /// For ordering: an event older than the last one applied is ignored. Empty: no check.
    pub updated_at: String,
    /// The event as `pull_request.<action>` for automations.
    pub event: String,
    /// The model's matches by meaning (issue id, confidence), when a semantic match ran
    /// (`run_semantic_matches`); `None` on a host event.
    pub semantic: Option<Vec<(String, f64)>>,
}

/// Apply a pull request event: link the issues its text names (or, when it names none,
/// suggest and auto-link similar ones, or file one on merge), update every attachment for it
/// with the metadata `build` returns from the previous metadata (it must include `state`, and
/// carries provider extras such as reviewers and checks), and move linked issues as their
/// teams' rules say. Keys `build` leaves out (previews, match scores) are kept.
pub fn apply_pull_request(store: &Store, pr: &PullRequest, build: &dyn Fn(Option<&Map<String, Json>>) -> Map<String, Json>) -> anyhow::Result<Json> {
    let refs = references(&pr.title, &pr.branch, &pr.body);
    let ai_ready = pr.semantic.is_none() && crate::ai::gateway::resolve(store, None).is_ok();
    let (links, skipped, existing, settings) = store.with_conn(|c| -> anyhow::Result<_> {
        let (links, skipped) = linked_issues(c, &refs).map_err(anyhow::Error::msg)?;
        let existing = rows(c, &schema::ATTACHMENTS, "WHERE kind = 'pull_request' AND url = ?1", [&pr.url])?;
        Ok((links, skipped, existing, Settings::read(c)?))
    })?;
    // An event older than the one already applied (a redelivery, or events arriving out of
    // order) must not roll the attachment back, for example from merged to open.
    if !pr.updated_at.is_empty() && existing.iter().filter_map(|a| a["metadata"]["updated_at"].as_str()).any(|seen| seen > pr.updated_at.as_str()) {
        return Ok(json!({ "ok": true, "ignored": "older than the last event applied for this pull request" }));
    }
    let previous = existing.first().and_then(|a| a["metadata"].as_object());
    let shared = build(previous);
    let state = shared.get("state").and_then(Json::as_str).unwrap_or("open").to_string();
    let now = crate::time::format_ts(store.now_ms());

    // Targets: (issue, link, matched score). Text links first; then attachments that exist
    // already (their link stays); then suggestions.
    let mut targets: Vec<(Json, Link, Option<f64>)> = links.iter().map(|(i, l)| (i.clone(), *l, None)).collect();
    let mut deletes: Vec<String> = vec![];
    let mut placeholder: Option<(String, Link)> = None;
    store.with_conn(|c| -> anyhow::Result<()> {
        for a in &existing {
            let issue_id = a["issue_id"].as_str().unwrap_or_default();
            if skipped.iter().any(|s| s == issue_id) {
                deletes.push(a["id"].as_str().unwrap_or_default().to_string());
                continue;
            }
            if targets.iter().any(|(i, _, _)| i["id"].as_str() == Some(issue_id)) {
                continue;
            }
            let link = Link::parse(a["metadata"]["link"].as_str().unwrap_or("mentions")).unwrap_or(Link::Mentions);
            // The model's answer replaces word suggestions nobody acted on yet.
            if let Some(found) = &pr.semantic
                && link == Link::Suggested
                && a["metadata"]["matched_by"].as_str() != Some("semantic")
            {
                if !found.iter().any(|(i, _)| i == issue_id) {
                    deletes.push(a["id"].as_str().unwrap_or_default().to_string());
                }
                continue;
            }
            if let Some(issue) = crate::store::read_row(c, &schema::ISSUES, issue_id)? {
                targets.push((issue, link, None));
            }
        }
        // `TEAM-NEW` in the description files a started issue for a pull request that names
        // none (and asks to skip none): the first placeholder whose team exists.
        if targets.is_empty() && refs.skipped.is_empty() {
            for (key, kind) in placeholders(&pr.body) {
                let link = match kind {
                    Some(Keyword::Skip) => continue,
                    Some(Keyword::Close) => Link::Closes,
                    Some(Keyword::Contribute) => Link::Contributes,
                    Some(Keyword::Reference) => Link::References,
                    None => Link::Mentions,
                };
                let team: Option<String> = c
                    .query_row("SELECT id FROM teams WHERE key = ?1 COLLATE NOCASE AND deleted_at IS NULL AND retired_at IS NULL", [&key], |r| r.get(0))
                    .optional()?;
                if let Some(team) = team {
                    placeholder = Some((team, link));
                    break;
                }
            }
        }
        if targets.is_empty() && placeholder.is_none() && settings.auto_link {
            // The title says what the PR does; the branch name only helps when the title is bare.
            let text = if tokens(&pr.title).len() >= 2 { pr.title.clone() } else { format!("{} {}", pr.title, pr.branch.replace(['-', '_', '/'], " ")) };
            let found: Vec<(Json, f64)> = match &pr.semantic {
                Some(list) => semantic_issues(c, list)?,
                None => {
                    if ai_ready {
                        queue_semantic(c, pr, &now)?;
                    }
                    similar_issues(c, &text)?
                }
            };
            let found: Vec<(Json, f64)> = found.into_iter().filter(|(i, _)| !skipped.iter().any(|s| i["id"].as_str() == Some(s))).collect();
            let lead = found.first().map(|(_, s)| s - found.get(1).map(|(_, s)| *s).unwrap_or(0.0)).unwrap_or(0.0);
            for (n, (issue, score)) in found.into_iter().enumerate() {
                let link = if n == 0 && score >= AUTO_LINK_SCORE && lead >= AUTO_LINK_LEAD { Link::Mentions } else { Link::Suggested };
                targets.push((issue, link, Some(score)));
            }
        }
        Ok(())
    })?;

    let mut mutations: Vec<Mutation> = vec![];
    let mut created_issue: Option<String> = None;
    let merged = state == "merged";
    // Not when the pull request names an issue to skip: its author said which issue it is about.
    let unlinked = !targets.iter().any(|(_, l, _)| !matches!(l, Link::Suggested | Link::Dismissed)) && refs.skipped.is_empty();
    let mut created_link = Link::Closes;
    if let Some((team, link)) = &placeholder {
        // A started issue in that team, owned by the pull request's author.
        let started = store.with_conn(|c| first_state(c, team, "started"))?;
        let id = uuid::Uuid::new_v4().to_string();
        let mut data = Map::new();
        data.insert("team_id".into(), json!(team));
        data.insert("title".into(), json!(if pr.title.trim().is_empty() { reference(&pr.provider, &pr.repo, pr.number) } else { pr.title.clone() }));
        data.insert("description".into(), json!(format!("Filed from pull request [{}]({}).", reference(&pr.provider, &pr.repo, pr.number), pr.url)));
        if let Some(started) = started {
            data.insert("state_id".into(), json!(started));
        }
        if let Some(author) = &pr.author_id {
            data.insert("assignee_id".into(), json!(author));
        }
        mutations.push(Mutation { mutation_id: None, entity: "issues".into(), id: id.clone(), kind: "create".into(), data });
        created_issue = Some(id);
        created_link = *link;
    } else if merged && settings.auto_create_team_id.is_some() && unlinked {
        // File a finished issue for the merged pull request, linked as closing it.
        let team = settings.auto_create_team_id.clone().unwrap_or_default();
        let done = store.with_conn(|c| -> rusqlite::Result<Option<String>> {
            let rules = team_rules(c, &team)?;
            match rule_for(&rules, "merged", Some(&pr.base)) {
                Some(Some(id)) => Ok(Some(id)),
                _ => first_state(c, &team, "completed"),
            }
        })?;
        let id = uuid::Uuid::new_v4().to_string();
        let mut data = Map::new();
        data.insert("team_id".into(), json!(team));
        data.insert("title".into(), json!(if pr.title.trim().is_empty() { reference(&pr.provider, &pr.repo, pr.number) } else { pr.title.clone() }));
        let body = pr.body.trim();
        let description = format!("{}{}Filed for merged pull request [{}]({}).", body, if body.is_empty() { "" } else { "\n\n" }, reference(&pr.provider, &pr.repo, pr.number), pr.url);
        data.insert("description".into(), json!(description));
        if let Some(done) = done {
            data.insert("state_id".into(), json!(done));
        }
        mutations.push(Mutation { mutation_id: None, entity: "issues".into(), id: id.clone(), kind: "create".into(), data });
        created_issue = Some(id);
    }

    let mut linked = vec![];
    let mut auto_attachment: Option<String> = None;
    store.with_conn(|c| -> anyhow::Result<()> {
        if let Some(id) = &created_issue {
            let mut data = Map::new();
            data.insert("issue_id".into(), json!(id));
            data.insert("kind".into(), json!("pull_request"));
            data.insert("url".into(), json!(pr.url));
            data.insert("title".into(), json!(pr.title));
            data.insert("subtitle".into(), json!(reference(&pr.provider, &pr.repo, pr.number)));
            let mut meta = shared.clone();
            meta.insert("link".into(), json!(created_link.as_str()));
            if placeholder.is_some() {
                meta.insert("placeholder".into(), json!(true));
            } else {
                meta.insert("auto_created".into(), json!(true));
            }
            merge_previews(&mut meta, &previews_in(&pr.body, false), &now);
            data.insert("metadata".into(), Json::Object(meta));
            let attachment = uuid::Uuid::new_v4().to_string();
            mutations.push(Mutation { mutation_id: None, entity: "attachments".into(), id: attachment.clone(), kind: "create".into(), data });
            auto_attachment = Some(attachment);
            let mut entry = json!({ "issue": null, "created": id, "link": created_link.as_str() });
            if placeholder.is_some() {
                entry["placeholder"] = json!(true);
            }
            linked.push(entry);
        }
        for (issue, link, score) in &targets {
            let issue_id = issue["id"].as_str().unwrap_or_default();
            let found = existing.iter().find(|a| a["issue_id"].as_str() == Some(issue_id));
            let mut meta: Map<String, Json> = found.and_then(|a| a["metadata"].as_object().cloned()).unwrap_or_default();
            for (k, v) in &shared {
                meta.insert(k.clone(), v.clone());
            }
            meta.insert("link".into(), json!(link.as_str()));
            if let Some(score) = score {
                meta.insert("match_score".into(), json!((score * 100.0).round() / 100.0));
                meta.insert("matched_by".into(), json!(if pr.semantic.is_some() { "semantic" } else { "words" }));
                if *link == Link::Mentions {
                    meta.insert("matched".into(), json!("auto"));
                }
            }
            let found_previews = previews_in(&pr.body, false);
            merge_previews(&mut meta, &found_previews, &now);
            let meta = Json::Object(meta);
            let mut data = Map::new();
            data.insert("title".into(), json!(pr.title));
            data.insert("subtitle".into(), json!(reference(&pr.provider, &pr.repo, pr.number)));
            data.insert("metadata".into(), meta.clone());
            match found {
                Some(a) => {
                    // Only send what changed, so redeliveries are silent.
                    data.retain(|k, v| a.get(k) != Some(v));
                    if !data.is_empty() {
                        mutations.push(Mutation { mutation_id: None, entity: "attachments".into(), id: a["id"].as_str().unwrap_or_default().into(), kind: "update".into(), data });
                    }
                }
                None => {
                    data.insert("issue_id".into(), json!(issue_id));
                    data.insert("kind".into(), json!("pull_request"));
                    data.insert("url".into(), json!(pr.url));
                    mutations.push(Mutation { mutation_id: None, entity: "attachments".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data });
                }
            }
            let moved = status_move(c, issue, &[(pr.url.clone(), meta)])?;
            let mut update = Map::new();
            if let Some(state_id) = &moved {
                update.insert("state_id".into(), json!(state_id));
            }
            // Linking an unassigned issue through the pull request's text makes its author
            // (a connected account) the assignee.
            let assign = found.is_none() && score.is_none() && link.moves() && issue["assignee_id"].is_null();
            if let Some(author) = pr.author_id.as_ref().filter(|_| assign) {
                update.insert("assignee_id".into(), json!(author));
            }
            let assigned = update.get("assignee_id").cloned();
            if !update.is_empty() {
                mutations.push(Mutation { mutation_id: None, entity: "issues".into(), id: issue_id.into(), kind: "update".into(), data: update });
            }
            linked.push(json!({ "issue": lookup::identifier(c, issue), "link": link.as_str(), "moved_to": moved, "score": score, "assigned": assigned }));
        }
        Ok(())
    })?;
    for id in &deletes {
        mutations.push(Mutation { mutation_id: None, entity: "attachments".into(), id: id.clone(), kind: "delete".into(), data: Map::new() });
    }
    if !mutations.is_empty() {
        // An auto-created issue is claimed by the pull request's URL in the same transaction, so
        // two deliveries racing each other (or a redelivery) file it once.
        let auto = created_issue.clone().zip(auto_attachment);
        // `strip`: without the assignees this event sets, for when the author cannot be one.
        let send = |actor: &str, strip: bool| -> Result<bool, crate::store::MutationError> {
            let kept = std::cell::Cell::new(true);
            store.mutate_computed(actor, Some(&pr.provider), |c| {
                let mut list = mutations.clone();
                if strip {
                    for m in list.iter_mut().filter(|m| m.entity == "issues") {
                        m.data.remove("assignee_id");
                    }
                    list.retain(|m| !(m.entity == "issues" && m.kind == "update" && m.data.is_empty()));
                }
                if let Some((issue, attachment)) = &auto
                    && !claim_auto_create(c, &pr.url, issue, &now)?
                {
                    list.retain(|m| m.id != *issue && m.id != *attachment);
                    kept.set(false);
                }
                Ok(list)
            })?;
            Ok(kept.get())
        };
        let kept = match pr.author_id.as_deref().map(|a| send(a, false)) {
            Some(Ok(kept)) => kept,
            _ => match send(&pr.actor, false) {
                Ok(kept) => kept,
                Err(_) => send(&pr.actor, true).map_err(|e| anyhow::anyhow!(e.message))?,
            },
        };
        if !kept {
            created_issue = None;
            linked.retain(|l| l["created"].is_null());
        }
        if let Some(id) = created_issue.as_ref().filter(|_| placeholder.is_some()) {
            let pr_json = json!({ "repo": pr.repo, "number": pr.number, "title": pr.title, "body": pr.body, "branch": pr.branch, "url": pr.url });
            store.with_conn(|c| -> rusqlite::Result<()> {
                if let Some(issue) = crate::store::read_row(c, &schema::ISSUES, id)? {
                    let ident = lookup::identifier(c, &issue);
                    for l in linked.iter_mut().filter(|l| l["created"].as_str() == Some(id)) {
                        l["issue"] = json!(ident);
                    }
                }
                crate::github_app::queue_draft(c, id, &pr_json, pr.author_id.as_deref())
            })?;
        }
    }
    let issue_ids: Vec<String> = targets.iter().filter(|(_, l, _)| !matches!(l, Link::Suggested | Link::Dismissed)).filter_map(|(i, _, _)| i["id"].as_str().map(str::to_string)).chain(created_issue.clone()).collect();
    // A semantic re-apply is not new pull request activity.
    if pr.semantic.is_none() {
        store.with_conn(|c| record_event(c, &now, &pr.provider, &pr.repo, &pr.event, Some(pr.number), &issue_ids, json!({ "url": pr.url, "state": state, "title": pr.title, "base": pr.base })))?;
    }
    Ok(json!({ "ok": true, "state": state, "linked": linked, "unlinked": deletes.len(), "author_id": pr.author_id }))
}

/// Which pull request attachments an event without the full pull request is about.
pub enum Select<'a> {
    Number(i64),
    /// Deployments name a branch or a commit.
    BranchOrSha { branch: Option<&'a str>, sha: Option<&'a str> },
}

/// Change the metadata of every attachment for one pull request (`patch` returns whether it
/// changed anything) and, when `restage`, move linked issues as the new metadata says.
pub fn refresh_pull_request(store: &Store, actor: &str, provider: &str, repo: &str, select: Select<'_>, restage: bool, patch: &dyn Fn(&mut Map<String, Json>) -> bool) -> anyhow::Result<Json> {
    let found = store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
        let all = rows(c, &schema::ATTACHMENTS, "WHERE kind = 'pull_request' AND json_extract(metadata, '$.provider') = ?1 AND json_extract(metadata, '$.repo') = ?2", [provider, repo])?;
        Ok(all
            .into_iter()
            .filter(|a| {
                let m = &a["metadata"];
                match &select {
                    Select::Number(n) => m["number"].as_i64() == Some(*n),
                    Select::BranchOrSha { branch, sha } => {
                        (branch.is_some() && m["branch"].as_str() == *branch) || (sha.is_some() && m["head_sha"].as_str() == *sha)
                    }
                }
            })
            .collect())
    })?;
    let mut mutations = vec![];
    let mut touched = vec![];
    store.with_conn(|c| -> anyhow::Result<()> {
        let mut updates: Vec<(Json, Json)> = vec![];
        for a in &found {
            let mut meta = a["metadata"].as_object().cloned().unwrap_or_default();
            if !patch(&mut meta) {
                continue;
            }
            let meta = Json::Object(meta);
            let mut data = Map::new();
            data.insert("metadata".into(), meta.clone());
            mutations.push(Mutation { mutation_id: None, entity: "attachments".into(), id: a["id"].as_str().unwrap_or_default().into(), kind: "update".into(), data });
            updates.push((a.clone(), meta));
        }
        for (a, meta) in &updates {
            let issue_id = a["issue_id"].as_str().unwrap_or_default();
            let Some(issue) = crate::store::read_row(c, &schema::ISSUES, issue_id)? else { continue };
            let moved = if restage { status_move(c, &issue, &[(a["url"].as_str().unwrap_or_default().to_string(), meta.clone())])? } else { None };
            if let Some(state_id) = &moved {
                let mut data = Map::new();
                data.insert("state_id".into(), json!(state_id));
                mutations.push(Mutation { mutation_id: None, entity: "issues".into(), id: issue_id.into(), kind: "update".into(), data });
            }
            touched.push(json!({ "issue": lookup::identifier(c, &issue), "moved_to": moved }));
        }
        Ok(())
    })?;
    if !mutations.is_empty() {
        store.mutate_connector(actor, connector_id(provider), &mutations).map_err(|e| anyhow::anyhow!(e.message))?;
    }
    let issue_ids: Vec<String> = found.iter().filter_map(|a| a["issue_id"].as_str().map(str::to_string)).collect();
    Ok(json!({ "ok": true, "updated": touched, "matched": found.len(), "issue_ids": issue_ids }))
}

// ---- commits -------------------------------------------------------------------------------

pub struct Commit {
    pub sha: String,
    pub message: String,
    pub url: String,
    pub author: Option<String>,
    pub timestamp: Option<String>,
}

/// Link commits whose messages carry a keyword ("Fixes TNG-12", "Part of TNG-3", "Refs
/// TNG-4") to those issues as `commit` attachments. Closing and contributing commits start an
/// issue that has not started; a closing commit on the default branch completes it (the
/// team's merged rule, else its first completed state).
pub fn apply_push(store: &Store, actor: &str, provider: &str, repo: &str, branch: &str, default_branch: &str, commits: &[Commit]) -> anyhow::Result<Json> {
    let on_default = !default_branch.is_empty() && branch == default_branch;
    let now = crate::time::format_ts(store.now_ms());
    let mut mutations: Vec<Mutation> = vec![];
    let mut linked = vec![];
    let mut issue_ids: Vec<String> = vec![];
    store.with_conn(|c| -> anyhow::Result<()> {
        // Where each issue will be after the commits so far, so two commits do not both move it.
        let mut planned: HashMap<String, String> = HashMap::new();
        for commit in commits {
            let refs = keyword_refs(&commit.message);
            let skip: Vec<(String, i64)> = refs.iter().filter(|r| r.2 == Keyword::Skip).map(|(k, n, _)| (k.clone(), *n)).collect();
            let mut seen: Vec<String> = vec![];
            for (key, number, kind) in &refs {
                let link = match kind {
                    Keyword::Close => Link::Closes,
                    Keyword::Contribute => Link::Contributes,
                    Keyword::Reference => Link::References,
                    Keyword::Skip => continue,
                };
                if skip.iter().any(|(k, n)| k == key && n == number) {
                    continue;
                }
                let Some(mut issue) = lookup::issue_by_number(c, key, *number).map_err(anyhow::Error::msg)? else { continue };
                let issue_id = issue["id"].as_str().unwrap_or_default().to_string();
                if seen.contains(&issue_id) {
                    continue;
                }
                seen.push(issue_id.clone());
                if let Some(s) = planned.get(&issue_id) {
                    issue["state_id"] = json!(s);
                }
                let title = commit.message.lines().next().unwrap_or_default().to_string();
                let short: String = commit.sha.chars().take(7).collect();
                let existing = rows(c, &schema::ATTACHMENTS, "WHERE kind = 'commit' AND url = ?1 AND issue_id = ?2", params![commit.url, issue_id])?.pop();
                let was_on_default = existing.as_ref().is_some_and(|a| a["metadata"]["on_default"].as_bool() == Some(true));
                let meta = json!({
                    "provider": provider,
                    "repo": repo,
                    "sha": commit.sha,
                    "branch": if was_on_default { existing.as_ref().map(|a| a["metadata"]["branch"].clone()).unwrap_or(json!(branch)) } else { json!(branch) },
                    "on_default": on_default || was_on_default,
                    "link": link.as_str(),
                    "author": commit.author,
                    "committed_at": commit.timestamp,
                });
                let mut data = Map::new();
                data.insert("title".into(), json!(title));
                data.insert("subtitle".into(), json!(format!("{repo} {short}")));
                data.insert("metadata".into(), meta);
                match &existing {
                    Some(a) => {
                        data.retain(|k, v| a.get(k) != Some(v));
                        if !data.is_empty() {
                            mutations.push(Mutation { mutation_id: None, entity: "attachments".into(), id: a["id"].as_str().unwrap_or_default().into(), kind: "update".into(), data });
                        }
                    }
                    None => {
                        data.insert("issue_id".into(), json!(issue_id));
                        data.insert("kind".into(), json!("commit"));
                        data.insert("url".into(), json!(commit.url));
                        mutations.push(Mutation { mutation_id: None, entity: "attachments".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data });
                    }
                }
                // Started on push; done once a closing commit is on the default branch.
                let team_id = issue["team_id"].as_str().unwrap_or_default().to_string();
                let current: Option<String> = c.query_row("SELECT type FROM workflow_states WHERE id = ?1", [issue["state_id"].as_str()], |r| r.get(0)).optional()?;
                let target = if on_default && link == Link::Closes {
                    target_state(c, &issue, link, "merged", Some(branch))?
                } else if link.moves() && matches!(current.as_deref(), Some("triage" | "backlog" | "unstarted")) {
                    match first_state(c, &team_id, "started")? {
                        Some(s) if movable(c, &issue, &s)? => Some(s),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(state_id) = &target {
                    planned.insert(issue_id.clone(), state_id.clone());
                    let mut data = Map::new();
                    data.insert("state_id".into(), json!(state_id));
                    mutations.push(Mutation { mutation_id: None, entity: "issues".into(), id: issue_id.clone(), kind: "update".into(), data });
                }
                if !issue_ids.contains(&issue_id) {
                    issue_ids.push(issue_id.clone());
                }
                linked.push(json!({ "issue": lookup::identifier(c, &issue), "commit": short, "link": link.as_str(), "moved_to": target }));
            }
        }
        Ok(())
    })?;
    if !mutations.is_empty() {
        store.mutate_connector(actor, connector_id(provider), &mutations).map_err(|e| anyhow::anyhow!(e.message))?;
    }
    if !linked.is_empty() {
        store.with_conn(|c| record_event(c, &now, provider, repo, "push.commits_linked", None, &issue_ids, json!({ "branch": branch, "on_default": on_default, "linked": linked })))?;
    }
    Ok(json!({ "ok": true, "branch": branch, "on_default": on_default, "linked": linked }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[(String, i64)]) -> Vec<String> {
        v.iter().map(|(k, n)| format!("{k}-{n}")).collect()
    }

    #[test]
    fn finds_word_bounded_identifiers() {
        assert_eq!(ids(&identifiers("sam/tng-12-fix")), ["TNG-12"]);
        assert_eq!(ids(&identifiers("TNG-12: Fix [APP-3] and tng-4_x")), ["TNG-12", "APP-3", "TNG-4"]);
        assert!(identifiers("prefixedTNG-12 TNG-12a TNG- -12").is_empty());
    }

    #[test]
    fn finds_closing_references() {
        assert_eq!(ids(&closing_identifiers("Fixes TNG-1, tng-2 and TNG-3. See TNG-4")), ["TNG-1", "TNG-2", "TNG-3"]);
        assert_eq!(ids(&closing_identifiers("closes: https://t.example/issue/TNG-6")), ["TNG-6"]);
        assert!(closing_identifiers("Relates to TNG-5; the fix is in TNG-7. Fix the bug in TNG-8 too").is_empty());
    }

    #[test]
    fn sorts_keywords_into_kinds() {
        let r = keyword_refs("Part of TNG-1 and TNG-2. Relates to TNG-3, refs TNG-4; skip TNG-5. Contributes to: TNG-6. ignore tng-7");
        let got: Vec<String> = r.iter().map(|(k, n, kind)| format!("{k}-{n}:{kind:?}")).collect();
        assert_eq!(
            got,
            [
                "TNG-1:Contribute",
                "TNG-2:Contribute",
                "TNG-3:Reference",
                "TNG-4:Reference",
                "TNG-5:Skip",
                "TNG-6:Contribute",
                "TNG-7:Skip"
            ]
        );
    }

    #[test]
    fn skip_beats_the_branch_and_keywords_beat_title_mentions() {
        let r = references("Relates to TNG-3: tidy up", "maya/tng-1-sync", "Fixes TNG-2. skip TNG-1");
        let links: Vec<String> = r.links.iter().map(|((k, n), l)| format!("{k}-{n}:{}", l.as_str())).collect();
        assert_eq!(links, ["TNG-2:closes", "TNG-1:mentions", "TNG-3:references"]);
        assert_eq!(ids(&r.skipped), ["TNG-1"]);
    }

    #[test]
    fn branch_patterns_match_whole_names() {
        assert!(branch_matches("staging", "staging"));
        assert!(!branch_matches("staging", "staging-2"));
        assert!(branch_matches("release/.*", "release/1.2"));
        assert!(!branch_matches("(", "("));
        let rules = json!({"merged": "done", "branches": [{"pattern": "staging", "states": {"merged": "qa", "open": null}}]});
        let m = rules.as_object().unwrap();
        assert_eq!(rule_for(m, "merged", Some("staging")), Some(Some("qa".into())));
        assert_eq!(rule_for(m, "open", Some("staging")), Some(None));
        assert_eq!(rule_for(m, "merged", Some("main")), Some(Some("done".into())));
        assert_eq!(rule_for(m, "draft", Some("staging")), None);
    }

    #[test]
    fn similarity_ignores_noise() {
        assert!(similarity("Speed up sync bootstrap", "Sync bootstrap is slow to speed") > 0.6);
        assert!(similarity("Fix the login button", "Dark mode colours") < 0.1);
        assert_eq!(similarity("TNG-12", "TNG-12"), 0.0);
    }

    #[test]
    fn finds_preview_links() {
        let body = "Deployed!\n\n| Name | Preview |\n| web | https://web-git-x.vercel.app |\n\nSee [Storybook Preview](https://sb.example.com/pr-7) or [docs](https://docs.example.com).";
        let mut found = previews_in(body, true);
        found.sort();
        assert_eq!(
            found,
            vec![
                ("Preview".to_string(), "https://web-git-x.vercel.app".to_string(), "vercel".to_string()),
                ("Storybook Preview".to_string(), "https://sb.example.com/pr-7".to_string(), "custom".to_string()),
            ]
        );
        // A person's bare URL is not a preview; only labelled ones are.
        assert_eq!(previews_in("try https://x.netlify.app", false), vec![]);
    }

    #[test]
    fn previews_expire_after_thirty_idle_days() {
        let mut meta = Map::new();
        assert!(merge_previews(&mut meta, &[("Preview".into(), "https://a.vercel.app".into(), "vercel".into())], "2026-11-01T00:00:00.000Z"));
        assert!(merge_previews(&mut meta, &[("Preview".into(), "https://b.pages.dev".into(), "cloudflare".into())], "2026-11-20T00:00:00.000Z"));
        assert_eq!(meta["previews"].as_array().unwrap().len(), 2);
        assert!(merge_previews(&mut meta, &[], "2026-12-05T00:00:00.000Z"), "a went idle for 34 days");
        let urls: Vec<&str> = meta["previews"].as_array().unwrap().iter().map(|p| p["url"].as_str().unwrap()).collect();
        assert_eq!(urls, ["https://b.pages.dev"]);
    }
}
