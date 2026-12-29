//! The outbound poster: follows the op log (like webhook delivery) and posts to chat what was
//! asked for. It never runs on the request path.
//!
//! - **Synced threads**: a new comment on an issue goes to each of its synced threads, under the
//!   author's name (a comment that came from that thread is skipped: `chat_messages`).
//! - **Close-out**: when an issue with a synced thread is completed, canceled or marked as a
//!   duplicate, the thread is told; when an issue another one duplicates closes, the duplicate's
//!   threads are told too.
//! - **Channels** (`chat_subscriptions`): a team's new issues, status changes, comments and
//!   project updates; a project's issues, updates and status; an initiative's updates, status
//!   and added projects. Each route lists the events it wants.
//! - **Personal notifications**: a new inbox notification for someone who linked their chat
//!   account and turned on direct messages becomes a DM from the bot.
//!
//! Status changes are told apart from other edits with `chat_seen_states` (the last status seen
//! per issue, project and initiative), seeded from the database when the poster starts.

use super::Person;
use super::Platform;
use super::slack::{CLIENT_ID, SLACK_USER_ID, Slack};
use crate::Store;
use crate::compat::Config;
use crate::store::Op;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value as Json;
use std::collections::HashMap;
use std::sync::Arc;

/// One message to post.
#[derive(Clone, Debug, PartialEq)]
pub struct Planned {
    pub provider: String,
    pub workspace: String,
    pub channel: String,
    pub thread: Option<String>,
    /// Markdown; the platform converts it.
    pub text: String,
    /// Post under this person's name (a mirrored comment).
    pub author: Option<String>,
    /// Remember the posted message as this comment's mirror.
    pub comment: Option<String>,
    /// After posting, record this status as announced on the thread (`chat_threads.id`).
    pub thread_state: Option<(String, String)>,
}

const META_KEY: &str = "chat_seq";

fn meta_get(c: &Connection) -> Option<i64> {
    crate::compat::db::meta_get(c, META_KEY).ok().flatten().and_then(|s| s.parse().ok())
}

/// Seed the seen statuses from the database and fix where the poster starts (the end of the op
/// log on first start). Idempotent.
pub fn start(store: &Store) -> i64 {
    store.with_conn(|c| {
        match meta_get(c) {
            Some(s) => s,
            None => {
                // First start: what exists now is not news. Later rows are learned from the log.
                let _ = c.execute_batch(
                    "INSERT OR IGNORE INTO chat_seen_states (entity, id, value) SELECT 'issues', id, state_id FROM issues;
                     INSERT OR IGNORE INTO chat_seen_states (entity, id, value) SELECT 'projects', id, status FROM projects;
                     INSERT OR IGNORE INTO chat_seen_states (entity, id, value) SELECT 'initiatives', id, status FROM initiatives;",
                );
                let end: i64 = c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0)).unwrap_or(0);
                let _ = crate::compat::db::meta_set(c, META_KEY, &end.to_string());
                end
            }
        }
    })
}

/// Post everything planned since the last run. Returns how many messages were posted.
pub async fn dispatch_pending(store: &Arc<Store>, config: &Arc<Config>) -> usize {
    let mut last = start(store);
    let mut posted = 0;
    loop {
        let Ok(batch) = store.ops_since(last, 500) else { break };
        let Some(end) = batch.last().map(|o| o.seq) else { break };
        let planned: Vec<Planned> = store.with_conn(|c| batch.iter().flat_map(|op| plan(c, &config.public_url, op)).collect());
        // Asks in Slack: status messages, requester pings and files (asks.rs).
        let asks: Vec<super::asks::AskPost> = store.with_conn(|c| batch.iter().flat_map(|op| super::asks::plan(c, &config.public_url, op)).collect());
        last = end;
        let _ = store.with_conn(|c| crate::compat::db::meta_set(c, META_KEY, &last.to_string()));
        posted += send(store, config, planned).await;
        super::asks::send(store, config, asks).await;
        // Project channels: made, renamed and filled as projects change (extras.rs, INT-17).
        super::extras::project_channels(store, config, &batch).await;
    }
    posted
}

/// Start the poster in the background.
pub fn spawn(store: Arc<Store>, config: Arc<Config>) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    start(&store);
    tokio::spawn(async move {
        loop {
            dispatch_pending(&store, &config).await;
            match rx.recv().await {
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    })
}

async fn send(store: &Arc<Store>, config: &Arc<Config>, planned: Vec<Planned>) -> usize {
    let mut clients: HashMap<String, Option<Slack>> = HashMap::new();
    let mut n = 0;
    for p in planned {
        // Microsoft Teams channels (project updates, chat/teams.rs).
        if p.provider == super::teams::PROVIDER {
            n += usize::from(super::teams::post_planned(store, config, &p).await);
            continue;
        }
        if p.provider != super::slack::PROVIDER {
            continue;
        }
        let client = clients.entry(p.workspace.clone()).or_insert_with(|| Slack::for_workspace(store, config, &p.workspace, true));
        let Some(slack) = client.as_ref() else { continue };
        let author = p.author.as_ref().map(|name| Person { name: name.clone(), ..Default::default() });
        match slack.post(&p.channel, p.thread.as_deref(), &slack.from_markdown(&p.text), author.as_ref()).await {
            Ok(ts) => {
                n += 1;
                let _ = store.with_conn(|c| -> rusqlite::Result<()> {
                    if let Some(comment) = &p.comment {
                        c.execute("INSERT OR IGNORE INTO chat_messages (provider, channel, ts, comment_id) VALUES (?1, ?2, ?3, ?4)", params![p.provider, p.channel, ts, comment])?;
                    }
                    Ok(())
                });
            }
            Err(e) => tracing::warn!("chat post to {} failed: {e}", p.channel),
        }
    }
    n
}

// ---- planning ---------------------------------------------------------------------------------

fn s<'a>(row: &'a Json, k: &str) -> &'a str {
    row.get(k).and_then(Json::as_str).unwrap_or_default()
}

fn name(c: &Connection, user: Option<&str>) -> Option<String> {
    c.query_row("SELECT name FROM users WHERE id = ?1", [user?], |r| r.get(0)).optional().ok().flatten()
}

/// Who did it: the op's person, or the chat author a connector wrote for.
fn actor_name(c: &Connection, op: &Op, row: &Json, entity: &crate::schema::Entity) -> String {
    if let Some(n) = row.get("created_as").and_then(|v| v["name"].as_str()) {
        return n.to_string();
    }
    // The connector writes `created_as` right after the row: read it back.
    if op.actor_id.as_deref() == Some(SLACK_USER_ID)
        && let Some(n) = crate::store::read_row(c, entity, &op.id).ok().flatten().and_then(|r| r["created_as"]["name"].as_str().map(str::to_string))
    {
        return n;
    }
    crate::agent_identity::signature(c, op.actor_id.as_deref(), op.agent_id.as_deref()).ok().flatten().unwrap_or_else(|| "Someone".into())
}

fn issue_link(c: &Connection, base: &str, issue: &Json) -> String {
    let ident = crate::lookup::identifier(c, issue);
    format!("[{ident} {}]({}/issue/{ident})", s(issue, "title").replace(['[', ']'], ""), base.trim_end_matches('/'))
}

fn project_link(base: &str, p: &Json) -> String {
    let key = p.get("identifier").and_then(Json::as_str).unwrap_or(s(p, "id"));
    format!("[{}]({}/project/{key})", s(p, "name").replace(['[', ']'], ""), base.trim_end_matches('/'))
}

fn initiative_link(base: &str, i: &Json) -> String {
    let key = i.get("identifier").and_then(Json::as_str).unwrap_or(s(i, "id"));
    format!("[{}]({}/initiative/{key})", s(i, "name").replace(['[', ']'], ""), base.trim_end_matches('/'))
}

fn snippet(body: &str) -> String {
    let flat: String = body.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    let mut out: String = flat.chars().take(280).collect();
    if flat.chars().count() > 280 {
        out.push('…');
    }
    out
}

/// Routes for a target that want `event`: (provider, workspace, channel).
fn routes(c: &Connection, kind: &str, target: &str, event: &str) -> Vec<(String, String, String)> {
    routes_seeing(c, kind, target, event, &[])
}

/// What a route may carry from teams (`about`, the teams the news belongs to): a team's own
/// route carries its team's news. A project's or initiative's route is created by someone who
/// sees the target, and a channel is seen by people Tangent knows nothing about, so it carries
/// news only from public teams and from private teams its creator belongs to, checked when
/// the message is sent (membership changes). A route without a creator gets public teams only.
fn route_sees(c: &Connection, kind: &str, created_by: Option<&str>, about: &[&str]) -> bool {
    if kind == "team" || about.is_empty() {
        return true;
    }
    let Ok(visible) = crate::access::visible_team_ids(c, created_by.unwrap_or("")) else { return false };
    about.iter().any(|t| visible.contains(*t))
}

/// `routes`, keeping only those allowed to carry news from the `about` teams (`route_sees`).
fn routes_seeing(c: &Connection, kind: &str, target: &str, event: &str, about: &[&str]) -> Vec<(String, String, String)> {
    let Ok(mut stmt) = c.prepare_cached("SELECT provider, workspace_id, channel_id, events, created_by FROM chat_subscriptions WHERE target_kind = ?1 AND target_id = ?2") else { return vec![] };
    let rows: Vec<(String, String, String, String, Option<String>)> = stmt
        .query_map(params![kind, target], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .map(|it| it.filter_map(Result::ok).collect())
        .unwrap_or_default();
    rows.into_iter()
        .filter(|(_, _, _, events, _)| serde_json::from_str::<Vec<String>>(events).unwrap_or_default().iter().any(|e| e == event))
        // A channel Tangent made for a project (INT-17) is public: it hears public teams' news
        // only, whoever made the project.
        .filter(|(p, _, ch, _, creator)| route_sees(c, kind, if super::extras::is_project_channel(c, p, ch) { None } else { creator.as_deref() }, about))
        .map(|(p, w, ch, _, _)| (p, w, ch))
        .collect()
}

/// A project's teams.
fn project_teams(p: &Json) -> Vec<&str> {
    p["team_ids"].as_array().into_iter().flatten().filter_map(Json::as_str).collect()
}

fn to_channels(out: &mut Vec<Planned>, routes: Vec<(String, String, String)>, text: &str) {
    for (provider, workspace, channel) in routes {
        let p = Planned { provider, workspace, channel, thread: None, text: text.to_string(), author: None, comment: None, thread_state: None };
        if !out.contains(&p) {
            out.push(p);
        }
    }
}

/// Whether this is the first time the poster sees row `id` of `entity` (and remember it).
fn first_sight(c: &Connection, entity: &str, id: &str) -> bool {
    c.execute("INSERT OR IGNORE INTO chat_seen_states (entity, id, value) VALUES (?1, ?2, NULL)", params![format!("new:{entity}"), id]).map(|n| n == 1).unwrap_or(true)
}

/// The last status seen for a row, replaced by `value`.
fn swap_seen(c: &Connection, entity: &str, id: &str, value: Option<&str>) -> Option<Option<String>> {
    let prev: Option<Option<String>> = c.query_row("SELECT value FROM chat_seen_states WHERE entity = ?1 AND id = ?2", params![entity, id], |r| r.get(0)).optional().ok().flatten();
    let _ = c.execute("INSERT INTO chat_seen_states (entity, id, value) VALUES (?1, ?2, ?3) ON CONFLICT(entity, id) DO UPDATE SET value = excluded.value", params![entity, id, value]);
    prev
}

fn state(c: &Connection, id: &str) -> Option<(String, String, bool)> {
    c.query_row("SELECT name, type, locked FROM workflow_states WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<bool>>(2)?.unwrap_or(false)))).optional().ok().flatten()
}

struct Thread {
    id: String,
    provider: String,
    workspace: String,
    channel: String,
    ts: String,
    last_state: Option<String>,
}

fn synced_threads(c: &Connection, issue: &str) -> Vec<Thread> {
    let Ok(mut stmt) = c.prepare_cached("SELECT id, provider, workspace_id, channel, thread_ts, last_state FROM chat_threads WHERE issue_id = ?1 AND synced = 1 ORDER BY created_at") else { return vec![] };
    stmt.query_map([issue], |r| Ok(Thread { id: r.get(0)?, provider: r.get(1)?, workspace: r.get(2)?, channel: r.get(3)?, ts: r.get(4)?, last_state: r.get(5)? }))
        .map(|it| it.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

fn in_thread(t: &Thread, text: String) -> Planned {
    Planned { provider: t.provider.clone(), workspace: t.workspace.clone(), channel: t.channel.clone(), thread: Some(t.ts.clone()), text, author: None, comment: None, thread_state: None }
}

/// The messages one op calls for.
pub fn plan(c: &Connection, base: &str, op: &Op) -> Vec<Planned> {
    let mut out = vec![];
    let Some(row) = op.data.as_ref() else { return out };
    // An issue or comment the connector writes for someone Tangent doesn't know comes in two
    // writes: the row, then its `created_as` (the chat author's name). Announce it on the second,
    // so the name is there; the first is skipped altogether.
    let by_connector = op.actor_id.as_deref() == Some(SLACK_USER_ID) && matches!(op.entity.as_str(), "issues" | "comments");
    if by_connector && op.client_id.as_deref() == Some(CLIENT_ID) && row["created_as"].is_null() && row.get("created_at").and_then(Json::as_str) == Some(op.created_at.as_str()) {
        return out;
    }
    let follow_up = by_connector && op.client_id.as_deref() == Some("server");
    let fresh = if follow_up { row["created_as"].is_object() } else { row.get("created_at").and_then(Json::as_str) == Some(op.created_at.as_str()) };
    // One write can record a new row more than once (a follow-up in the same batch): announce
    // each row once. Issues, projects and initiatives keep their status here too (`swap_seen`).
    let created = fresh && !matches!(op.entity.as_str(), "issues" | "projects" | "initiatives") && first_sight(c, &op.entity, &op.id);
    match op.entity.as_str() {
        "comments" if created && row["issue_id"].is_string() => {
            let issue_id = s(row, "issue_id");
            let Some(issue) = crate::store::read_row(c, &crate::schema::ISSUES, issue_id).ok().flatten() else { return out };
            let who = actor_name(c, op, row, &crate::schema::COMMENTS);
            // A connector's comment carries `created_as` only after its second write; the name
            // of a Slack person who isn't linked is looked up when that write lands.
            let body = s(row, "body");
            for t in synced_threads(c, issue_id) {
                let mirrored: bool = c
                    .query_row("SELECT COUNT(*) FROM chat_messages WHERE provider = ?1 AND comment_id = ?2 AND channel = ?3", params![t.provider, s(row, "id"), t.channel], |r| r.get::<_, i64>(0))
                    .map(|n| n > 0)
                    .unwrap_or(false);
                if mirrored || op.client_id.as_deref() == Some(CLIENT_ID) && from_this_thread(c, &t, s(row, "id")) {
                    continue;
                }
                let mut p = in_thread(&t, body.to_string());
                p.author = Some(who.clone());
                p.comment = Some(s(row, "id").to_string());
                out.push(p);
            }
            let text = format!("{who} commented on {}: {}", issue_link(c, base, &issue), snippet(body));
            to_channels(&mut out, routes(c, "team", s(&issue, "team_id"), "issue_comment"), &text);
            if let Some(project) = issue["project_id"].as_str() {
                to_channels(&mut out, routes_seeing(c, "project", project, "issue_comment", &[s(&issue, "team_id")]), &text);
            }
        }
        "issues" => {
            let id = s(row, "id");
            let new_state = row["state_id"].as_str();
            let prev = swap_seen(c, "issues", id, new_state);
            let created = fresh && prev.is_none();
            // Saved views channels follow (extras.rs, INT-16): entered, completed or canceled.
            let closed_now = new_state.and_then(|s| state(c, s)).filter(|(_, t, _)| matches!(t.as_str(), "completed" | "canceled")).filter(|_| {
                matches!(&prev, Some(p) if p.as_deref() != new_state) && !prev.clone().flatten().and_then(|p| state(c, &p)).is_some_and(|(_, t, _)| matches!(t.as_str(), "completed" | "canceled"))
            });
            super::extras::plan_views(c, base, row, &issue_link(c, base, row), closed_now.as_ref().map(|(n, t, _)| (n.as_str(), t.as_str())), crate::time::parse_ts(&op.created_at).unwrap_or(0), &mut out);
            if row["trashed_at"].is_string() {
                return out;
            }
            let link = issue_link(c, base, row);
            let who = actor_name(c, op, row, &crate::schema::ISSUES);
            if created {
                let mut text = format!("New issue {link} by {who}");
                let p = row["priority"].as_i64().unwrap_or(0);
                if (1..=4).contains(&p) {
                    text.push_str(&format!(" · {}", ["", "Urgent", "High", "Medium", "Low"][p as usize]));
                }
                to_channels(&mut out, routes(c, "team", s(row, "team_id"), "issue_created"), &text);
                if let Some(project) = row["project_id"].as_str() {
                    to_channels(&mut out, routes_seeing(c, "project", project, "issue_created", &[s(row, "team_id")]), &text);
                }
                return out;
            }
            let changed = matches!(&prev, Some(p) if p.as_deref() != new_state);
            let Some(new_state) = new_state else { return out };
            let Some((state_name, state_type, locked)) = state(c, new_state) else { return out };
            if changed {
                let text = format!("{link} moved to {state_name} by {who}");
                to_channels(&mut out, routes(c, "team", s(row, "team_id"), "issue_status"), &text);
                if let Some(project) = row["project_id"].as_str() {
                    to_channels(&mut out, routes_seeing(c, "project", project, "issue_status", &[s(row, "team_id")]), &text);
                }
            }
            let closed = matches!(state_type.as_str(), "completed" | "canceled");
            // Close-out for this issue's own synced threads.
            for t in synced_threads(c, id) {
                if t.last_state.as_deref() == Some(new_state) {
                    continue;
                }
                // An Ask's thread hears the requester pings its channel picked instead (asks.rs).
                if closed && !super::asks::owns_thread(c, &t.channel, &t.ts) {
                    let duplicate_of: Option<Json> = if locked {
                        c.query_row("SELECT related_issue_id FROM issue_relations WHERE issue_id = ?1 AND type = 'duplicate' LIMIT 1", [id], |r| r.get::<_, String>(0))
                            .optional()
                            .ok()
                            .flatten()
                            .and_then(|d| crate::store::read_row(c, &crate::schema::ISSUES, &d).ok().flatten())
                    } else {
                        None
                    };
                    let text = match (&duplicate_of, state_type.as_str()) {
                        (Some(canonical), _) => format!("{link} was marked as a duplicate of {}. Follow that issue for updates.", issue_link(c, base, canonical)),
                        (None, "completed") => format!("{link} is done ({state_name})."),
                        _ => format!("{link} was canceled ({state_name})."),
                    };
                    let mut p = in_thread(&t, text);
                    p.thread_state = Some((t.id.clone(), new_state.to_string()));
                    out.push(p);
                }
                let _ = c.execute("UPDATE chat_threads SET last_state = ?2 WHERE id = ?1", params![t.id, new_state]);
            }
            // The canonical issue closed: tell the threads of the issues that duplicate it.
            let was_closed = prev.flatten().and_then(|p| state(c, &p)).is_some_and(|(_, t, _)| matches!(t.as_str(), "completed" | "canceled"));
            if closed && changed && !was_closed {
                let dups: Vec<String> = c
                    .prepare("SELECT issue_id FROM issue_relations WHERE related_issue_id = ?1 AND type = 'duplicate'")
                    .and_then(|mut st| st.query_map([id], |r| r.get(0)).map(|it| it.filter_map(Result::ok).collect()))
                    .unwrap_or_default();
                let verb = if state_type == "completed" { "is done" } else { "was canceled" };
                for d in dups {
                    for t in synced_threads(c, &d) {
                        out.push(in_thread(&t, format!("{link}, which this issue duplicates, {verb} ({state_name}).")));
                    }
                }
            }
        }
        "project_updates" if created => {
            let Some(project) = crate::store::read_row(c, &crate::schema::PROJECTS, s(row, "project_id")).ok().flatten() else { return out };
            let health = match s(row, "health") {
                "onTrack" | "on_track" => " · On track",
                "atRisk" | "at_risk" => " · At risk",
                "offTrack" | "off_track" => " · Off track",
                _ => "",
            };
            let text = format!("Project update for {}{health}, by {}: {}", project_link(base, &project), name(c, row["user_id"].as_str()).unwrap_or_else(|| "Someone".into()), snippet(s(row, "body")));
            to_channels(&mut out, routes_seeing(c, "project", s(&project, "id"), "project_update", &project_teams(&project)), &text);
            for team in project["team_ids"].as_array().into_iter().flatten().filter_map(Json::as_str) {
                to_channels(&mut out, routes(c, "team", team, "project_update"), &text);
            }
        }
        "projects" => {
            let prev = swap_seen(c, "projects", s(row, "id"), row["status"].as_str());
            if prev.is_some() && matches!(&prev, Some(p) if p.as_deref() != row["status"].as_str()) {
                let status = s(row, "status").replace('_', " ");
                let text = format!("{} is now {status}, by {}", project_link(base, row), actor_name(c, op, row, &crate::schema::PROJECTS));
                to_channels(&mut out, routes_seeing(c, "project", s(row, "id"), "project_status", &project_teams(row)), &text);
            }
            // Project views channels follow (extras.rs, INBOX-27): entered, or changed in them.
            super::extras::plan_project_views(c, base, row, &project_link(base, row), crate::time::parse_ts(&op.created_at).unwrap_or(0), &mut out);
        }
        "initiatives" => {
            let prev = swap_seen(c, "initiatives", s(row, "id"), row["status"].as_str());
            if prev.is_some() && matches!(&prev, Some(p) if p.as_deref() != row["status"].as_str()) {
                let text = format!("{} is now {}, by {}", initiative_link(base, row), s(row, "status"), actor_name(c, op, row, &crate::initiatives::INITIATIVES));
                to_channels(&mut out, routes(c, "initiative", s(row, "id"), "initiative_status"), &text);
            }
        }
        "initiative_updates" if created => {
            let Some(i) = crate::store::read_row(c, &crate::initiatives::INITIATIVES, s(row, "initiative_id")).ok().flatten() else { return out };
            let text = format!("Initiative update for {}, by {}: {}", initiative_link(base, &i), name(c, row["user_id"].as_str()).unwrap_or_else(|| "Someone".into()), snippet(s(row, "body")));
            to_channels(&mut out, routes(c, "initiative", s(&i, "id"), "initiative_update"), &text);
        }
        "initiative_projects" if created => {
            let (Some(i), Some(p)) = (
                crate::store::read_row(c, &crate::initiatives::INITIATIVES, s(row, "initiative_id")).ok().flatten(),
                crate::store::read_row(c, &crate::schema::PROJECTS, s(row, "project_id")).ok().flatten(),
            ) else {
                return out;
            };
            let text = format!("{} was added to {} by {}", project_link(base, &p), initiative_link(base, &i), actor_name(c, op, row, &crate::initiatives::INITIATIVE_PROJECTS));
            to_channels(&mut out, routes_seeing(c, "initiative", s(&i, "id"), "project_added", &project_teams(&p)), &text);
        }
        "notifications" if created && row["deleted_at"].is_null() => {
            let user = s(row, "user_id");
            let links: Vec<(String, String, String)> = c
                .prepare_cached("SELECT provider, workspace_id, external_user_id FROM chat_users WHERE user_id = ?1 AND dm = 1")
                .and_then(|mut st| st.query_map([user], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.filter_map(Result::ok).collect()))
                .unwrap_or_default();
            if links.is_empty() {
                return out;
            }
            // The Slack column of the person's notification settings (INBOX-15), and what they
            // can still see now.
            let prefs = crate::notify_channels::Prefs::load(c, user).unwrap_or_else(|_| crate::notify_channels::Prefs::from_json(Json::Null));
            if !prefs.group_on("slack", s(row, "kind")) || !crate::notify_delivery::still_visible(c, user, s(row, "id")) {
                return out;
            }
            let Some(text) = describe_notification(c, base, row) else { return out };
            for (provider, workspace, external) in links {
                out.push(Planned { provider, workspace, channel: external, thread: None, text: text.clone(), author: None, comment: None, thread_state: None });
            }
        }
        _ => {}
    }
    out
}

/// Whether a Slack-made comment came from this very thread (its message is mapped there).
fn from_this_thread(c: &Connection, t: &Thread, comment: &str) -> bool {
    c.query_row("SELECT COUNT(*) FROM chat_messages WHERE provider = ?1 AND channel = ?2 AND comment_id = ?3", params![t.provider, t.channel, comment], |r| r.get::<_, i64>(0)).map(|n| n > 0).unwrap_or(false)
}

/// An inbox notification as one line, the way the inbox words it.
pub fn describe_notification(c: &Connection, base: &str, n: &Json) -> Option<String> {
    let mut actor = name(c, n["actor_id"].as_str()).unwrap_or_else(|| "Tangent".into());
    // The connector wrote it for a chat person: name them.
    if n["actor_id"].as_str() == Some(SLACK_USER_ID) {
        let outside = |table: &str, id: Option<&str>| -> Option<String> {
            c.query_row(&format!("SELECT json_extract(created_as, '$.name') FROM {table} WHERE id = ?1"), [id?], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten()
        };
        if let Some(who) = outside("comments", n["comment_id"].as_str()).or_else(|| outside("issues", n["issue_id"].as_str())) {
            actor = who;
        }
    }
    let issue = n["issue_id"].as_str().and_then(|i| crate::store::read_row(c, &crate::schema::ISSUES, i).ok().flatten());
    let project = n["project_id"].as_str().and_then(|p| crate::store::read_row(c, &crate::schema::PROJECTS, p).ok().flatten());
    let initiative = n["initiative_id"].as_str().and_then(|p| crate::store::read_row(c, &crate::initiatives::INITIATIVES, p).ok().flatten());
    let target = issue
        .as_ref()
        .map(|i| issue_link(c, base, i))
        .or_else(|| project.as_ref().map(|p| project_link(base, p)))
        .or_else(|| initiative.as_ref().map(|i| initiative_link(base, i)))?;
    let comment = n["comment_id"].as_str().and_then(|id| c.query_row("SELECT body FROM comments WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional().ok().flatten());
    let data = n["data"].as_object().cloned().unwrap_or_default();
    let text = match n["kind"].as_str().unwrap_or_default() {
        "assigned" => format!("{actor} assigned you {target}"),
        "mention" => match &comment {
            Some(b) => format!("{actor} mentioned you on {target}: {}", snippet(b)),
            None => format!("{actor} mentioned you in {target}"),
        },
        "comment" => format!("{actor} commented on {target}: {}", comment.as_deref().map(snippet).unwrap_or_default()),
        "status" => {
            let to = data.get("to_state_id").and_then(Json::as_str).and_then(|s| state(c, s)).map(|s| s.0).unwrap_or_else(|| "a new status".into());
            format!("{actor} moved {target} to {to}")
        }
        "priority" => format!("{actor} changed the priority of {target}"),
        "project_issue" => format!("{actor} added an issue to {target}"),
        "project_description" => format!("{actor} edited the description of {target}"),
        "project_document" => format!("{actor} added a page to {target}"),
        "project_closed" => format!("{target} was closed by {actor}"),
        "project_update" | "update_comment" | "update_mention" => format!("{actor} posted on {target}"),
        "update_reminder" => format!("An update is due for {target}"),
        "reminder" => format!("Reminder: {target}"),
        "auto_archived" => format!("{target} was archived automatically"),
        "view_entered" => format!("{target} entered a view you follow"),
        "view_closed" => format!("{target} was closed in a view you follow"),
        // INBOX-27: the Inbox's sentence for a followed project view.
        "project_view_entered" => format!("{actor} moved {target} into “{}”", data.get("view_name").and_then(Json::as_str).unwrap_or("a view")),
        "project_view_changed" => {
            let view = data.get("view_name").and_then(Json::as_str).unwrap_or("a view");
            let fields: Vec<String> = data.get("fields").and_then(Json::as_array).into_iter().flatten().filter_map(|f| f.as_str().map(str::to_string)).collect();
            if fields.is_empty() {
                format!("{actor} changed {target} in “{view}”")
            } else {
                format!("{actor} changed the {} of {target} in “{view}”", crate::project_views::fields_sentence(&fields))
            }
        }
        "agent_work" => format!("{target}: {}", crate::notify_delivery::agent_sentence(&actor, &n["data"], snippet)),
        other => format!("{actor}: {other} on {target}"),
    };
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Mutation;
    use serde_json::json;

    fn m(entity: &str, id: &str, data: Json) -> Mutation {
        Mutation { mutation_id: None, entity: entity.into(), id: id.into(), kind: "create".into(), data: data.as_object().cloned().unwrap_or_default() }
    }

    /// A comment the connector writes for an unknown chat person is announced once, after its
    /// `created_as` lands, under that person's name (the poster may run between the two writes).
    #[test]
    fn connector_rows_are_announced_with_the_chat_authors_name() {
        let store = Store::open_memory().unwrap();
        let admin = store.create_user("Ada", None, "#000").unwrap();
        let (team, _) = crate::seed::create_team(&store, &admin, "TNG", "Tangent", "#000").unwrap();
        store.mutate(&admin, None, &[m("issues", "i1", json!({"team_id": team, "title": "One"}))]).unwrap();
        store.ensure_system_user(SLACK_USER_ID, "Slack", "#4A154B").unwrap();
        store.with_conn(|c| {
            c.execute("INSERT INTO chat_threads (id, provider, workspace_id, issue_id, channel, thread_ts, synced, created_at) VALUES ('t', 'slack', 'T', 'i1', 'C1', '1.0', 1, 'x')", []).unwrap();
            c.execute("INSERT INTO chat_subscriptions (id, provider, workspace_id, target_kind, target_id, channel_id, events, created_at) VALUES ('s', 'slack', 'T', 'team', ?1, 'C2', '[\"issue_comment\"]', 'x')", [&team]).unwrap();
        });
        let first = store.mutate_connector(SLACK_USER_ID, CLIENT_ID, &[m("comments", "c1", json!({"issue_id": "i1", "body": "Hello"}))]).unwrap();
        let planned: Vec<Planned> = store.with_conn(|c| first.iter().flat_map(|op| plan(c, "http://t", op)).collect());
        assert!(planned.is_empty(), "nothing before the name is known: {planned:?}");
        let before = store.with_conn(|c| c.query_row("SELECT MAX(seq) FROM ops", [], |r| r.get::<_, i64>(0))).unwrap();
        crate::chat::actions::set_created_as(&store, &crate::schema::COMMENTS, "c1", &json!({"name": "Jo Requester"})).unwrap();
        let second = store.ops_since(before, 100).unwrap();
        let planned: Vec<Planned> = store.with_conn(|c| second.iter().flat_map(|op| plan(c, "http://t", op)).collect());
        assert_eq!(planned.len(), 2, "{planned:?}");
        assert_eq!(planned[0].author.as_deref(), Some("Jo Requester"));
        assert_eq!(planned[0].channel, "C1");
        assert!(planned[1].text.starts_with("Jo Requester commented on [TNG-1 One](http://t/issue/TNG-1)"), "{}", planned[1].text);
        // Replaying the same ops announces nothing twice.
        let again: Vec<Planned> = store.with_conn(|c| second.iter().flat_map(|op| plan(c, "http://t", op)).collect());
        assert!(again.is_empty(), "{again:?}");
    }
}
