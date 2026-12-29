//! Mentions, issue subscriptions and notifications, all derived server-side from writes.
//!
//! - Following: an issue's creator, its assignee and anyone mentioned in its description or
//!   comments are subscribed automatically (users can also subscribe and unsubscribe by hand).
//! - Threads: a reply (a comment with `parent_id`) is part of its top-level comment's thread.
//!   The thread's author and everyone who replies follow it (`thread_subscriptions`); a
//!   mention in a reply makes the mentioned user follow the thread, not the whole issue
//!   (unless they already follow the issue). A reply notifies issue and thread followers.
//! - Notifications go to the people concerned, never to the person who made the change.
//!   They are private rows: see `store::audience_of` and docs/sync-protocol.md.

use crate::schema::{self, Entity};
use crate::store::{Ctx, Mutation, record};
use crate::targets::Target;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value as Json, json};

/// The link target of a mention: `[@Name](tangent://user/<id>)`.
pub const MENTION_PREFIX: &str = "tangent://user/";

/// User ids mentioned in Markdown, in order of first appearance. A mention is a link whose
/// text starts with `@` and whose target is `tangent://user/<id>`. Mentions inside code
/// (fenced blocks or inline code spans) do not count.
pub fn mentioned_user_ids(markdown: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut fenced = false;
    for line in markdown.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        // Even-numbered pieces between backticks are outside inline code.
        for piece in line.split('`').step_by(2) {
            scan(piece, &mut out);
        }
    }
    out
}

fn scan(text: &str, out: &mut Vec<String>) {
    let needle = format!("]({MENTION_PREFIX}");
    let mut from = 0;
    while let Some(pos) = text[from..].find(&needle) {
        let at = from + pos;
        from = at + needle.len();
        let Some(open) = text[..at].rfind('[') else { continue };
        if !text[open + 1..at].starts_with('@') {
            continue;
        }
        let rest = &text[from..];
        let Some(close) = rest.find(')') else { continue };
        let id = &rest[..close];
        let valid = !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if valid && !out.iter().any(|o| o == id) {
            out.push(id.to_string());
        }
    }
}

/// Mentioned ids that are real users.
pub(crate) fn mentioned_users(tx: &Transaction<'_>, markdown: &str) -> rusqlite::Result<Vec<String>> {
    let mut out = vec![];
    for id in mentioned_user_ids(markdown) {
        let n: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE id = ?1", [&id], |r| r.get(0))?;
        if n > 0 {
            out.push(id);
        }
    }
    Ok(out)
}

/// Subscribe a user to an issue unless they already are.
pub(crate) fn subscribe(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue_id: &str, user_id: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    if user_id.is_empty() || !crate::access::user_sees_issue(tx, user_id, issue_id)? {
        return Ok(()); // nobody follows an issue they cannot see
    }
    let id = uuid::Uuid::new_v4().to_string();
    let inserted = tx.execute(
        "INSERT OR IGNORE INTO issue_subscriptions (id, issue_id, user_id, created_at) SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM users WHERE id = ?3 AND kind = 'person')",
        params![id, issue_id, user_id, ctx.ts],
    )?;
    if inserted == 1 {
        record(tx, ctx, &schema::ISSUE_SUBSCRIPTIONS, &id, mid)?;
    }
    Ok(())
}

/// Make a user follow a reply thread (`comment_id` is its top-level comment) unless they do.
pub(crate) fn subscribe_thread(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, comment_id: &str, user_id: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    if user_id.is_empty() {
        return Ok(());
    }
    let id = uuid::Uuid::new_v4().to_string();
    let inserted = tx.execute(
        "INSERT OR IGNORE INTO thread_subscriptions (id, user_id, comment_id, created_at) SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM users WHERE id = ?2 AND kind = 'person')",
        params![id, user_id, comment_id, ctx.ts],
    )?;
    if inserted == 1 {
        record(tx, ctx, &schema::THREAD_SUBSCRIPTIONS, &id, mid)?;
    }
    Ok(())
}

fn thread_subscribers(tx: &Transaction<'_>, comment_id: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = tx.prepare_cached("SELECT user_id FROM thread_subscriptions WHERE comment_id = ?1 ORDER BY created_at")?;
    stmt.query_map([comment_id], |r| r.get(0))?.collect()
}

fn subscribers(tx: &Transaction<'_>, issue_id: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = tx.prepare_cached("SELECT user_id FROM issue_subscriptions WHERE issue_id = ?1 ORDER BY created_at")?;
    stmt.query_map([issue_id], |r| r.get(0))?.collect()
}

/// Notification kinds. The `project_*` and `update_*` kinds come from project_updates.rs.
pub const KINDS: &[&str] = &[
    "assigned",
    "mention",
    "comment",
    "status",
    "priority",
    "project_issue",
    "project_description",
    "project_closed",
    "project_update",
    // A page was added to a project you follow (team_home.rs).
    "project_document",
    "update_comment",
    "update_mention",
    "update_reminder",
    // A personal reminder came due (reminders.rs).
    "reminder",
    // A finished issue you created was archived by the team's auto-archive (lifecycle.rs).
    "auto_archived",
    // A closed project you lead was archived by the lead team's auto-archive (projects.rs).
    "project_auto_archived",
    // An issue entered a view you follow, or was closed in it (saved_views.rs).
    "view_entered",
    "view_closed",
    // A new issue reached the triage queue of a team you are on duty for (rules.rs).
    "triage_duty",
    // An issue was shared with you from a team you are not in (issue_sharing.rs).
    "issue_shared",
    // Pull request activity in Reviews (reviews.rs): review requests (yours and your teams'),
    // comments and reviews, failing checks, the merge queue.
    "pr_review_requested",
    "pr_team_review_requested",
    "pr_comment",
    "pr_review",
    "pr_checks",
    "pr_queue",
];

/// At most this many open (not deleted) notifications per person (INBOX-12). Writing one more
/// drops that person's oldest beyond the cap.
pub const INBOX_CAP: usize = 2000;

/// Drop `user_id`'s oldest open notifications beyond `INBOX_CAP`, each as an op for them only.
/// The open alerts past the cap, oldest last (`?1` user, `?2` cap). Runs after every new alert.
pub const CAP_SQL: &str = "SELECT id FROM notifications WHERE user_id = ?1 AND deleted_at IS NULL ORDER BY created_at DESC, rowid DESC LIMIT -1 OFFSET ?2";

/// Snoozed alerts whose time has come (`?1` now). Runs on every server tick.
pub const WAKE_SQL: &str = "SELECT id FROM notifications WHERE snoozed_until IS NOT NULL AND snoozed_until <= ?1 AND deleted_at IS NULL";

fn enforce_cap(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, user_id: &str) -> rusqlite::Result<()> {
    let extra: Vec<String> = tx
        .prepare_cached(CAP_SQL)?
        .query_map(params![user_id, INBOX_CAP as i64], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in extra {
        crate::store::delete_cascading(tx, ctx, &schema::NOTIFICATIONS, &id, None)?;
    }
    Ok(())
}

/// Server tick: a snoozed notification whose time has come back (store clock) returns to the
/// inbox as unread, with `data.woke_at` so clients list it where it came back (INBOX-09).
pub(crate) fn wake_snoozed(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let now = ctx.ts.clone();
    let due: Vec<String> = tx
        .prepare(WAKE_SQL)?
        .query_map([&now], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in due {
        tx.execute(
            "UPDATE notifications SET snoozed_until = NULL, read_at = NULL, data = json_set(COALESCE(data, '{}'), '$.woke_at', ?2) WHERE id = ?1",
            params![id, now],
        )?;
        record(tx, ctx, &schema::NOTIFICATIONS, &id, None)?;
    }
    Ok(())
}

/// Create a private notification for `user_id` about an issue, unless they are the one acting.
#[allow(clippy::too_many_arguments)]
fn notify(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    user_id: &str,
    kind: &str,
    issue_id: &str,
    comment_id: Option<&str>,
    data: Json,
    mid: Option<&str>,
) -> rusqlite::Result<()> {
    notify_about(tx, ctx, user_id, kind, &[Target::Issue(issue_id.to_string())], comment_id, data, mid).map(|_| ())
}

/// Create a private notification for `user_id` about `targets` (an issue, a project, a project
/// update, or several of them), unless they are the one acting or cannot see every target.
/// Server work (an empty actor, such as update reminders) notifies with no actor. Returns
/// whether a notification was created.
#[allow(clippy::too_many_arguments)]
pub(crate) fn notify_about(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    user_id: &str,
    kind: &str,
    targets: &[Target],
    comment_id: Option<&str>,
    data: Json,
    mid: Option<&str>,
) -> rusqlite::Result<bool> {
    // Your own actions never notify you, and neither does what your agents do, except when one
    // of them asks for you by name (agent_identity.rs).
    let called = kind == "mention" && ctx.agent_id().is_some();
    if (user_id == ctx.actor_id && !called) || user_id.is_empty() {
        return Ok(false);
    }
    let person: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE id = ?1 AND kind = 'person'", [user_id], |r| r.get(0))?;
    if person == 0 {
        return Ok(false); // system users (integration actors) have no inbox
    }
    for t in targets {
        if !crate::targets::user_sees(tx, user_id, t)? {
            return Ok(false); // nobody hears about something they cannot see
        }
        // An issue in the trash is gone until restored: no news about it.
        if let Target::Issue(id) = t {
            let trashed: bool = tx.query_row("SELECT trashed_at IS NOT NULL FROM issues WHERE id = ?1", [id], |r| r.get(0)).optional()?.unwrap_or(false);
            if trashed {
                return Ok(false);
            }
        }
    }
    let col = |name: &str| targets.iter().find_map(|t| (t.column().0 == name).then(|| t.column().1.to_string()));
    let id = uuid::Uuid::new_v4().to_string();
    let actor = (!ctx.actor_id.is_empty()).then_some(ctx.actor_id);
    tx.execute(
        "INSERT INTO notifications (id, user_id, actor_id, kind, issue_id, comment_id, data, created_at, project_id, project_update_id, initiative_id, initiative_update_id, document_id, agent_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            id,
            user_id,
            actor,
            kind,
            col("issue_id"),
            comment_id,
            data.to_string(),
            ctx.ts,
            col("project_id"),
            col("project_update_id"),
            col("initiative_id"),
            col("initiative_update_id"),
            col("document_id"),
            ctx.agent_id()
        ],
    )?;
    record(tx, ctx, &schema::NOTIFICATIONS, &id, mid)?;
    enforce_cap(tx, ctx, user_id)?;
    Ok(true)
}

fn text<'a>(row: Option<&'a Json>, key: &str) -> &'a str {
    row.and_then(|r| r.get(key)).and_then(Json::as_str).unwrap_or_default()
}

/// Derive subscriptions and notifications from a write that has just been applied.
/// `before` is the row before an update (`None` for a create).
pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> rusqlite::Result<()> {
    if ctx.actor_id.is_empty() || ctx.client_id == Some(crate::imports::CLIENT_ID) {
        return Ok(()); // server housekeeping (cycle rollover) and imports notify nobody
    }
    let mid = m.mutation_id.as_deref();
    match entity.name {
        "issues" => {
            let Some(after) = crate::store::read_row(tx, entity, &m.id)? else { return Ok(()) };
            let after = Some(&after);
            let issue = m.id.as_str();
            let mut assigned_now: Option<String> = None;
            if before.is_none() {
                let me = ctx.actor_id;
                subscribe(tx, ctx, issue, me, mid)?;
            }
            let assignee = text(after, "assignee_id").to_string();
            if !assignee.is_empty() && assignee != text(before, "assignee_id") {
                subscribe(tx, ctx, issue, &assignee, mid)?;
                notify(tx, ctx, &assignee, "assigned", issue, None, json!({}), mid)?;
                assigned_now = Some(assignee);
            }
            let old_mentions = mentioned_users(tx, text(before, "description"))?;
            for user in mentioned_users(tx, text(after, "description"))? {
                if !old_mentions.contains(&user) {
                    subscribe(tx, ctx, issue, &user, mid)?;
                    notify(tx, ctx, &user, "mention", issue, None, json!({}), mid)?;
                }
            }
            if let (Some(b), Some(a)) = (before, after) {
                let changes = [
                    ("status", "state_id", json!({"from_state_id": b["state_id"], "to_state_id": a["state_id"]})),
                    ("priority", "priority", json!({"from": b["priority"], "to": a["priority"]})),
                ];
                for (kind, field, data) in changes {
                    if b[field] == a[field] {
                        continue;
                    }
                    for user in subscribers(tx, issue)? {
                        // Someone just assigned already hears about the issue.
                        if assigned_now.as_deref() != Some(user.as_str()) {
                            notify(tx, ctx, &user, kind, issue, None, data.clone(), mid)?;
                        }
                    }
                }
            }
            if let Some(a) = after {
                crate::saved_views::after_issue_write(tx, ctx, issue, before, a, mid)?;
            }
        }
        "comments" => {
            let Some(after) = crate::store::read_row(tx, entity, &m.id)? else { return Ok(()) };
            if !after["issue_id"].is_string() {
                return Ok(()); // a comment on another target (project_updates.rs handles update comments)
            }
            let issue = after["issue_id"].as_str().unwrap_or_default().to_string();
            // Replies carry their thread (the top-level comment) so a client can open it.
            let root = after["parent_id"].as_str().map(str::to_string);
            let data = root.as_ref().map_or_else(|| json!({}), |r| json!({"thread_id": r}));
            let body = after["body"].as_str().unwrap_or_default();
            let old = mentioned_users(tx, text(before, "body"))?;
            let mut fresh: Vec<String> = mentioned_users(tx, body)?.into_iter().filter(|u| !old.contains(u)).collect();
            // A mention of someone who cannot see the issue does not reach them.
            fresh.retain(|u| crate::access::user_sees_issue(tx, u, &issue).unwrap_or(false));
            let issue_followers = subscribers(tx, &issue)?;
            for user in &fresh {
                match &root {
                    None => subscribe(tx, ctx, &issue, user, mid)?,
                    Some(r) if !issue_followers.contains(user) => subscribe_thread(tx, ctx, r, user, mid)?,
                    Some(_) => {}
                }
                notify(tx, ctx, user, "mention", &issue, Some(&m.id), data.clone(), mid)?;
            }
            if before.is_none() {
                // The author of a thread and everyone who replies follow it.
                let me = ctx.actor_id;
                subscribe_thread(tx, ctx, root.as_deref().unwrap_or(&m.id), me, mid)?;
                let mut followers = subscribers(tx, &issue)?;
                if let Some(r) = &root {
                    for user in thread_subscribers(tx, r)? {
                        if !followers.contains(&user) {
                            followers.push(user);
                        }
                    }
                }
                for user in followers {
                    if !fresh.contains(&user) {
                        notify(tx, ctx, &user, "comment", &issue, Some(&m.id), data.clone(), mid)?;
                    }
                }
            }
        }
        // INBOX-27: followers of project views hear about matching projects (project_views.rs).
        "projects" => {
            let initiatives = crate::project_views::initiatives_of(tx, &m.id, None)?;
            crate::project_views::after_project_change(tx, ctx, &m.id, before, &initiatives, mid)?;
        }
        // A new dependency can put either project into a followed view (project_views.rs).
        "project_relations" if before.is_none() => {
            if let Some(rel) = crate::store::read_row(tx, entity, &m.id)? {
                crate::project_views::after_relation_change(tx, ctx, &rel, true, mid)?;
            }
        }
        "initiative_projects" if before.is_none() => {
            if let Some(link) = crate::store::read_row(tx, entity, &m.id)? {
                crate::project_views::after_initiative_link(tx, ctx, &link, true, mid)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::mentioned_user_ids;

    #[test]
    fn parses_mentions_outside_code() {
        let md = "Hi [@Maya Chen](tangent://user/u-1) and [@Jo](tangent://user/u_2)!\n\
                  Not a mention: [Maya](tangent://user/u-3), `[@X](tangent://user/u-4)`\n\
                  ```\n[@Y](tangent://user/u-5)\n```\n\
                  Again [@Maya](tangent://user/u-1), bad [@Z](tangent://user/has space)";
        assert_eq!(mentioned_user_ids(md), vec!["u-1", "u_2"]);
    }
}
