//! GitHub connector: `POST /api/github/webhook` receives a GitHub App's signed webhooks.
//!
//! - `installation` / `installation_repositories` keep `github_installations` up to date.
//! - `pull_request` and `pull_request_review` link pull requests to issues whose identifier
//!   appears in the branch name or title, or after a keyword in the title or body
//!   (`codehost.rs`). Each linked issue gets a `pull_request` attachment with the PR's
//!   state, reviewers and labels, and the team's PR status rules move the issue.
//! - `check_suite` / `check_run` record each suite's and run's checks for the PR's head commit
//!   (ready to merge), and `deployment_status` (non-production environments) and
//!   `issue_comment` collect deploy previews.
//! - `push` links commits whose messages carry a keyword.
//! - Releases (releases.rs): a merged pull request's issues join releases carrying its merge
//!   commit; a push to, or a production deployment of, a release pipeline's branch records the
//!   commit on the pipeline's release with the issues it ships.
//!
//! Every write is a `Store::mutate` batch by the system "GitHub" user, so it syncs like any
//! other change. See docs/integrations/github.md.

use crate::compat::CompatState;
use crate::compat::db::rows;
use crate::codehost;
use crate::schema;
use crate::store::{Ctx, Store, record};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use hmac::{Hmac, Mac};
use rusqlite::{Transaction, params};
use serde_json::{Map, Value as Json, json};
use sha2::Sha256;

/// Fixed id of the system user that GitHub's changes are attributed to.
pub const GITHUB_USER_ID: &str = "system-github";


fn reply(status: StatusCode, body: Json) -> Response {
    (status, axum::Json(body)).into_response()
}

pub async fn webhook(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    // The server-wide secret (github.com), and each registered app's own (github_app.rs).
    let env_secret = st.config.github_webhook_secret.clone().filter(|s| !s.is_empty());
    let hosts = crate::github_app::hosts(&st.store).unwrap_or_default();
    if env_secret.is_none() && hosts.is_empty() {
        return reply(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": { "message": "GitHub webhooks are not configured: register a GitHub App in Settings › Integrations or set TANGENT_GITHUB_WEBHOOK_SECRET" } }),
        );
    }
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    let Some(signature) = header("x-hub-signature-256") else {
        return reply(StatusCode::UNAUTHORIZED, json!({ "error": { "message": "missing X-Hub-Signature-256" } }));
    };
    // Verify the exact bytes GitHub signed before reading anything from them.
    let enterprise = header("x-github-enterprise-host");
    let Some(origin) = crate::github_app::verify_delivery(&hosts, env_secret.as_deref(), enterprise.as_deref(), &body, &signature) else {
        return reply(StatusCode::UNAUTHORIZED, json!({ "error": { "message": "signature does not match" } }));
    };
    let event = header("x-github-event").unwrap_or_default();
    let payload: Json = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(e) => return reply(StatusCode::BAD_REQUEST, json!({ "error": { "message": format!("body is not JSON: {e}") } })),
    };
    let store = st.store.clone();
    match tokio::task::spawn_blocking(move || handle_event_from(&store, &origin, &event, &payload)).await {
        Ok(Ok(summary)) => reply(StatusCode::OK, summary),
        Ok(Err(e)) => {
            tracing::warn!("GitHub webhook failed: {e}");
            reply(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": { "message": e.to_string() } }))
        }
        Err(e) => reply(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": { "message": e.to_string() } })),
    }
}

/// Check `sha256=<hex>` (GitHub's `X-Hub-Signature-256`) against HMAC-SHA256 of `body`, in
/// constant time.
pub fn verify(secret: &str, body: &[u8], header: &str) -> bool {
    let Some(hex) = header.trim().strip_prefix("sha256=") else { return false };
    let Some(expected) = decode_hex(hex) else { return false };
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(body);
    mac.verify_slice(&expected).is_ok()
}

/// The `X-Hub-Signature-256` value for `body`, as GitHub computes it.
pub fn sign(secret: &str, body: &[u8]) -> String {
    format!("sha256={}", crate::compat::webhooks::sign(secret, body))
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// Deliveries are applied one at a time: each reads existing attachments before writing, and
/// GitHub often sends several events for one pull request at once.
static APPLYING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Apply one verified webhook delivery from github.com. Returns a short summary of what changed.
pub fn handle_event(store: &Store, event: &str, payload: &Json) -> anyhow::Result<Json> {
    handle_event_from(store, &crate::github_app::Origin::default(), event, payload)
}

/// Apply one verified delivery from `origin` (github.com, a ghe.com domain or an Enterprise
/// Server host).
pub fn handle_event_from(store: &Store, origin: &crate::github_app::Origin, event: &str, payload: &Json) -> anyhow::Result<Json> {
    let _one_at_a_time = APPLYING.lock().unwrap_or_else(|e| e.into_inner());
    if event != "ping" {
        // Every op the connector writes names this user, so it must exist first.
        store.ensure_system_user(GITHUB_USER_ID, "GitHub", "#24292F")?;
    }
    let out = match event {
        "ping" => Ok(json!({ "ok": true, "event": "ping" })),
        "installation" => installation(store, origin, payload),
        "installation_repositories" => installation_repositories(store, origin, payload),
        "pull_request" | "pull_request_review" => pull_request(store, origin, event, payload),
        "check_suite" | "check_run" => checks(store, event, payload),
        "deployment_status" => deployment_status(store, payload),
        "issue_comment" if payload["issue"]["pull_request"].is_null() => crate::github_issues::on_comment(store, origin, payload),
        "issue_comment" => issue_comment(store, payload),
        // Pull request trigger activity for automations (AUTO-14, automations/pr_facts.rs).
        "pull_request_review_comment" | "pull_request_review_thread" => crate::automations::pr_facts::on_review_activity(store, event, payload),
        // GitHub Issues sync (github_issues.rs).
        "issues" => crate::github_issues::on_issues(store, origin, payload),
        "sub_issues" => crate::github_issues::on_sub_issues(store, origin, payload),
        "push" => push(store, origin, payload),
        other => Ok(json!({ "ok": true, "ignored": other })),
    };
    // Reviews (reviews.rs): what GitHub says about the pull request, each person's list,
    // snoozes and review notifications.
    // The primary handler has committed by now. If the Reviews part fails, the delivery still
    // succeeds (a redelivery would run the primary handler again): the failure is logged and
    // queued to run again in the background (`reviews::run_pending`).
    let mut out = out?;
    match crate::reviews::on_event(store, origin, event, payload) {
        Ok(reviews) if !reviews.is_null() => out["reviews"] = reviews,
        Ok(_) => {}
        Err(e) => {
            let queued = crate::reviews::queue_retry(store, origin, event, payload);
            tracing::warn!("GitHub {event}: the reviews projection failed ({e}); queued for retry: {}", queued.is_ok());
            out["reviews"] = json!({ "error": e.to_string(), "retry": queued.is_ok() });
        }
    }
    Ok(out)
}

// ---- installations -----------------------------------------------------------------------

fn repo_entry(r: &Json) -> Json {
    json!({ "id": r["id"], "full_name": r["full_name"], "private": r["private"].as_bool().unwrap_or(false) })
}

/// The installation `installation_id` on `host` (installation ids are unique per host only).
fn installation_row(tx: &Transaction<'_>, host: &str, installation_id: i64) -> rusqlite::Result<Option<Json>> {
    Ok(rows(tx, &schema::GITHUB_INSTALLATIONS, "WHERE installation_id = ?1 AND COALESCE(host, 'github.com') = ?2", rusqlite::params![installation_id, host])?.pop())
}

/// Insert or update an installation from a payload's `installation` object. `repos`, when
/// given, replaces the repository list.
fn upsert_installation(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, host: &str, inst: &Json, repos: Option<Vec<Json>>) -> rusqlite::Result<String> {
    let installation_id = inst["id"].as_i64().unwrap_or_default();
    let login = inst["account"]["login"].as_str().unwrap_or_default();
    let account_type = inst["account"]["type"].as_str();
    let selection = inst["repository_selection"].as_str().unwrap_or("selected");
    let suspended = inst["suspended_at"].as_str();
    let id = match installation_row(tx, host, installation_id)? {
        Some(row) => {
            let id = row["id"].as_str().unwrap_or_default().to_string();
            let repos = repos.map(Json::Array).unwrap_or_else(|| row["repositories"].clone());
            tx.execute(
                "UPDATE github_installations SET account_login = ?1, account_type = ?2, repository_selection = ?3, repositories = ?4, suspended_at = ?5, updated_at = ?6 WHERE id = ?7",
                params![login, account_type, selection, repos.to_string(), suspended, ctx.ts, id],
            )?;
            id
        }
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            let repos = Json::Array(repos.unwrap_or_default());
            tx.execute(
                "INSERT INTO github_installations (id, installation_id, account_login, account_type, repository_selection, repositories, suspended_at, created_at, updated_at, host) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)",
                params![id, installation_id, login, account_type, selection, repos.to_string(), suspended, ctx.ts, host],
            )?;
            id
        }
    };
    tx.execute("UPDATE github_installations SET host = ?1 WHERE id = ?2 AND host IS NOT ?1", params![host, id])?;
    record(tx, ctx, &schema::GITHUB_INSTALLATIONS, &id, None)?;
    Ok(id)
}

/// Publish one complete github.com snapshot to replicas, leaving enterprise hosts alone.
pub(crate) fn sync_installations(store: &Store, user: &str, host_id: &str, snapshot: &[(Json, Vec<Json>)]) -> anyhow::Result<()> {
    let _guard = APPLYING.lock().unwrap_or_else(|e| e.into_inner());
    store.ensure_system_user(GITHUB_USER_ID, "GitHub", "#24292F")?;
    store.write_internal(GITHUB_USER_ID, |tx, ctx| {
        if !crate::auth::role_of(tx, user)?.is_some_and(|role| crate::access::is_admin_role(&role))
            || !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM integration_connections WHERE id=?1 AND provider='github' AND account='github.com' AND user_id IS NULL)",
                [host_id],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        let existing = rows(tx, &schema::GITHUB_INSTALLATIONS, "WHERE COALESCE(host, 'github.com') = 'github.com'", [])?;
        for row in existing {
            if !snapshot.iter().any(|(i, _)| i["id"] == row["installation_id"]) {
                let id = row["id"].as_str().unwrap_or_default();
                tx.execute("DELETE FROM github_installations WHERE id=?1", [id])?;
                record(tx, ctx, &schema::GITHUB_INSTALLATIONS, id, None)?;
            }
        }
        for (inst, repos) in snapshot {
            upsert_installation(tx, ctx, "github.com", inst, Some(repos.iter().map(repo_entry).collect()))?;
        }
        Ok(())
    })
}

fn installation(store: &Store, origin: &crate::github_app::Origin, payload: &Json) -> anyhow::Result<Json> {
    let action = payload["action"].as_str().unwrap_or_default().to_string();
    let inst = payload["installation"].clone();
    let installation_id = inst["id"].as_i64().ok_or_else(|| anyhow::anyhow!("payload has no installation.id"))?;
    let repos: Option<Vec<Json>> = payload["repositories"].as_array().map(|list| list.iter().map(repo_entry).collect());
    store.write_internal(GITHUB_USER_ID, |tx, ctx| {
        if action == "deleted" {
            if let Some(row) = installation_row(tx, &origin.domain, installation_id)? {
                let id = row["id"].as_str().unwrap_or_default().to_string();
                tx.execute("DELETE FROM github_installations WHERE id = ?1", [&id])?;
                record(tx, ctx, &schema::GITHUB_INSTALLATIONS, &id, None)?;
            }
            return Ok(());
        }
        // created, suspend, unsuspend, new_permissions_accepted: the payload carries the
        // installation's current state (`suspended_at` included).
        upsert_installation(tx, ctx, &origin.domain, &inst, repos)?;
        Ok(())
    })?;
    Ok(json!({ "ok": true, "installation": installation_id, "action": action }))
}

fn installation_repositories(store: &Store, origin: &crate::github_app::Origin, payload: &Json) -> anyhow::Result<Json> {
    let mut inst = payload["installation"].clone();
    let installation_id = inst["id"].as_i64().ok_or_else(|| anyhow::anyhow!("payload has no installation.id"))?;
    if let Some(sel) = payload["repository_selection"].as_str() {
        inst["repository_selection"] = json!(sel);
    }
    let added: Vec<Json> = payload["repositories_added"].as_array().into_iter().flatten().map(repo_entry).collect();
    let removed: Vec<i64> = payload["repositories_removed"].as_array().into_iter().flatten().filter_map(|r| r["id"].as_i64()).collect();
    let count = store.write_internal(GITHUB_USER_ID, |tx, ctx| {
        let mut repos: Vec<Json> = installation_row(tx, &origin.domain, installation_id)?.and_then(|r| r["repositories"].as_array().cloned()).unwrap_or_default();
        repos.retain(|r| r["id"].as_i64().is_none_or(|id| !removed.contains(&id)));
        for r in added {
            if !repos.iter().any(|x| x["id"] == r["id"]) {
                repos.push(r);
            }
        }
        let n = repos.len();
        upsert_installation(tx, ctx, &origin.domain, &inst, Some(repos))?;
        Ok(n)
    })?;
    Ok(json!({ "ok": true, "installation": installation_id, "repositories": count }))
}

// ---- pull requests, reviews, checks, deployments, comments and pushes --------------------
//
// Linking and status rules are host-independent (`codehost.rs`); this part reads GitHub's
// payloads into them.

fn repo_of(payload: &Json) -> String {
    payload["repository"]["full_name"].as_str().unwrap_or_default().to_string()
}

fn label_names(pr: &Json) -> Vec<String> {
    pr["labels"].as_array().into_iter().flatten().filter_map(|l| l["name"].as_str().map(str::to_string)).collect()
}

fn login_avatar(list: &Json, key: &str) -> Vec<(String, Option<String>)> {
    list.as_array().into_iter().flatten().filter_map(|u| Some((u[key].as_str()?.to_string(), u["avatar_url"].as_str().map(str::to_string)))).collect()
}

/// The PR's state as Tangent shows it: draft, open, review_requested, changes_requested,
/// approved, merged, closed. `meta` already holds this event's reviewers.
fn pr_state(payload: &Json, meta: &Map<String, Json>, previous: Option<&Map<String, Json>>, merge_label: &str) -> &'static str {
    let pr = &payload["pull_request"];
    if pr["merged"].as_bool() == Some(true) || pr["merged_at"].is_string() {
        return "merged";
    }
    if pr["state"] == "closed" {
        // A custom merge queue merges outside GitHub, closes the PR and labels it.
        let queued = label_names(pr).iter().any(|l| l.eq_ignore_ascii_case(merge_label));
        return if queued { "merged" } else { "closed" };
    }
    if pr["draft"].as_bool() == Some(true) {
        return "draft";
    }
    let reviewers: Vec<&Json> = meta.get("reviewers").and_then(Json::as_array).into_iter().flatten().filter(|r| !r["team"].as_bool().unwrap_or(false)).collect();
    if reviewers.iter().any(|r| r["state"] == "changes_requested") {
        return "changes_requested";
    }
    if reviewers.iter().any(|r| r["state"] == "approved") {
        return "approved";
    }
    // Attachments from before reviewers were tracked: an approved PR stays approved until
    // someone asks for review again or it goes back to draft.
    let resets = matches!(payload["action"].as_str(), Some("review_requested" | "converted_to_draft" | "reopened" | "ready_for_review"));
    if reviewers.is_empty() && previous.and_then(|p| p.get("state")).and_then(Json::as_str) == Some("approved") && !resets {
        return "approved";
    }
    let requested = pr["requested_reviewers"].as_array().is_some_and(|a| !a.is_empty()) || pr["requested_teams"].as_array().is_some_and(|a| !a.is_empty());
    if requested { "review_requested" } else { "open" }
}

/// `pull_request` and `pull_request_review` events.
fn pull_request(store: &Store, origin: &crate::github_app::Origin, event: &str, payload: &Json) -> anyhow::Result<Json> {
    let pr = &payload["pull_request"];
    let url = pr["html_url"].as_str().filter(|u| !u.is_empty()).ok_or_else(|| anyhow::anyhow!("payload has no pull_request.html_url"))?.to_string();
    let repo = repo_of(payload);
    let action = payload["action"].as_str().unwrap_or_default();
    let review_state = payload["review"]["state"].as_str().map(str::to_ascii_lowercase);
    let settings = store.with_conn(codehost::Settings::read)?;
    let queued = label_names(pr).iter().any(|l| l.eq_ignore_ascii_case(&settings.merge_label));
    // The pull request as it is after this change, for automation filters (AUTO-15).
    store.with_conn(|c| crate::automations::pr_facts::remember_github(c, &repo, pr))?;
    let event_name = match (event, &review_state) {
        ("pull_request_review", Some(s)) if action == "submitted" => format!("review.{s}"),
        // A GitHub team asked (or no longer asked) for review: its own trigger (AUTO-14).
        (_, _) if matches!(action, "review_requested" | "review_request_removed") && payload["requested_team"].is_object() => format!("pull_request.team_{action}"),
        ("pull_request_review", _) => format!("review.{action}"),
        _ if action == "closed" && (pr["merged"].as_bool() == Some(true) || queued) => "pull_request.merged".into(),
        _ => format!("pull_request.{action}"),
    };
    // Whoever connected this GitHub account (account.rs) is the author; otherwise the GitHub user.
    let author_id = store.with_conn(|c| crate::account::linked_github_user(c, &pr["user"]))?;
    let info = codehost::PullRequest {
        provider: "github".into(),
        actor: GITHUB_USER_ID.into(),
        author_id: author_id.clone(),
        url,
        repo: repo.clone(),
        number: pr["number"].as_i64().unwrap_or_default(),
        title: pr["title"].as_str().unwrap_or_default().into(),
        body: pr["body"].as_str().unwrap_or_default().into(),
        branch: pr["head"]["ref"].as_str().unwrap_or_default().into(),
        base: pr["base"]["ref"].as_str().unwrap_or_default().into(),
        author: pr["user"]["login"].as_str().map(str::to_string),
        updated_at: pr["updated_at"].as_str().unwrap_or_default().into(),
        event: event_name,
        semantic: None,
    };
    let build = |previous: Option<&Map<String, Json>>| -> Map<String, Json> {
        let mut meta = Map::new();
        // Review and check state carry over from earlier events. Checks and mergeability belong
        // to one commit: a new head (a push, `synchronize`) starts them over.
        let new_head = match (previous.and_then(|p| p.get("head_sha")).and_then(Json::as_str), pr["head"]["sha"].as_str()) {
            (Some(old), Some(new)) => old != new,
            _ => false,
        };
        for key in ["reviewers", "checks", "check_suites", "checks_sha", "mergeable_state"] {
            if new_head && key != "reviewers" {
                // Null, not left out: keys `build` leaves out keep their old value.
                meta.insert(key.into(), Json::Null);
                continue;
            }
            if let Some(v) = previous.and_then(|p| p.get(key)) {
                meta.insert(key.into(), v.clone());
            }
        }
        // The review first: GitHub drops a reviewer from the requested list once they review,
        // and their entry should stay where it is with its new state.
        if event == "pull_request_review" {
            let login = payload["review"]["user"]["login"].as_str().unwrap_or_default();
            let state = match (action, review_state.as_deref()) {
                ("dismissed", _) => Some("dismissed"),
                ("submitted", Some(s @ ("approved" | "changes_requested" | "commented"))) => Some(s),
                _ => None,
            };
            if let Some(state) = state.filter(|_| !login.is_empty()) {
                codehost::record_review(&mut meta, login, payload["review"]["user"]["avatar_url"].as_str(), state);
            }
        }
        let requested = codehost::Requested { people: login_avatar(&pr["requested_reviewers"], "login"), teams: login_avatar(&pr["requested_teams"], "slug") };
        codehost::sync_requested(&mut meta, &requested);
        if let Some(m) = pr["mergeable_state"].as_str().filter(|m| *m != "unknown") {
            meta.insert("mergeable_state".into(), json!(m));
        }
        let state = pr_state(payload, &meta, previous, &settings.merge_label);
        let labels = label_names(pr);
        let queued = state == "merged" && pr["merged"].as_bool() != Some(true) && pr["merged_at"].is_null();
        for (k, v) in [
            ("provider", json!("github")),
            ("repo", json!(repo)),
            ("number", pr["number"].clone()),
            ("state", json!(state)),
            ("author", pr["user"]["login"].clone()),
            ("author_avatar", pr["user"]["avatar_url"].clone()),
            ("author_id", json!(author_id)),
            ("branch", pr["head"]["ref"].clone()),
            ("base", pr["base"]["ref"].clone()),
            ("head_sha", pr["head"]["sha"].clone()),
            // The commit the merge made (releases.rs: a release carrying it takes the issues).
            ("merge_sha", pr["merge_commit_sha"].clone()),
            ("labels", json!(labels)),
            ("merged_at", if queued { pr["closed_at"].clone() } else { pr["merged_at"].clone() }),
            ("merged_by_queue", json!(queued)),
            ("closed_at", pr["closed_at"].clone()),
            ("updated_at", pr["updated_at"].clone()),
            ("pr_id", pr["id"].clone()),
            ("installation_id", payload["installation"]["id"].clone()),
            ("host", json!(origin.domain)),
        ] {
            meta.insert(k.into(), v);
        }
        meta
    };
    let mut out = codehost::apply_pull_request(store, &info, &build)?;
    let merged = pr["merged"].as_bool() == Some(true) || pr["merged_at"].is_string();
    if merged && let Some(sha) = pr["merge_commit_sha"].as_str() {
        out["releases"] = json!(crate::releases::on_pull_request_merged(store, GITHUB_USER_ID, &repo, sha)?);
    }
    if matches!(action, "labeled" | "unlabeled") {
        out["label"] = payload["label"]["name"].clone();
        let now = crate::time::format_ts(store.now_ms());
        // Label changes are automation triggers on their own: record which label.
        store.with_conn(|c| {
            codehost::record_event(c, &now, "github", &repo, &format!("pull_request.{action}.label"), pr["number"].as_i64(), &[], json!({ "label": payload["label"]["name"], "url": info.url }))
        })?;
    }
    Ok(out)
}

/// One check's state from a payload's `status` and `conclusion`: `success`, `failure` or
/// `pending`; `None` for a conclusion that says nothing about the code (`stale`).
fn check_state(status: &str, conclusion: Option<&str>) -> Option<&'static str> {
    match (status, conclusion) {
        ("completed", Some("success" | "neutral" | "skipped")) => Some("success"),
        ("completed", Some("stale")) => None,
        ("completed", _) => Some("failure"),
        _ => Some("pending"),
    }
}

/// The overall state of several: failure if any failed, pending if any is still running,
/// success only when every one succeeded. `None` when there are none.
fn combine<'a>(states: impl IntoIterator<Item = &'a str>) -> Option<&'static str> {
    let mut out = None;
    for s in states {
        out = match (out, s) {
            (_, "failure") | (Some("failure"), _) => Some("failure"),
            (_, "pending") | (Some("pending"), _) => Some("pending"),
            _ => Some("success"),
        };
    }
    out
}

/// The overall checks state of `metadata.check_suites`: each suite is its own conclusion (from
/// `check_suite` `completed`) together with its runs (`check_run`).
pub fn checks_overall(suites: &Map<String, Json>) -> Option<&'static str> {
    let per_suite: Vec<&'static str> = suites
        .values()
        .filter_map(|suite| {
            let runs = suite["runs"].as_object().into_iter().flat_map(|r| r.values()).filter_map(Json::as_str);
            combine(suite["state"].as_str().into_iter().chain(runs))
        })
        .collect();
    combine(per_suite)
}

/// `check_suite` and `check_run`: the checks of the PR's current head commit, per suite and
/// per run. A GitHub App with Checks read receives `check_suite` `completed` and `check_run`
/// `created` / `completed` (with `status` queued or in progress until then); `requested` and
/// `rerequested` go only to the app that owns the suite, but are read the same way. Checks of
/// another commit than the PR's head are ignored, and a new head (`synchronize`) starts over
/// (`pull_request`). Approved PRs whose checks pass count as ready to merge.
fn checks(store: &Store, event: &str, payload: &Json) -> anyhow::Result<Json> {
    let (item, suite) = if event == "check_suite" { (&payload["check_suite"], &payload["check_suite"]) } else { (&payload["check_run"], &payload["check_run"]["check_suite"]) };
    let Some(state) = check_state(item["status"].as_str().unwrap_or_default(), item["conclusion"].as_str()) else {
        return Ok(json!({ "ok": true, "ignored": "stale check" }));
    };
    // A suite by its id; without one (older payloads), by the app that runs it.
    let suite_key = suite["id"]
        .as_i64()
        .map(|id| id.to_string())
        .or_else(|| item["app"]["slug"].as_str().map(|a| format!("app:{a}")))
        .unwrap_or_else(|| "checks".into());
    let run_name = (event == "check_run").then(|| item["name"].as_str().unwrap_or("check").to_string());
    let repo = repo_of(payload);
    let numbers: Vec<i64> = item["pull_requests"].as_array().or(suite["pull_requests"].as_array()).into_iter().flatten().filter_map(|p| p["number"].as_i64()).collect();
    let sha = item["head_sha"].as_str().or(suite["head_sha"].as_str());
    let mut results = vec![];
    let patch = |m: &mut Map<String, Json>| -> bool {
        // Checks of an older (or other) commit say nothing about the PR as it is now.
        if let (Some(sha), Some(head)) = (sha, m.get("head_sha").and_then(Json::as_str))
            && sha != head
        {
            return false;
        }
        let before = (m.get("check_suites").cloned(), m.get("checks").cloned());
        let mut suites = m.get("check_suites").and_then(Json::as_object).cloned().unwrap_or_default();
        let entry = suites.entry(suite_key.clone()).or_insert_with(|| json!({}));
        if let Some(app) = item["app"]["slug"].as_str() {
            entry["app"] = json!(app);
        }
        match &run_name {
            Some(name) => {
                if entry.get("runs").is_none_or(|r| !r.is_object()) {
                    entry["runs"] = json!({});
                }
                entry["runs"][name] = json!(state);
                // A run starting again means its suite is no longer finished.
                if state == "pending" {
                    entry["state"] = Json::Null;
                }
            }
            None => {
                entry["state"] = json!(state);
                // A finished suite has no running checks left: a run whose end we missed is over.
                if state != "pending"
                    && let Some(runs) = entry.get_mut("runs").and_then(Json::as_object_mut)
                {
                    runs.retain(|_, v| v.as_str() != Some("pending"));
                }
            }
        }
        let overall = checks_overall(&suites);
        m.insert("check_suites".into(), Json::Object(suites));
        match overall {
            Some(o) => m.insert("checks".into(), json!(o)),
            None => m.remove("checks"),
        };
        if let Some(sha) = sha {
            m.insert("checks_sha".into(), json!(sha));
        }
        (m.get("check_suites").cloned(), m.get("checks").cloned()) != before
    };
    if numbers.is_empty() {
        results.push(codehost::refresh_pull_request(store, GITHUB_USER_ID, "github", &repo, codehost::Select::BranchOrSha { branch: None, sha }, true, &patch)?);
    }
    for n in &numbers {
        results.push(codehost::refresh_pull_request(store, GITHUB_USER_ID, "github", &repo, codehost::Select::Number(*n), true, &patch)?);
    }
    // Checks passed or failed as a whole: an automation trigger (AUTO-14).
    let fired = crate::automations::pr_facts::track_checks(store, &repo, &numbers, sha, &patch)?;
    Ok(json!({ "ok": true, "check": state, "suite": suite_key, "results": results, "automation_events": fired }))
}

/// Whether a deployment environment is a preview: anything named like preview or staging, and
/// otherwise anything that is not production (`production`, `prod`, `live`, or GitHub's
/// `production_environment` flag).
pub fn preview_environment(name: &str, production_flag: bool) -> bool {
    let n = name.to_ascii_lowercase();
    if n.contains("preview") || n.contains("staging") {
        return true;
    }
    let words: Vec<&str> = n.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    !production_flag && !words.iter().any(|w| matches!(*w, "production" | "prod" | "live"))
}

/// `deployment_status`: a successful deployment of a PR's branch or commit to a preview
/// environment, with a URL, is a preview of it. Production deployments are not, and neither is
/// a deployment of a merged PR's head commit made after the merge (the code shipping).
fn deployment_status(store: &Store, payload: &Json) -> anyhow::Result<Json> {
    let ds = &payload["deployment_status"];
    if ds["state"] != "success" {
        return Ok(json!({ "ok": true, "ignored": "deployment not successful" }));
    }
    let dep = &payload["deployment"];
    let environment = ds["environment"].as_str().or(dep["environment"].as_str()).unwrap_or("Preview");
    if !preview_environment(environment, dep["production_environment"].as_bool() == Some(true)) {
        // The code shipping: release pipelines following the deployed branch record its commit
        // (releases.rs).
        let releases = match (dep["ref"].as_str(), dep["sha"].as_str()) {
            (Some(branch), Some(sha)) => crate::releases::on_code_event(store, GITHUB_USER_ID, &repo_of(payload), branch, sha, &[])?,
            _ => vec![],
        };
        return Ok(json!({ "ok": true, "ignored": "production deployment", "releases": releases }));
    }
    let Some(url) = ds["environment_url"].as_str().or(ds["target_url"].as_str()).filter(|u| u.starts_with("https://")) else {
        return Ok(json!({ "ok": true, "ignored": "deployment has no https URL" }));
    };
    let label = if environment.to_ascii_lowercase().contains("preview") { environment.to_string() } else { format!("{environment} Preview") };
    let provider = codehost::preview_provider(url).unwrap_or("custom");
    let found = vec![(label, url.to_string(), provider.to_string())];
    let now = crate::time::format_ts(store.now_ms());
    let sha = dep["sha"].as_str();
    let deployed_at = ds["created_at"].as_str().or(dep["created_at"].as_str()).map(str::to_string);
    let select = codehost::Select::BranchOrSha { branch: dep["ref"].as_str(), sha };
    codehost::refresh_pull_request(store, GITHUB_USER_ID, "github", &repo_of(payload), select, false, &|m| {
        let merged = m.get("state").and_then(Json::as_str) == Some("merged");
        let head = sha.is_some() && m.get("head_sha").and_then(Json::as_str) == sha;
        let after_merge = match (deployed_at.as_deref(), m.get("merged_at").and_then(Json::as_str)) {
            (Some(d), Some(at)) => crate::time::parse_ts(d).zip(crate::time::parse_ts(at)).is_none_or(|(d, at)| d >= at),
            _ => true,
        };
        if merged && head && after_merge {
            return false;
        }
        codehost::merge_previews(m, &found, &now)
    })
}

/// `issue_comment` on a pull request: preview links a deploy bot posts, or "...Preview" links
/// anyone posts.
fn issue_comment(store: &Store, payload: &Json) -> anyhow::Result<Json> {
    if payload["issue"]["pull_request"].is_null() || !matches!(payload["action"].as_str(), Some("created" | "edited")) {
        return Ok(json!({ "ok": true, "ignored": "not a new comment on a pull request" }));
    }
    // New comments are an automation trigger (AUTO-14).
    crate::automations::pr_facts::on_issue_comment(store, payload)?;
    let bot = payload["comment"]["user"]["type"] == "Bot" || payload["comment"]["user"]["login"].as_str().is_some_and(|l| l.ends_with("[bot]"));
    let found = codehost::previews_in(payload["comment"]["body"].as_str().unwrap_or_default(), bot);
    if found.is_empty() {
        return Ok(json!({ "ok": true, "previews": 0 }));
    }
    let now = crate::time::format_ts(store.now_ms());
    let number = payload["issue"]["number"].as_i64().unwrap_or_default();
    let mut out = codehost::refresh_pull_request(store, GITHUB_USER_ID, "github", &repo_of(payload), codehost::Select::Number(number), false, &|m| codehost::merge_previews(m, &found, &now))?;
    out["previews"] = json!(found.len());
    Ok(out)
}

/// `push`: commits whose messages carry a keyword link to their issues. Only from the one
/// organization commit linking follows, and never on GitHub Enterprise Server (github_app.rs).
fn push(store: &Store, origin: &crate::github_app::Origin, payload: &Json) -> anyhow::Result<Json> {
    let Some(branch) = payload["ref"].as_str().and_then(|r| r.strip_prefix("refs/heads/")) else {
        return Ok(json!({ "ok": true, "ignored": "not a branch push" }));
    };
    if let Err(why) = crate::github_app::commits_allowed(store, origin, payload["installation"]["id"].as_i64())? {
        return Ok(json!({ "ok": true, "ignored": why }));
    }
    let commits: Vec<codehost::Commit> = payload["commits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            Some(codehost::Commit {
                sha: c["id"].as_str()?.to_string(),
                message: c["message"].as_str().unwrap_or_default().to_string(),
                url: c["url"].as_str()?.to_string(),
                author: c["author"]["username"].as_str().or(c["author"]["name"].as_str()).map(str::to_string),
                timestamp: c["timestamp"].as_str().map(str::to_string),
            })
        })
        .collect();
    let default_branch = payload["repository"]["default_branch"].as_str().unwrap_or("main");
    let repo = repo_of(payload);
    let mut out = codehost::apply_push(store, GITHUB_USER_ID, "github", &repo, branch, default_branch, &commits)?;
    // Release pipelines following this branch record the pushed head and what it ships.
    if let Some(head) = payload["after"].as_str() {
        let shas: Vec<String> = commits.iter().map(|c| c.sha.clone()).collect();
        // The files each commit touched, for pipelines with path filters (RLS-16).
        let files: std::collections::HashMap<String, Vec<String>> = payload["commits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| ["added", "modified", "removed"].iter().any(|k| c[*k].is_array()))
            .filter_map(|c| {
                let all = ["added", "modified", "removed"].iter().flat_map(|k| c[*k].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string)).collect();
                Some((c["id"].as_str()?.to_string(), all))
            })
            .collect();
        out["releases"] = json!(crate::releases::on_code_event_files(store, GITHUB_USER_ID, &repo, branch, head, &shas, &files)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_signatures() {
        let body = br#"{"zen":"hi"}"#;
        let sig = sign("s3cret", body);
        assert!(verify("s3cret", body, &sig));
        assert!(!verify("other", body, &sig));
        assert!(!verify("s3cret", b"{}", &sig));
        assert!(!verify("s3cret", body, "sha256=zz"));
        assert!(!verify("s3cret", body, sig.trim_start_matches("sha256=")));
    }
}
