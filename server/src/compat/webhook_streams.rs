//! Webhook streams beyond issues, comments, labels and projects (`webhooks.rs`): data events for
//! pages, people, attachments, reactions, initiatives and project labels (API-12), the non-data
//! streams (API-13: issue SLA, app de-authorization, an app's team access changing and inbox
//! notifications for an app's user), auto-disable after sustained failure (API-15), quotas
//! (API-36) and secret rotation (API-37).

use super::db::{self, now_ms, plain_rows};
use super::{Config, Env, invalid};
use crate::store::{Op, Store, now, read_row, record};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;

/// Wakes the dispatcher when a non-data event is queued (`webhook_outbox`). The dispatcher also
/// checks the queue on its tick, so a missed wake only delays delivery.
pub(crate) static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Webhook quotas (API-36): per team, and in the whole workspace. App webhooks don't count.
pub const PER_TEAM: i64 = 30;
pub const PER_WORKSPACE: i64 = 50;

pub(crate) const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS webhook_outbox (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  webhook_id TEXT,
  url TEXT,
  secret TEXT,
  payload TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS webhook_sla_sent (
  issue_id TEXT NOT NULL,
  action TEXT NOT NULL,
  deadline TEXT NOT NULL,
  PRIMARY KEY (issue_id, action, deadline)
);
"#;

/// `failed_deliveries`: the current streak of deliveries that failed every attempt;
/// `failed_total`: every such delivery.
const ADDED: &[(&str, &str)] = &[("failed_deliveries", "INTEGER NOT NULL DEFAULT 0"), ("disabled_reason", "TEXT"), ("disabled_at", "TEXT"), ("failed_total", "INTEGER NOT NULL DEFAULT 0")];

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)?;
    for (col, decl) in ADDED {
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('webhooks') WHERE name = ?1", [col], |r| r.get(0))?;
        if n == 0 {
            conn.execute_batch(&format!("ALTER TABLE webhooks ADD COLUMN {col} {decl}"))?;
        }
    }
    Ok(())
}

// ---- API-12: more entities --------------------------------------------------------------------

/// Linear's `type` for the entities this module adds.
pub(crate) fn linear_type(entity: &str) -> Option<&'static str> {
    match entity {
        "documents" => Some("Document"),
        "users" => Some("User"),
        "attachments" => Some("Attachment"),
        "reactions" => Some("Reaction"),
        "initiatives" => Some("Initiative"),
        "initiative_updates" => Some("InitiativeUpdate"),
        "project_labels" => Some("ProjectLabel"),
        _ => None,
    }
}

/// Every resource type a webhook can subscribe to, in Linear's spelling.
pub const RESOURCE_TYPES: &[&str] = &[
    "Issue", "Comment", "IssueLabel", "Project", "Cycle", "ProjectUpdate", "Document", "User", "Attachment", "Reaction", "Initiative", "InitiativeUpdate", "ProjectLabel", "IssueSLA",
];

fn str_of<'a>(row: &'a Json, k: &str) -> Option<&'a str> {
    row.get(k).and_then(Json::as_str).filter(|s| !s.is_empty())
}

fn person(store: &Store, id: Option<&str>) -> Option<Json> {
    let u = id.and_then(|id| store.with_conn(|c| read_row(c, &crate::schema::USERS, id).ok().flatten()))?;
    Some(json!({ "id": u["id"], "name": u["name"] }))
}

fn issue_ref(env: &Env, id: Option<&str>) -> Option<Json> {
    let i = id.and_then(|id| env.store.with_conn(|c| read_row(c, &crate::schema::ISSUES, id).ok().flatten()))?;
    Some(json!({ "id": i["id"], "title": i["title"], "identifier": env.identifier(&i).ok(), "url": env.issue_url(&i).ok() }))
}

/// Linear's fields for the rows of this module's entities (`out` already has the row in camelCase).
pub(crate) fn shape(env: &Env, entity: &str, row: &Json, out: &mut Map<String, Json>) {
    let base = &env.config.public_url;
    let id = str_of(row, "id").unwrap_or_default();
    match entity {
        "documents" => {
            // Linear calls a document's Markdown its `content`.
            let content = out.remove("body").unwrap_or(Json::Null);
            out.insert("content".into(), content);
            out.remove("baseRevision");
            out.remove("restoreRevision");
            out.insert("url".into(), json!(format!("{base}/document/{id}")));
            if let Some(u) = person(&env.store, str_of(row, "creator_id")) {
                out.insert("creator".into(), u);
            }
            if let Some(u) = person(&env.store, str_of(row, "updated_by")) {
                out.insert("updatedBy".into(), u);
            }
        }
        "users" => {
            let role = str_of(row, "role").unwrap_or("member");
            out.insert("admin".into(), json!(matches!(role, "admin" | "owner")));
            out.insert("owner".into(), json!(role == "owner"));
            out.insert("guest".into(), json!(role == "guest"));
            out.insert("displayName".into(), json!(str_of(row, "handle").or(str_of(row, "name"))));
            out.insert("url".into(), json!(format!("{base}/profile/{id}")));
            out.remove("kind");
            out.remove("role");
        }
        "attachments" => {
            out.insert("sourceType".into(), row["source"].clone());
            if let Some(i) = issue_ref(env, str_of(row, "issue_id")) {
                out.insert("issue".into(), i);
            }
            if let Some(u) = person(&env.store, str_of(row, "creator_id")) {
                out.insert("creator".into(), u);
            }
        }
        "reactions" => {
            if let Some(u) = person(&env.store, str_of(row, "user_id")) {
                out.insert("user".into(), u);
            }
            if let Some(i) = issue_ref(env, str_of(row, "issue_id")) {
                out.insert("issue".into(), i);
            }
            if let Some(c) = str_of(row, "comment_id").and_then(|id| env.store.with_conn(|c| read_row(c, &crate::schema::COMMENTS, id).ok().flatten())) {
                out.insert("comment".into(), json!({ "id": c["id"], "body": c["body"], "issueId": c["issue_id"] }));
            }
        }
        "initiatives" => {
            let key = str_of(row, "identifier").unwrap_or(id);
            out.insert("url".into(), json!(format!("{base}/initiative/{key}")));
            if let Some(u) = person(&env.store, str_of(row, "owner_id")) {
                out.insert("owner".into(), u);
            }
        }
        "initiative_updates" => {
            if let Some(i) = str_of(row, "initiative_id").and_then(|id| env.store.with_conn(|c| read_row(c, &crate::initiatives::INITIATIVES, id).ok().flatten())) {
                let key = str_of(&i, "identifier").unwrap_or(str_of(&i, "id").unwrap_or_default()).to_string();
                out.insert("initiative".into(), json!({ "id": i["id"], "name": i["name"] }));
                out.insert("url".into(), json!(format!("{base}/initiative/{key}/updates#update-{id}")));
            }
            if let Some(u) = person(&env.store, str_of(row, "user_id")) {
                out.insert("user".into(), u);
            }
        }
        _ => {}
    }
}

fn team_ids_of_project(c: &Connection, project: &str) -> Vec<String> {
    c.query_row("SELECT team_ids FROM projects WHERE id = ?1", [project], |r| r.get::<_, Option<String>>(0))
        .optional()
        .ok()
        .flatten()
        .flatten()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn team_of_issue(c: &Connection, issue: &str) -> Vec<String> {
    c.query_row("SELECT team_id FROM issues WHERE id = ?1", [issue], |r| r.get::<_, String>(0)).optional().ok().flatten().into_iter().collect()
}

/// The teams a row of this module's entities belongs to (`Some(vec![])`: workspace-level, for
/// workspace-wide webhooks only). `None` for other entities.
pub(crate) fn team_of(store: &Store, entity: &str, row: &Json) -> Option<Vec<String>> {
    Some(store.with_conn(|c| match entity {
        "documents" => {
            let top = crate::documents::chain(c, row).map(|ch| ch.top).unwrap_or_else(|_| row.clone());
            match crate::documents::Place::of(&top) {
                crate::documents::Place::Team(t) => vec![t],
                crate::documents::Place::Project(p) => team_ids_of_project(c, &p),
                crate::documents::Place::Issue(i) => team_of_issue(c, &i),
                _ => vec![],
            }
        }
        "attachments" => team_of_issue(c, str_of(row, "issue_id").unwrap_or_default()),
        "reactions" => {
            if let Some(i) = str_of(row, "issue_id") {
                team_of_issue(c, i)
            } else if let Some(cm) = str_of(row, "comment_id") {
                let (issue, update): (Option<String>, Option<String>) = c
                    .query_row("SELECT issue_id, project_update_id FROM comments WHERE id = ?1", [cm], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()
                    .ok()
                    .flatten()
                    .unwrap_or((None, None));
                match (issue, update) {
                    (Some(i), _) => team_of_issue(c, &i),
                    (None, Some(u)) => project_of_update(c, &u).map(|p| team_ids_of_project(c, &p)).unwrap_or_default(),
                    _ => vec![],
                }
            } else if let Some(u) = str_of(row, "project_update_id") {
                project_of_update(c, u).map(|p| team_ids_of_project(c, &p)).unwrap_or_default()
            } else {
                vec![]
            }
        }
        _ => vec![],
    }))
    .filter(|_| linear_type(entity).is_some())
}

fn project_of_update(c: &Connection, update: &str) -> Option<String> {
    c.query_row("SELECT project_id FROM project_updates WHERE id = ?1", [update], |r| r.get(0)).optional().ok().flatten()
}

/// Rows of this module's entities that never leave as webhooks: integration actors (not people),
/// reactions to page comments, and attachments or reactions on issues in the trash.
pub(crate) fn skip(store: &Store, entity: &str, row: &Json) -> bool {
    let trashed = |issue: Option<&str>| {
        issue.is_some_and(|i| store.with_conn(|c| c.query_row("SELECT trashed_at IS NOT NULL FROM issues WHERE id = ?1", [i], |r| r.get::<_, bool>(0))).unwrap_or(false))
    };
    match entity {
        "users" => str_of(row, "kind").is_some_and(|k| k != "person"),
        "attachments" => trashed(str_of(row, "issue_id")),
        "reactions" => {
            let on_page = str_of(row, "comment_id")
                .is_some_and(|cm| store.with_conn(|c| c.query_row("SELECT document_id IS NOT NULL FROM comments WHERE id = ?1", [cm], |r| r.get::<_, bool>(0))).unwrap_or(false));
            on_page || trashed(str_of(row, "issue_id"))
        }
        _ => false,
    }
}

// ---- API-15: auto-disable ---------------------------------------------------------------------

/// A delivery reached the receiver: the failure streak starts over.
pub(crate) fn delivered(store: &Store, webhook_id: &str) {
    let _ = store.with_conn(|c| c.execute("UPDATE webhooks SET failed_deliveries = 0 WHERE id = ?1 AND failed_deliveries <> 0", [webhook_id]));
}

/// A delivery failed every attempt. After `webhook_disable_after` such deliveries in a row the
/// webhook is switched off and the person who created it (else the app's owner, else the
/// workspace's admins) gets an inbox notification.
pub(crate) fn failed_delivery(store: &Store, config: &Config, webhook_id: &str) {
    let limit = config.webhook_disable_after.max(1) as i64;
    let streak: i64 = store
        .with_conn(|c| {
            c.execute("UPDATE webhooks SET failed_deliveries = failed_deliveries + 1, failed_total = failed_total + 1 WHERE id = ?1", [webhook_id])?;
            c.query_row("SELECT failed_deliveries FROM webhooks WHERE id = ?1 AND enabled = 1", [webhook_id], |r| r.get(0)).optional()
        })
        .ok()
        .flatten()
        .unwrap_or(0);
    if streak < limit {
        return;
    }
    let reason = format!("Turned off after {streak} deliveries in a row failed");
    let hook = store.with_conn(|c| plain_rows(c, "SELECT * FROM webhooks WHERE id = ?1", [webhook_id])).ok().and_then(|mut v| v.pop());
    let Some(hook) = hook else { return };
    let res = store.write_internal("", |tx, ctx| {
        let n = tx.execute("UPDATE webhooks SET enabled = 0, disabled_reason = ?1, disabled_at = ?2, updated_at = ?2 WHERE id = ?3 AND enabled = 1", params![reason, ctx.ts, webhook_id])?;
        if n == 0 {
            return Ok(());
        }
        let mut to: Vec<String> = vec![];
        let active_person = |id: &str| -> rusqlite::Result<bool> {
            tx.query_row("SELECT COUNT(*) FROM users WHERE id = ?1 AND kind = 'person' AND active = 1", [id], |r| r.get::<_, i64>(0)).map(|n| n > 0)
        };
        if let Some(c) = str_of(&hook, "creator_id")
            && active_person(c)?
        {
            to.push(c.to_string());
        }
        if to.is_empty()
            && let Some(app) = str_of(&hook, "app_client_id")
        {
            let owner: Option<String> = tx.query_row("SELECT owner_id FROM oauth_apps WHERE client_id = ?1", [app], |r| r.get(0)).optional()?.flatten();
            to.extend(owner.filter(|o| active_person(o).unwrap_or(false)));
        }
        if to.is_empty() {
            to = tx
                .prepare("SELECT id FROM users WHERE kind = 'person' AND active = 1 AND role IN ('admin', 'owner')")?
                .query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
        }
        let data = json!({ "webhook_id": webhook_id, "label": hook["label"], "url": hook["url"], "failed_deliveries": streak, "reason": reason });
        for user in to {
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO notifications (id, user_id, actor_id, kind, issue_id, comment_id, data, created_at) VALUES (?1, ?2, NULL, 'webhook_disabled', NULL, NULL, ?3, ?4)",
                params![id, user, data.to_string(), ctx.ts],
            )?;
            record(tx, ctx, &crate::schema::NOTIFICATIONS, &id, None)?;
        }
        Ok(())
    });
    match res {
        Ok(()) => tracing::warn!(webhook = %webhook_id, "webhook disabled: {reason}"),
        Err(e) => tracing::warn!(webhook = %webhook_id, "could not disable webhook: {e}"),
    }
}

/// `webhookUpdate(enabled: true)` gives a switched-off webhook a fresh start: its failure
/// streak (`consecutiveFailures`) starts over; the total stays.
pub(crate) fn reenabled(c: &Connection, id: &str) -> rusqlite::Result<()> {
    c.execute("UPDATE webhooks SET failed_deliveries = 0, disabled_reason = NULL, disabled_at = NULL WHERE id = ?1", [id])?;
    Ok(())
}

// ---- API-36: quotas ---------------------------------------------------------------------------

/// Resource types whose events belong to no team (`team_of` gives none): only a workspace-wide
/// webhook ever receives them.
pub const WORKSPACE_TYPES: &[&str] = &["User", "Initiative", "InitiativeUpdate", "ProjectLabel"];

/// Refuse a team webhook that could never fire: every type it asks for is workspace-level.
pub(crate) fn check_team_types(team: Option<&str>, types: &Json) -> async_graphql::Result<()> {
    let Some(list) = types.as_array().filter(|l| !l.is_empty()) else { return Ok(()) };
    if team.is_some() && list.iter().all(|t| t.as_str().is_some_and(|t| WORKSPACE_TYPES.contains(&t))) {
        return Err(invalid(format!("{} events belong to no team: subscribe to them with a workspace-wide webhook (allPublicTeams)", WORKSPACE_TYPES.join(", "))));
    }
    Ok(())
}

/// Refuse another workspace webhook for the same destination and scope (`except`: the one
/// being changed).
pub(crate) fn check_unique(c: &Connection, url: &str, team: Option<&str>, except: Option<&str>) -> async_graphql::Result<()> {
    let same: i64 = c.query_row(
        "SELECT COUNT(*) FROM webhooks WHERE app_client_id IS NULL AND rest_hook = 0 AND url = ?1 AND team_id IS ?2 AND id IS NOT ?3",
        params![url, team, except],
        |r| r.get(0),
    )?;
    if same > 0 {
        return Err(invalid("a webhook for this URL already exists for the same team scope"));
    }
    Ok(())
}

/// Refuse a new webhook past the quotas, or a second one for the same destination and scope.
/// Only the workspace's own webhooks count (not installed apps' or members' REST hooks, which
/// have their own quota in `rest_hooks.rs`). Run it in the transaction
/// that inserts the webhook, so parallel creates can't both pass.
pub(crate) fn check_quota(c: &Connection, url: &str, team: Option<&str>) -> async_graphql::Result<()> {
    check_unique(c, url, team, None)?;
    let (total, in_team): (i64, i64) = c.query_row(
        "SELECT COUNT(*), COALESCE(SUM(team_id IS ?1 AND ?1 IS NOT NULL), 0) FROM webhooks WHERE app_client_id IS NULL AND rest_hook = 0",
        params![team],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if team.is_some() && in_team >= PER_TEAM {
        return Err(invalid(format!("a team can have at most {PER_TEAM} webhooks: delete one first")));
    }
    if total >= PER_WORKSPACE {
        return Err(invalid(format!("a workspace can have at most {PER_WORKSPACE} webhooks: delete one first")));
    }
    Ok(())
}

// ---- API-37: secret rotation ------------------------------------------------------------------

/// `webhookRotateSecret(id)`: a new signing secret, returned once in the payload. The old one
/// stops verifying at once (it is replaced, not kept as a second key).
pub(crate) fn rotate_secret(env: &Env, args: &Map<String, Json>) -> async_graphql::Result<super::model::Out> {
    super::query::require_admin(env)?;
    let id = args.get("id").and_then(Json::as_str).unwrap_or_default().to_string();
    let secret = super::mutation::new_webhook_secret();
    let n = env.db(|c| c.execute("UPDATE webhooks SET secret = ?1, updated_at = ?2 WHERE id = ?3 AND app_client_id IS NULL", params![secret, now(), id]))?;
    if n == 0 {
        return Err(super::query::not_found("Webhook"));
    }
    let seq = super::mutation::current_seq(env)?;
    Ok(super::model::Out::One(super::model::Obj::Plain(json!({ "success": true, "lastSyncId": seq as f64, "secret": secret }))))
}

// ---- API-13: non-data streams -----------------------------------------------------------------

fn org_id(store: &Store) -> Option<String> {
    store.with_conn(db::organization_id).ok()
}

/// Queue a non-data event for one webhook (or, once its webhook is gone, a fixed URL and secret).
fn enqueue(c: &Connection, webhook_id: Option<&str>, target: Option<(&str, &str)>, payload: &Json) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO webhook_outbox (webhook_id, url, secret, payload, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![webhook_id, target.map(|t| t.0), target.map(|t| t.1), payload.to_string(), now()],
    )?;
    WAKE.notify_waiters();
    Ok(())
}

/// Queue an app-specific event (`AppIssueAction`, `app_actions.rs`) for an installed app's
/// webhook; nothing when it has none.
pub(crate) fn app_event(c: &Connection, client_id: &str, payload: &Json) -> rusqlite::Result<()> {
    match app_hook(c, client_id) {
        Some(hook) => enqueue(c, Some(&hook), None, payload),
        None => Ok(()),
    }
}

/// The webhook an installed app receives on, if it has one.
fn app_hook(c: &Connection, client_id: &str) -> Option<String> {
    c.query_row("SELECT id FROM webhooks WHERE app_client_id = ?1 AND enabled = 1", [client_id], |r| r.get(0)).optional().ok().flatten()
}

/// `OAuthApp` `revoked`: the app was uninstalled or deleted. Sent to its webhook URL with its
/// signing secret even though its webhook subscription goes with the install; not when that
/// webhook is switched off.
pub(crate) fn app_revoked(c: &Connection, client_id: &str) -> rusqlite::Result<()> {
    if !subscribed(c, client_id, "OAuthAuthorization")? {
        return Ok(());
    }
    let row: Option<(String, Option<String>, Option<String>)> =
        c.query_row("SELECT id, url, secret FROM webhooks WHERE app_client_id = ?1 AND enabled = 1", [client_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
    let Some((hook, Some(url), Some(secret))) = row else { return Ok(()) };
    // `webhookId` (Linear's `OAuthAppWebhookPayload`): the app's webhook, which goes with the
    // install right after this is queued.
    let payload = json!({
        "type": "OAuthApp", "action": "revoked", "createdAt": now(),
        "organizationId": db::organization_id(c).ok(), "oauthClientId": client_id, "webhookId": hook,
    });
    enqueue(c, None, Some((&url, &secret)), &payload)
}

/// `OAuthApp` `revoked` for one person's grant: `user_id` revoked an app they had authorized
/// for themselves (Settings › Authorized applications). Sent to the app's webhook URL, signed
/// with its signing secret, when the app has one; `userId` names who revoked it.
pub(crate) fn authorization_revoked(c: &Connection, client_id: &str, user_id: &str) -> rusqlite::Result<()> {
    if !subscribed(c, client_id, "OAuthAuthorization")? {
        return Ok(());
    }
    let row: Option<(Option<String>, Option<String>)> = c.query_row("SELECT webhook_url, webhook_secret FROM oauth_apps WHERE client_id = ?1", [client_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((Some(url), Some(secret))) = row.filter(|(u, _)| u.as_deref().is_some_and(|u| !u.is_empty())) else {
        return Ok(());
    };
    let hook = app_hook(c, client_id).unwrap_or_else(|| format!("app-{client_id}"));
    let payload = json!({
        "type": "OAuthApp", "action": "revoked", "createdAt": now(),
        "organizationId": db::organization_id(c).ok(), "oauthClientId": client_id, "userId": user_id, "webhookId": hook,
    });
    enqueue(c, None, Some((&url, &secret)), &payload)
}

pub(crate) fn subscribed(c: &Connection, client: &str, stream: &str) -> rusqlite::Result<bool> {
    Ok(super::apps::app_events(c, client)?.iter().any(|s| s == stream))
}

pub(crate) struct AppAccess {
    actor: String,
    all_public: bool,
    teams: std::collections::BTreeSet<String>,
}

/// Snapshot actual reach, including any admin restriction on an agent's public teams.
pub(crate) fn app_access(c: &Connection, client: &str) -> rusqlite::Result<Option<AppAccess>> {
    let Some((actor, all_public)) = c.query_row("SELECT actor_user_id, team_reach IS NULL FROM app_installs WHERE client_id = ?1", [client], |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))).optional()? else {
        return Ok(None);
    };
    let access = crate::access::Access::for_user(c, &actor)?;
    let mut teams = c.prepare("SELECT id FROM teams WHERE deleted_at IS NULL")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<std::collections::BTreeSet<String>>>()?;
    teams.retain(|t| access.sees_team(t));
    Ok(Some(AppAccess { actor, all_public, teams }))
}

/// Team creation, deletion and privacy edits can change reach without an install edit.
pub(crate) fn watching_apps(c: &Connection) -> rusqlite::Result<Vec<(String, AppAccess)>> {
    let mut stmt = c.prepare("SELECT DISTINCT app_client_id FROM webhooks WHERE app_client_id IS NOT NULL AND enabled = 1")?;
    let mut watched = vec![];
    for client in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let client = client?;
        if subscribed(c, &client, "PermissionChange")? && let Some(access) = app_access(c, &client)? {
            watched.push((client, access));
        }
    }
    Ok(watched)
}

pub(crate) fn app_teams_changed(c: &Connection, client_id: &str, before: Option<AppAccess>) -> rusqlite::Result<()> {
    let Some(old) = before else { return Ok(()) };
    let Some(hook) = app_hook(c, client_id) else {
        return Ok(());
    };
    if !subscribed(c, client_id, "PermissionChange")? {
        return Ok(());
    }
    let Some(new) = app_access(c, client_id)? else {
        return Ok(());
    };
    if old.teams == new.teams && old.all_public == new.all_public {
        return Ok(());
    }
    let payload = json!({
        "type": "PermissionChange", "action": "teamAccessChanged", "createdAt": now(),
        "organizationId": db::organization_id(c).ok(), "oauthClientId": client_id, "appUserId": new.actor,
        "addedTeamIds": new.teams.difference(&old.teams).collect::<Vec<_>>(),
        "removedTeamIds": old.teams.difference(&new.teams).collect::<Vec<_>>(),
        "canAccessAllPublicTeams": new.all_public,
    });
    enqueue(c, Some(&hook), None, &payload)
}

/// The installed apps whose user `user` is, with their webhook: (client id, webhook id).
fn app_of_user(store: &Store, user: &str) -> Option<(String, String)> {
    store
        .with_conn(|c| {
            let client: Option<String> = c.query_row("SELECT a.client_id FROM oauth_apps a JOIN app_installs i ON i.client_id = a.client_id WHERE a.actor_user_id = ?1", [user], |r| r.get(0)).optional()?;
            let Some(client) = client else { return Ok::<_, rusqlite::Error>(None) };
            if !subscribed(c, &client, "AppUserNotification")? {
                return Ok(None);
            }
            Ok(app_hook(c, &client).map(|h| (client, h)))
        })
        .ok()
        .flatten()
}

/// Send one notification per recipient for a new comment. A direct mention takes
/// precedence over the generic new-comment notification on a delegated issue.
fn app_notifications(env: &Env, op: &Op, prev: Option<&Json>) -> Vec<(String, String, String, Json)> {
    let mut out = vec![];
    let Some(row) = op.data.as_ref() else { return out };
    let actor = op.actor_id.as_deref().unwrap_or_default();
    let issue_row = |id: &str| env.store.with_conn(|c| read_row(c, &crate::schema::ISSUES, id).ok().flatten());
    let mut push = |user: &str, action: &str, issue: &str, comment: Option<&Json>| {
        if user.is_empty() || user == actor {
            return;
        }
        let Some((client, hook)) = app_of_user(&env.store, user) else {
            return;
        };
        let Some(i) = issue_row(issue) else { return };
        let visible = env.store.with_conn(|c| {
            let access = crate::access::Access::for_user(c, user)?;
            Ok::<_, rusqlite::Error>(access.sees_op(op) && access.sees_row(c, "issues", &i)?)
        });
        if !i["trashed_at"].is_null() || !visible.unwrap_or(false) {
            return;
        }
        let team = env.store.with_conn(|c| {
            c.query_row("SELECT id, key, name FROM teams WHERE id = ?1", [str_of(&i, "team_id")], |r| Ok(json!({"id": r.get::<_, String>(0)?, "key": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?}))).ok()
        });
        let author = env.store.with_conn(|c| read_row(c, &crate::schema::USERS, actor).ok().flatten()).map(|u| json!({
            "id": actor, "name": u["name"], "email": u["email"].as_str().unwrap_or_default(),
            "avatarUrl": u["avatar_url"], "url": format!("{}/profiles/{actor}", env.config.public_url),
        }));
        let mut n = json!({
            "id": uuid::Uuid::new_v4().to_string(), "type": action, "createdAt": op.created_at, "updatedAt": op.created_at,
            "userId": user, "actorId": op.actor_id, "actor": author, "issueId": issue,
            "issue": {"id": issue, "identifier": env.identifier(&i).ok(), "title": i["title"], "description": i["description"],
                "url": env.issue_url(&i).ok(), "teamId": i["team_id"], "team": team},
        });
        if let Some(c) = comment {
            n["commentId"] = c["id"].clone();
            n["comment"] = json!({ "id": c["id"], "body": c["body"], "userId": c["user_id"], "issueId": issue });
        }
        if op.entity == "reactions" {
            n["reactionEmoji"] = row["emoji"].clone();
        }
        out.push((client, hook, user.to_string(), json!({ "action": action, "notification": n })));
    };
    let mentions = |r: &Json, field: &str| crate::inbox::mentioned_user_ids(str_of(r, field).unwrap_or_default());
    match op.entity.as_str() {
        "issues" if row["trashed_at"].is_null() => {
            let id = str_of(row, "id").unwrap_or_default();
            for key in ["delegate_id", "assignee_id"] {
                let (was, is) = (prev.and_then(|p| str_of(p, key)), str_of(row, key));
                if was != is {
                    if let Some(u) = is {
                        push(u, "issueAssignedToYou", id, None);
                    }
                    if let Some(u) = was {
                        push(u, "issueUnassignedFromYou", id, None);
                    }
                } else if let (Some(p), Some(u)) = (prev, is)
                    && p["state_id"] != row["state_id"]
                {
                    push(u, "issueStatusChanged", id, None);
                }
            }
            if prev.is_none_or(|p| p["description"] != row["description"]) {
                let old = prev.map(|p| mentions(p, "description")).unwrap_or_default();
                for u in mentions(row, "description").iter().filter(|u| !old.contains(u)) {
                    push(u, "issueMention", id, None);
                }
            }
        }
        "comments" => {
            let Some(issue) = str_of(row, "issue_id") else {
                return out;
            };
            let mentioned = mentions(row, "body");
            let old = prev.map(|p| mentions(p, "body")).unwrap_or_default();
            for u in mentioned.iter().filter(|u| !old.contains(u)) {
                push(u, "issueCommentMention", issue, Some(row));
            }
            if prev.is_none()
                && let Some(i) = issue_row(issue)
            {
                for u in ["delegate_id", "assignee_id"].iter().filter_map(|k| str_of(&i, k)) {
                    if !mentioned.iter().any(|m| m == u) {
                        push(u, "issueNewComment", issue, Some(row));
                    }
                }
            }
        }
        "reactions" if prev.is_none() => {
            if let Some(id) = str_of(row, "comment_id") {
                if let Some(c) = env.store.with_conn(|c| read_row(c, &crate::schema::COMMENTS, id).ok().flatten())
                    && let (Some(issue), Some(user)) = (str_of(&c, "issue_id"), str_of(&c, "user_id"))
                {
                    push(user, "issueCommentReaction", issue, Some(&c));
                }
            } else if let Some(issue) = str_of(row, "issue_id")
                && let Some(i) = issue_row(issue)
                && let Some(user) = str_of(&i, "creator_id")
            {
                push(user, "issueEmojiReaction", issue, None);
            }
        }
        _ => {}
    }
    out
}

/// Streams that follow the op log: `IssueSLA` `set` and app users' notifications.
pub(crate) fn dispatch(env: &Env, op: &Op) {
    if op.audience.is_some() {
        return;
    }
    let prev = super::webhooks::previous(&env.store, op);
    for (client, hook, user, extra) in app_notifications(env, op, prev.as_ref()) {
        let mut payload = json!({
            "type": "AppUserNotification", "createdAt": op.created_at, "organizationId": org_id(&env.store),
            "oauthClientId": client, "appUserId": user,
        });
        if let (Some(p), Some(e)) = (payload.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        tokio::spawn(super::webhooks::deliver(env.store.clone(), env.config.clone(), hook, payload));
    }
    if op.entity == "issues"
        && let Some(row) = op.data.as_ref()
        && let Some(deadline) = str_of(row, "sla_breaches_at")
        && prev.as_ref().and_then(|p| str_of(p, "sla_breaches_at")) != Some(deadline)
        && !row["trashed_at"].is_string()
    {
        sla_event(env, row, "set", deadline);
    }
}

/// Send an `IssueSLA` event about `issue` to the webhooks subscribed to it that may see it.
fn sla_event(env: &Env, issue: &Json, action: &str, deadline: &str) {
    let team = str_of(issue, "team_id").unwrap_or_default().to_string();
    let hooks = env.store.with_conn(|c| plain_rows(c, "SELECT * FROM webhooks WHERE enabled = 1", [])).unwrap_or_default();
    for hook in hooks {
        let types: Vec<String> = hook["resource_types"].as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        let team_hook = str_of(&hook, "team_id") == Some(team.as_str());
        let wants_sla = match str_of(&hook, "app_client_id") {
            Some(client) => env.store.with_conn(|c| subscribed(c, client, "IssueSLA")).unwrap_or(false),
            None => types.iter().any(|t| t == "IssueSLA"),
        };
        if !wants_sla || !(team_hook || hook["all_public_teams"].as_i64() == Some(1)) {
            continue;
        }
        // Only deadlines reached after the webhook was made: no flood of old breaches.
        if action != "set" && str_of(&hook, "created_at").is_some_and(|c| c > deadline) {
            continue;
        }
        let sees = env.store.with_conn(|c| super::rest_hooks::view(c, &hook).and_then(|a| a.map_or(Ok(false), |a| a.sees_row(c, "issues", issue)))).unwrap_or(false);
        if !sees {
            continue;
        }
        let data = super::webhooks::shape_row(env, "issues", issue);
        let payload = json!({
            "type": "IssueSLA", "action": action, "createdAt": now(), "organizationId": org_id(&env.store),
            "issueData": data, "url": data["url"],
        });
        tokio::spawn(super::webhooks::deliver(env.store.clone(), env.config.clone(), str_of(&hook, "id").unwrap_or_default().to_string(), payload));
    }
}

/// On the dispatcher's tick: `IssueSLA` `highRisk` and `breached` for deadlines that have come
/// (store clock), each once per deadline; open issues only.
pub(crate) fn sla_tick(env: &Env) {
    let now = crate::time::format_ts(env.store.now_ms());
    let due: Vec<Json> = env
        .store
        .with_conn(|c| {
            plain_rows(
                c,
                "SELECT i.id FROM issues i JOIN workflow_states s ON s.id = i.state_id \
                 WHERE i.sla_high_risk_at IS NOT NULL AND i.sla_high_risk_at <= ?1 AND i.trashed_at IS NULL AND i.archived_at IS NULL \
                 AND s.type NOT IN ('completed', 'canceled') \
                 AND NOT EXISTS (SELECT 1 FROM webhook_sla_sent w WHERE w.issue_id = i.id AND w.deadline = i.sla_breaches_at AND w.action = CASE WHEN i.sla_breaches_at <= ?1 THEN 'breached' ELSE 'highRisk' END)",
                [&now],
            )
        })
        .unwrap_or_default();
    for d in due {
        let Some(issue) = str_of(&d, "id").and_then(|id| env.store.with_conn(|c| read_row(c, &crate::schema::ISSUES, id).ok().flatten())) else { continue };
        let Some(deadline) = str_of(&issue, "sla_breaches_at").map(str::to_string) else { continue };
        let action = if deadline.as_str() <= now.as_str() { "breached" } else { "highRisk" };
        let fresh = env
            .store
            .with_conn(|c| c.execute("INSERT OR IGNORE INTO webhook_sla_sent (issue_id, action, deadline) VALUES (?1, ?2, ?3)", params![issue["id"].as_str(), action, deadline]))
            .unwrap_or(0);
        if fresh > 0 {
            sla_event(env, &issue, action, &deadline);
        }
    }
}

/// Deliver queued non-data events (`webhook_outbox`).
pub(crate) fn drain(store: &Arc<Store>, config: &Arc<Config>) {
    let rows = store.with_conn(|c| plain_rows(c, "SELECT * FROM webhook_outbox ORDER BY id LIMIT 200", [])).unwrap_or_default();
    for r in rows {
        let id = r["id"].as_i64().unwrap_or_default();
        if store.with_conn(|c| c.execute("DELETE FROM webhook_outbox WHERE id = ?1", [id])).unwrap_or(0) == 0 {
            continue;
        }
        let Some(payload) = str_of(&r, "payload").and_then(|p| serde_json::from_str::<Json>(p).ok()) else { continue };
        match (str_of(&r, "webhook_id"), str_of(&r, "url"), str_of(&r, "secret")) {
            (Some(hook), _, _) => {
                tokio::spawn(super::webhooks::deliver(store.clone(), config.clone(), hook.to_string(), payload));
            }
            (None, Some(url), Some(secret)) => {
                tokio::spawn(send_fixed(store.clone(), config.clone(), url.to_string(), secret.to_string(), payload));
            }
            _ => {}
        }
    }
}

/// A signed POST to a URL whose webhook is gone (an app's revocation), with the usual retries;
/// failures are logged only (there is no webhook to record them on).
async fn send_fixed(store: Arc<Store>, config: Arc<Config>, url: String, secret: String, mut payload: Json) {
    let delivery = uuid::Uuid::new_v4().to_string();
    let ty = payload["type"].as_str().unwrap_or_default().to_string();
    for attempt in 0..=config.webhook_retries.len() {
        if attempt > 0 {
            tokio::time::sleep(config.webhook_retries[attempt - 1]).await;
        }
        let ts = now_ms();
        payload["webhookTimestamp"] = json!(ts);
        let body = serde_json::to_vec(&payload).unwrap_or_default();
        let error = match crate::outbound::guard(&store, &url).await {
            Err(e) => format!("not sent: {e}"),
            Ok((host, addr)) => {
                let pinned = crate::outbound::pinned_client(&host, addr, config.webhook_timeout);
                match super::webhooks::post(&pinned, &url, &delivery, &ty, ts, &secret, body).await {
                    None => return,
                    Some((_, e)) => e,
                }
            }
        };
        tracing::warn!(attempt, "{ty} webhook delivery failed: {error}");
    }
}
