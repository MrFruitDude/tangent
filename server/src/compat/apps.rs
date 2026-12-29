//! OAuth apps: registration (JSON, a URL-prefilled form or a manifest), management (callback
//! URLs, rotating the client and webhook signing secrets, private or public), workspace installs
//! that act as the app's own user, people's grants (SEC-10), install approvals (SEC-17) and the
//! self-hosted app directory (API-35).
//!
//! - Private apps (the default) can be authorized only by their owner and workspace admins.
//!   Public apps can be authorized by any member and can be submitted to the directory, which
//!   lists them once an admin approves the listing.
//! - The workspace permission `install_apps` (members by default) says who may authorize an app
//!   without approval. Below it, a member asks with a reason; owners are notified, approve or
//!   decline, and the member is notified of the decision. An approved app may then be authorized
//!   by any member.
//! - An install (`actor=app` or the client-credentials grant) gives the app a system user that
//!   sees public teams plus the private teams the installing admin picked (`access.rs`).

use super::oauth::{csrf_for, escape, random, session};
use super::{Caller, CompatState, authenticate};
use crate::audit::Origin;
use crate::schema;
use crate::store::{Store, hash_token, record};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS oauth_grants (
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  client_id TEXT NOT NULL REFERENCES oauth_apps(client_id) ON DELETE CASCADE,
  scopes TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (user_id, client_id)
);

CREATE TABLE IF NOT EXISTS app_installs (
  client_id TEXT PRIMARY KEY REFERENCES oauth_apps(client_id) ON DELETE CASCADE,
  actor_user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  installer_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  scopes TEXT NOT NULL,
  team_ids TEXT NOT NULL DEFAULT '[]',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS app_installs_actor ON app_installs(actor_user_id);

CREATE TABLE IF NOT EXISTS app_requests (
  id TEXT PRIMARY KEY,
  client_id TEXT NOT NULL REFERENCES oauth_apps(client_id) ON DELETE CASCADE,
  requester_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  reason TEXT NOT NULL,
  scopes TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending',
  decided_by TEXT REFERENCES users(id) ON DELETE SET NULL,
  decided_at TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS app_requests_client ON app_requests(client_id, status);
"#;

/// Columns added to tables from before apps could be managed.
const ADDED: &[(&str, &str, &str)] = &[
    ("oauth_apps", "description", "TEXT"),
    ("oauth_apps", "developer", "TEXT"),
    ("oauth_apps", "developer_url", "TEXT"),
    ("oauth_apps", "icon_url", "TEXT"),
    ("oauth_apps", "webhook_url", "TEXT"),
    ("oauth_apps", "webhook_events", "TEXT"),
    ("oauth_apps", "catalog_id", "TEXT"),
    ("oauth_apps", "marketplace_install_url", "TEXT"),
    ("oauth_apps", "webhook_secret", "TEXT"),
    ("oauth_apps", "scopes", "TEXT NOT NULL DEFAULT 'read'"),
    ("oauth_apps", "public", "INTEGER NOT NULL DEFAULT 0"),
    ("oauth_apps", "client_credentials", "INTEGER NOT NULL DEFAULT 0"),
    ("oauth_apps", "listing", "TEXT NOT NULL DEFAULT 'none'"),
    ("oauth_apps", "showcase", "TEXT NOT NULL DEFAULT '[]'"),
    ("oauth_apps", "actor_user_id", "TEXT"),
    ("oauth_apps", "updated_at", "TEXT"),
    ("oauth_tokens", "via", "TEXT"),
    ("webhooks", "app_client_id", "TEXT"),
];

fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| r.get(0))?;
    Ok(n > 0)
}

/// Add the columns and tables. Each step checks first, so it costs a few lookups per start.
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    for (table, column, decl) in ADDED {
        if !has_column(conn, table, column)? {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
            // Before apps could be private, any member could authorize any registered app:
            // apps from then stay that way. Runs once, when the column is added.
            if (*table, *column) == ("oauth_apps", "public") {
                conn.execute("UPDATE oauth_apps SET public = 1", [])?;
            }
        }
    }
    conn.execute_batch(MIGRATIONS)
}

// ---- the app record ------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct App {
    pub client_id: String,
    pub name: String,
    pub secret_hash: String,
    pub redirect_uris: Vec<String>,
    pub owner_id: Option<String>,
    pub description: Option<String>,
    pub developer: Option<String>,
    pub developer_url: Option<String>,
    pub icon_url: Option<String>,
    pub webhook_url: Option<String>,
    pub scopes: String,
    pub public: bool,
    pub client_credentials: bool,
    pub listing: String,
    pub catalog_id: Option<String>,
    pub marketplace_install_url: Option<String>,
    pub showcase: Vec<String>,
    pub actor_user_id: Option<String>,
    /// Registered by an MCP client (`mcp_auth.rs`), not made by someone in the workspace.
    pub dynamic: bool,
}

const APP_COLUMNS: &str = "client_id, name, secret_hash, redirect_uris, owner_id, description, developer, developer_url, icon_url, webhook_url, scopes, public, client_credentials, listing, showcase, actor_user_id, dynamic, catalog_id, marketplace_install_url";

fn app_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<App> {
    Ok(App {
        client_id: r.get(0)?,
        name: r.get(1)?,
        secret_hash: r.get(2)?,
        redirect_uris: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
        owner_id: r.get(4)?,
        description: r.get(5)?,
        developer: r.get(6)?,
        developer_url: r.get(7)?,
        icon_url: r.get(8)?,
        webhook_url: r.get(9)?,
        scopes: r.get(10)?,
        public: r.get(11)?,
        client_credentials: r.get(12)?,
        listing: r.get(13)?,
        showcase: serde_json::from_str(&r.get::<_, String>(14)?).unwrap_or_default(),
        actor_user_id: r.get(15)?,
        dynamic: r.get(16)?,
        catalog_id: r.get(17)?,
        marketplace_install_url: r.get(18)?,
    })
}

pub fn app(store: &Store, client_id: &str) -> Option<App> {
    store.with_conn(|c| app_in(c, client_id).ok().flatten())
}

pub(crate) fn app_in(c: &Connection, client_id: &str) -> rusqlite::Result<Option<App>> {
    c.query_row(&format!("SELECT {APP_COLUMNS} FROM oauth_apps WHERE client_id = ?1"), [client_id], app_row).optional()
}

fn apps_where(store: &Store, clause: &str, arg: &str) -> rusqlite::Result<Vec<App>> {
    store.with_conn(|c| c.prepare(&format!("SELECT {APP_COLUMNS} FROM oauth_apps {clause} ORDER BY created_at, client_id"))?.query_map([arg], app_row)?.collect())
}

/// Bind a review decision to the public fields the reviewer saw. Usage counters and
/// secret rotation never affect a listing.
fn listing_revision(a: &App) -> String {
    hash_token(&json!([a.client_id, a.public, a.listing, a.name, a.description, a.developer,
        a.developer_url, a.icon_url, a.redirect_uris, a.scopes, a.catalog_id, a.showcase,
        a.marketplace_install_url]).to_string())
}

/// The app as the management API shows it (never a secret).
fn app_json(store: &Store, a: &App) -> Value {
    let install: Option<(String, String, Option<String>)> = store
        .with_conn(|c| c.query_row("SELECT scopes, team_ids, installer_id FROM app_installs WHERE client_id = ?1", [&a.client_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional())
        .ok()
        .flatten();
    let grants: i64 = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM oauth_grants WHERE client_id = ?1", [&a.client_id], |r| r.get(0))).unwrap_or(0);
    json!({
        "listingRevision": listing_revision(a), "marketplaceInstallUrl": a.marketplace_install_url, "catalogId": a.catalog_id, "clientId": a.client_id, "name": a.name, "redirectUris": a.redirect_uris, "ownerId": a.owner_id,
        "description": a.description, "developer": a.developer, "developerUrl": a.developer_url, "iconUrl": a.icon_url,
        "webhookEvents": store.with_conn(|c| app_events(c, &a.client_id)).ok(), "webhookUrl": a.webhook_url, "scopes": a.scopes.split_whitespace().collect::<Vec<_>>(), "public": a.public,
        "clientCredentials": a.client_credentials, "listing": a.listing, "showcase": a.showcase, "actorUserId": a.actor_user_id, "dynamic": a.dynamic,
        "installed": install.as_ref().map(|(s, t, by)| json!({ "scopes": s.split_whitespace().collect::<Vec<_>>(), "teamIds": serde_json::from_str::<Value>(t).unwrap_or(json!([])), "installerId": by })),
        "authorizedUsers": grants,
    })
}

/// A person's readable name for a scope.
pub fn scope_label(s: &str) -> &str {
    match s {
        "read" => "Read your workspace's issues, projects and people",
        "write" => "Create and change anything you can",
        "issues:create" => "Create issues",
        "comments:create" => "Write comments",
        "admin" => "Manage webhooks and other admin settings",
        "customer:read" => "Read customers",
        "customer:write" => "Change customers",
        "initiative:read" => "Read initiatives",
        "initiative:write" => "Change initiatives",
        "app:mentionable" => "Be mentioned in comments and descriptions",
        "app:assignable" => "Be delegated issues",
        other => other,
    }
}

// ---- policy --------------------------------------------------------------------------------

pub enum Denial {
    Forbidden(String),
    /// A member below `install_apps` must ask a workspace owner first.
    NeedsApproval { pending: bool },
}

fn is_admin(conn: &Connection, user: &str) -> rusqlite::Result<bool> {
    Ok(crate::auth::role_of(conn, user)?.as_deref().is_some_and(crate::access::is_admin_role))
}

/// App approval is an owner power above admins (MEM-07): only owners decide app requests.
fn is_owner(conn: &Connection, user: &str) -> rusqlite::Result<bool> {
    Ok(crate::auth::role_of(conn, user)?.as_deref() == Some("owner"))
}

/// Whether `user` may authorize `app` as `actor` right now.
pub fn may_authorize(store: &Store, app: &App, user: &str, actor: &str) -> Result<(), Denial> {
    let r = store.with_conn(|c| -> rusqlite::Result<Result<(), Denial>> {
        let role = crate::auth::role_of(c, user)?;
        let Some(role) = role else { return Ok(Err(Denial::Forbidden("Your account cannot authorize apps.".into()))) };
        if role == "guest" {
            return Ok(Err(Denial::Forbidden("Guests cannot connect apps to the workspace.".into())));
        }
        let admin = crate::access::is_admin_role(&role);
        if actor == "app" && !admin {
            return Ok(Err(Denial::Forbidden("Only workspace admins can install an app for the whole workspace.".into())));
        }
        if !app.public && !admin && app.owner_id.as_deref() != Some(user) {
            return Ok(Err(Denial::Forbidden("This app is private: only its developer and workspace admins can authorize it.".into())));
        }
        if actor == "app" || crate::members::allowed(c, "install_apps", user)? {
            return Ok(Ok(()));
        }
        let granted: i64 = c.query_row("SELECT COUNT(*) FROM oauth_grants WHERE user_id = ?1 AND client_id = ?2", params![user, app.client_id], |r| r.get(0))?;
        let approved: i64 = c.query_row("SELECT COUNT(*) FROM app_requests WHERE client_id = ?1 AND status = 'approved'", [&app.client_id], |r| r.get(0))?;
        if granted > 0 || approved > 0 || app.owner_id.as_deref() == Some(user) {
            return Ok(Ok(()));
        }
        let pending: i64 = c.query_row("SELECT COUNT(*) FROM app_requests WHERE client_id = ?1 AND requester_id = ?2 AND status = 'pending'", params![app.client_id, user], |r| r.get(0))?;
        Ok(Err(Denial::NeedsApproval { pending: pending > 0 }))
    });
    r.unwrap_or_else(|e| Err(Denial::Forbidden(e.to_string())))
}

/// Whether `user` may connect this self-registered client as an agent of their own. Whoever may
/// connect an app as themselves may do that. Once it is someone's agent, only they and admins can:
/// otherwise anyone with the client's public ID could take over another person's agent.
pub fn may_join(store: &Store, app: &App, user: &str) -> Result<(), Denial> {
    may_authorize(store, app, user, "user")?;
    let taken = store.with_conn(|c| -> rusqlite::Result<bool> {
        let owner: Option<Option<String>> = c.query_row("SELECT installer_id FROM app_installs WHERE client_id = ?1", [&app.client_id], |r| r.get(0)).optional()?;
        Ok(owner.is_some_and(|o| o.as_deref() != Some(user)) && !is_admin(c, user)?)
    });
    match taken {
        Ok(false) => Ok(()),
        Ok(true) => Err(Denial::Forbidden("This connection is already another person's agent. Add Tangent to your client again to connect your own.".into())),
        Err(e) => Err(Denial::Forbidden(e.to_string())),
    }
}

pub fn grant_scopes(store: &Store, user: &str, client_id: &str) -> Vec<String> {
    let s: Option<String> = store.with_conn(|c| c.query_row("SELECT scopes FROM oauth_grants WHERE user_id = ?1 AND client_id = ?2", params![user, client_id], |r| r.get(0)).optional()).ok().flatten();
    s.map(|s| s.split_whitespace().map(str::to_string).collect()).unwrap_or_default()
}

pub fn install_scopes(store: &Store, client_id: &str) -> Vec<String> {
    let s: Option<String> = store.with_conn(|c| c.query_row("SELECT scopes FROM app_installs WHERE client_id = ?1", [client_id], |r| r.get(0)).optional()).ok().flatten();
    s.map(|s| s.split_whitespace().map(str::to_string).collect()).unwrap_or_default()
}

/// Record (or widen) a person's grant: the union of what they granted before and `scopes`.
pub fn widen_grant(store: &Store, user: &str, client_id: &str, scopes: &[String], origin: &Origin) -> rusqlite::Result<Vec<String>> {
    let mut all = grant_scopes(store, user, client_id);
    let before = all.clone();
    for s in scopes {
        if !all.contains(s) {
            all.push(s.clone());
        }
    }
    let now = store.now_ms();
    let ts = crate::time::format_ts(now);
    store.with_conn(|c| {
        c.execute(
            "INSERT INTO oauth_grants (user_id, client_id, scopes, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4) \
             ON CONFLICT(user_id, client_id) DO UPDATE SET scopes = excluded.scopes, updated_at = excluded.updated_at",
            params![user, client_id, all.join(" "), ts],
        )?;
        if before != all {
            crate::audit::log(c, origin, now, "oauth.authorized", Some(user), Some(("user", user)), json!({ "client_id": client_id, "scopes": all, "added": all.iter().filter(|s| !before.contains(s)).collect::<Vec<_>>() }))?;
        }
        Ok::<(), rusqlite::Error>(())
    })?;
    Ok(all)
}

/// The app's system user, created the first time it is installed (synced, so the apps show its
/// name on what it does).
fn ensure_actor(store: &Store, app: &App) -> anyhow::Result<String> {
    if let Some(id) = &app.actor_user_id {
        // Reactivate after an uninstall.
        store.write_internal("", |tx, ctx| {
            if tx.execute("UPDATE users SET active = 1, name = ?2 WHERE id = ?1 AND (active = 0 OR name != ?2)", params![id, app.name])? > 0 {
                record(tx, ctx, &schema::USERS, id, None)?;
            }
            Ok(())
        })?;
        return Ok(id.clone());
    }
    let id = uuid::Uuid::new_v4().to_string();
    store.write_internal("", |tx, ctx| {
        tx.execute(
            "INSERT INTO users (id, name, email, color, created_at, kind, role, active) VALUES (?1, ?2, NULL, '#6E79D6', ?3, 'system', 'member', 1)",
            params![id, app.name, ctx.ts],
        )?;
        tx.execute("UPDATE oauth_apps SET actor_user_id = ?1 WHERE client_id = ?2", params![id, app.client_id])?;
        record(tx, ctx, &schema::USERS, &id, None)
    })?;
    Ok(id)
}

/// An admin installs `app` for the workspace with `scopes` and the private `teams` they picked
/// (ids they can see). Returns the app's actor user.
pub fn install(store: &Store, app: &App, installer: &str, scopes: &[String], teams: &[String], origin: &Origin) -> Result<String, String> {
    let access = store.access_for(installer).map_err(|e| e.to_string())?;
    let mut picked: Vec<String> = vec![];
    for t in teams {
        let private = store.with_conn(|c| crate::access::team_is_private(c, t)).map_err(|e| e.to_string())?;
        if !private || !access.sees_team(t) {
            return Err("pick only private teams you can see".into());
        }
        if !picked.contains(t) {
            picked.push(t.clone());
        }
    }
    let actor = ensure_actor(store, app).map_err(|e| e.to_string())?;
    let now = store.now_ms();
    let ts = crate::time::format_ts(now);
    store
        .with_conn(|c| -> rusqlite::Result<()> {
            let tx = c.unchecked_transaction()?;
            let c = &tx;
            let before = super::webhook_streams::app_access(c, &app.client_id)?;
            c.execute(
                "INSERT INTO app_installs (client_id, actor_user_id, installer_id, scopes, team_ids, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6) \
                 ON CONFLICT(client_id) DO UPDATE SET actor_user_id = excluded.actor_user_id, installer_id = excluded.installer_id, scopes = excluded.scopes, team_ids = excluded.team_ids, updated_at = excluded.updated_at",
                params![app.client_id, actor, installer, scopes.join(" "), serde_json::to_string(&picked).unwrap_or_default(), ts],
            )?;
            app_webhook(c, app, &ts)?;
            // A reinstall that changes the private teams tells the app (API-13).
            super::webhook_streams::app_teams_changed(c, &app.client_id, before)?;
            crate::audit::log(c, origin, now, "oauth.app_installed", Some(installer), None, json!({ "client_id": app.client_id, "scopes": scopes, "team_ids": picked }))?;
            tx.commit()
        })
        .map_err(|e| e.to_string())?;
    crate::agent_apps::sync_user(store, &app.client_id).map_err(|e| e.to_string())?;
    Ok(actor)
}

/// The client-credentials grant: install with public teams only if nobody installed it, else
/// keep the admin's team choice. Requesting different scopes replaces the install's scopes.
pub fn install_for_client(store: &Store, app: &App, scopes: &[String]) -> Result<String, String> {
    let actor = ensure_actor(store, app).map_err(|e| e.to_string())?;
    let ts = crate::time::format_ts(store.now_ms());
    store
        .with_conn(|c| -> rusqlite::Result<()> {
            c.execute(
                "INSERT INTO app_installs (client_id, actor_user_id, installer_id, scopes, team_ids, created_at, updated_at) VALUES (?1, ?2, NULL, ?3, '[]', ?4, ?4) \
                 ON CONFLICT(client_id) DO UPDATE SET scopes = excluded.scopes, updated_at = excluded.updated_at",
                params![app.client_id, actor, scopes.join(" "), ts],
            )?;
            app_webhook(c, app, &ts)
        })
        .map_err(|e| e.to_string())?;
    crate::agent_apps::sync_user(store, &app.client_id).map_err(|e| e.to_string())?;
    Ok(actor)
}

/// Installed apps with a webhook URL get a workspace webhook signed with the app's signing secret.
fn app_webhook(c: &Connection, app: &App, ts: &str) -> rusqlite::Result<()> {
    let Some(url) = app.webhook_url.as_deref().filter(|u| !u.is_empty()) else { return Ok(()) };
    let secret: Option<String> = c.query_row("SELECT webhook_secret FROM oauth_apps WHERE client_id = ?1", [&app.client_id], |r| r.get(0))?;
    let Some(secret) = secret else { return Ok(()) };
    let existing: i64 = c.query_row("SELECT COUNT(*) FROM webhooks WHERE app_client_id = ?1", [&app.client_id], |r| r.get(0))?;
    if existing == 0 {
        c.execute(
            "INSERT INTO webhooks (id, label, url, secret, team_id, all_public_teams, resource_types, enabled, creator_id, created_at, updated_at, app_client_id) \
             VALUES (?1, ?2, ?3, ?4, NULL, 1, '[\"Issue\",\"Comment\",\"IssueLabel\",\"Project\",\"Cycle\"]', 1, NULL, ?5, ?5, ?6)",
            params![uuid::Uuid::new_v4().to_string(), format!("App: {}", app.name), url, secret, ts, app.client_id],
        )?;
    }
    Ok(())
}

/// Checkboxes for the private teams an installing admin may give the app.
pub fn private_team_choices(store: &Store, user: &str, client_id: &str) -> String {
    let access = match store.access_for(user) {
        Ok(a) => a,
        Err(_) => return String::new(),
    };
    let teams: Vec<(String, String, String)> = store
        .with_conn(|c| c.prepare("SELECT id, key, name FROM teams WHERE private = 1 ORDER BY name")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<Vec<_>>>())
        .unwrap_or_default();
    let chosen: Vec<String> = store
        .with_conn(|c| c.query_row("SELECT team_ids FROM app_installs WHERE client_id = ?1", [client_id], |r| r.get::<_, String>(0)).optional())
        .ok()
        .flatten()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let boxes: String = teams
        .iter()
        .filter(|(id, ..)| access.sees_team(id))
        .map(|(id, key, name)| {
            format!(r#"<label class="check"><input type="checkbox" name="team" value="{}"{}> {} <span>{}</span></label>"#, escape(id), if chosen.contains(id) { " checked" } else { "" }, escape(name), escape(key))
        })
        .collect();
    if boxes.is_empty() {
        return "<p class=\"note\">The app will see every public team.</p>".into();
    }
    format!("<fieldset><legend>It sees every public team. Also give it these private teams:</legend>{boxes}</fieldset>")
}

// ---- pages ---------------------------------------------------------------------------------

const STYLE: &str = r#"
:root { --ground:#f4f5f6; --panel:#fff; --ink:#17181b; --muted:#62666d; --line:#e1e2e5; --accent:#6e79d6; --accent-ink:#fff; --err:#d93f45; color-scheme: light dark; }
@media (prefers-color-scheme: dark) { :root { --ground:#101113; --panel:#17181b; --ink:#f7f8f8; --muted:#8a8f98; --line:#2a2c30; --err:#f2777b; } }
* { box-sizing: border-box; }
body { margin:0; min-height:100vh; display:grid; place-items:center; padding:24px 16px; background:var(--ground); color:var(--ink); font:15px/1.5 -apple-system,BlinkMacSystemFont,"SF Pro Text","Segoe UI",system-ui,sans-serif; }
main { width:100%; max-width:28rem; background:var(--panel); border:1px solid var(--line); border-radius:14px; padding:28px; }
main.wide { max-width:46rem; }
h1 { font-size:21px; line-height:1.25; letter-spacing:-0.01em; margin:0 0 8px; font-weight:650; }
h2 { font-size:15px; margin:0 0 4px; font-weight:600; }
p { margin:0 0 14px; } .lede { color:var(--muted); } .lede strong, .who strong { color:var(--ink); font-weight:560; }
.who { font-size:13px; color:var(--muted); margin:0 0 14px; } .note { color:var(--muted); font-size:13px; }
ul.scopes { list-style:none; padding:0; margin:0 0 18px; border:1px solid var(--line); border-radius:10px; }
ul.scopes li { display:flex; justify-content:space-between; gap:8px; padding:9px 12px; font-size:14px; }
ul.scopes li + li { border-top:1px solid var(--line); }
em.new { font-style:normal; font-size:11px; font-weight:600; color:var(--accent); border:1px solid var(--accent); border-radius:5px; padding:0 6px; align-self:center; }
label { display:block; font-size:13px; font-weight:560; margin:0 0 6px; }
input, textarea, select { width:100%; font:inherit; color:inherit; background:transparent; border:1px solid var(--line); border-radius:8px; padding:9px 11px; margin:0 0 14px; }
label.check { display:flex; align-items:center; gap:8px; font-weight:450; margin:0 0 8px; } label.check input { width:auto; margin:0; } label.check span { color:var(--muted); font-size:12px; }
fieldset { border:1px solid var(--line); border-radius:10px; padding:10px 12px 4px; margin:0 0 16px; } legend { font-size:13px; color:var(--muted); padding:0 4px; }
button { display:inline-flex; justify-content:center; align-items:center; width:100%; font:inherit; font-weight:560; cursor:pointer; border:0; border-radius:8px; padding:10px 14px; background:var(--accent); color:var(--accent-ink); }
button.secondary { background:transparent; color:var(--ink); border:1px solid var(--line); }
.row { display:flex; gap:8px; } .row ~ .note, form ~ .note { margin-top:14px; } .err { color:var(--err); font-size:14px; }
details.alt { margin-top:16px; color:var(--muted); font-size:13px; } details.alt summary { cursor:pointer; margin-bottom:10px; }
code { font:13px/1.4 ui-monospace,"SF Mono",Menlo,monospace; word-break:break-all; }
.key { border:1px solid var(--line); border-radius:10px; margin:0 0 14px; } .key div { padding:10px 12px; } .key div + div { border-top:1px solid var(--line); } .key span { display:block; font-size:12px; color:var(--muted); }
.apps { display:grid; gap:12px; } .card { display:grid; grid-template-columns:48px 1fr auto; gap:14px; align-items:start; border:1px solid var(--line); border-radius:12px; padding:14px; }
.card img.icon, .card .icon { width:48px; height:48px; border-radius:11px; background:var(--ground); object-fit:cover; display:grid; place-items:center; font-weight:650; color:var(--muted); }
.card .shots { display:flex; gap:8px; margin-top:8px; overflow-x:auto; } .card .shots img { height:72px; border-radius:6px; border:1px solid var(--line); }
a.install { display:inline-block; text-decoration:none; font-weight:560; font-size:13px; border:1px solid var(--line); color:var(--ink); border-radius:8px; padding:6px 12px; white-space:nowrap; }
[hidden] { display:none !important; }
@media (max-width: 520px) { .card { grid-template-columns:40px 1fr; } .card a.install { grid-column: 2; justify-self:start; } }
"#;

/// The script on a consent page that signs in with an emailed code or a pasted token, then
/// reloads: the page then shows every choice. Without scripts a pasted token authorizes directly.
pub const SIGNIN_SCRIPT: &str = r#"
const ef = document.getElementById('email-form'), cf = document.getElementById('code-form'), err = document.getElementById('err');
let email = '';
const fail = (m) => { err.textContent = m; err.hidden = false; };
const post = async (url, body) => { const r = await fetch(url, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) }); const j = await r.json().catch(() => ({})); if (!r.ok) throw new Error((j.error && j.error.message) || 'That did not work. Try again.'); return j; };
if (ef) ef.addEventListener('submit', async (e) => { e.preventDefault(); err.hidden = true; email = document.getElementById('email').value;
  try { await post('/api/auth/email/start', { email }); ef.hidden = true; cf.hidden = false; document.getElementById('code').focus(); } catch (x) { fail(x.message); } });
if (cf) cf.addEventListener('submit', async (e) => { e.preventDefault(); err.hidden = true;
  try { const out = await post('/api/auth/email/verify', { email, code: document.getElementById('code').value }); await post('/oauth/session', { token: out.token }); location.reload(); } catch (x) { fail(x.message); } });
const tf = document.getElementById('token-form');
if (tf) tf.addEventListener('submit', async (e) => { if (e.submitter && e.submitter.value === 'deny') return; e.preventDefault(); err.hidden = true;
  try { await post('/oauth/session', { token: document.getElementById('token').value.trim() }); location.reload(); } catch (x) { fail('That token did not work. Check it and try again.'); } });
"#;

/// How a person signs in on these pages: with an emailed code, or a pasted token as the way out.
/// Where the server sends no mail the token is the only way, so it is what the page asks for.
/// `hidden` are more fields of the token form, `buttons` what it offers.
pub fn signin(mail: bool, hidden: &str, buttons: &str) -> String {
    let token = format!(
        r#"<form id="token-form" method="post" action="/oauth/authorize">{hidden}<label for="token">Tangent token or API key</label>
<input id="token" name="token" type="password" autocomplete="off" required>
<div class="row">{buttons}</div></form>"#
    );
    let err = r#"<p id="err" class="err" role="alert" hidden></p>"#;
    if !mail {
        return format!(
            r#"<section id="signin">{token}{err}<p class="note">Whoever runs this server has the first token. In the app you make your own under Settings, API. A teammate gets one by accepting an invite.</p></section>"#
        );
    }
    format!(
        r#"<section id="signin"><form id="email-form"><label for="email">Sign in with your work email</label>
<input id="email" type="email" autocomplete="email" required><button type="submit">Email me a code</button></form>
<form id="code-form" hidden><label for="code">Enter the 6-digit code we sent you</label>
<input id="code" inputmode="numeric" autocomplete="one-time-code" required><button type="submit">Sign in</button></form>
{err}</section>
<details class="alt"><summary>Use a token instead</summary>
{token}</details>"#
    )
}

/// A self-contained page with a strict CSP (only this page's nonce-tagged style and script).
pub fn html(status: StatusCode, title: &str, body: &str, script: Option<&str>) -> Response {
    page(status, title, body, script, false, None)
}

/// A consent page whose forms end in a redirect to the app's registered `redirect`. Browsers
/// check that redirect against `form-action`, so its origin is allowed next to `'self'`.
pub fn consent_html(status: StatusCode, title: &str, body: &str, script: Option<&str>, redirect: &str) -> Response {
    page(status, title, body, script, false, Some(redirect))
}

/// The CSP source for a redirect URI: its origin (`scheme://host[:port]`), or nothing when the
/// URI can't be expressed safely as a source.
fn redirect_source(uri: &str) -> Option<String> {
    let url = reqwest::Url::parse(uri).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        // A native app's own scheme (`vscode:`): CSP names it as a scheme source.
        return redirect_uri_ok(uri).then(|| format!("{}:", url.scheme()));
    }
    let origin = url.origin().ascii_serialization();
    origin.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '/' | '.' | '-' | '[' | ']')).then_some(origin)
}

fn page(status: StatusCode, title: &str, body: &str, script: Option<&str>, wide: bool, redirect: Option<&str>) -> Response {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let script = script.map(|s| format!("<script nonce=\"{nonce}\">{s}</script>")).unwrap_or_default();
    let doc = format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta name="robots" content="noindex">
<title>{t}</title><style nonce="{nonce}">{STYLE}</style></head><body><main{cls}>{body}</main>{script}</body></html>"#,
        t = escape(title),
        cls = if wide { " class=\"wide\"" } else { "" },
    );
    let csp = format!(
        "default-src 'none'; style-src 'nonce-{nonce}'; script-src 'nonce-{nonce}'; connect-src 'self'; img-src https: data:; form-action 'self'{targets}; base-uri 'none'; frame-ancestors 'none'",
        targets = redirect.and_then(redirect_source).map(|o| format!(" {o}")).unwrap_or_default()
    );
    let mut res = (status, doc).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    if let Ok(v) = HeaderValue::from_str(&csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    res
}

fn message_page(status: StatusCode, title: &str, text: &str) -> Response {
    html(status, title, &format!("<h1>{}</h1><p class=\"lede\">{}</p>", escape(title), escape(text)), None)
}

// ---- JSON helpers --------------------------------------------------------------------------

fn reply(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    reply(status, json!({ "error": { "message": message.into() } }))
}

/// A signed-in person with a native token or full-access key.
fn person(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    authenticate(&st.store, headers).filter(Caller::is_full).map(|c| c.user_id).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "sign in with a Tangent token or API key"))
}

fn audit(st: &CompatState, headers: &HeaderMap, actor: &str, action: &str, data: Value) {
    let origin = Origin::from_headers(headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, action, Some(actor), None, data));
}

/// The app if `user` may manage it: its owner, or an admin.
fn managed(st: &CompatState, user: &str, client_id: &str) -> Result<App, Response> {
    let Some(a) = app(&st.store, client_id) else { return Err(error(StatusCode::NOT_FOUND, "no app with that client id")) };
    let admin = st.store.with_conn(|c| is_admin(c, user)).unwrap_or(false);
    if a.owner_id.as_deref() == Some(user) || admin { Ok(a) } else { Err(error(StatusCode::FORBIDDEN, "only the app's owner and workspace admins can manage it")) }
}

fn urls_ok(uris: &[String]) -> bool {
    !uris.is_empty() && uris.iter().all(|u| redirect_uri_ok(u))
}

/// Schemes a redirect URI may never use: they run code or read local files in a browser, or
/// name another network service rather than an app.
const FORBIDDEN_REDIRECT_SCHEMES: &[&str] = &["javascript", "data", "file", "vbscript", "blob", "about", "filesystem", "view-source", "chrome", "ws", "wss", "ftp", "sftp", "mailto", "tel", "sms"];

/// A redirect URI an app may register: an `http(s)` URL, or a native app's own URL scheme
/// (`vscode://ext/callback`, `raycast://oauth?…`, `com.example.app:/cb`), as RFC 8252 allows
/// for desktop and mobile clients. Fragments are never allowed (RFC 6749 §3.1.2).
pub fn redirect_uri_ok(u: &str) -> bool {
    if u.contains('#') || u.chars().any(char::is_whitespace) {
        return false;
    }
    if u.starts_with("https://") || u.starts_with("http://") {
        return reqwest::Url::parse(u).is_ok_and(|url| url.host_str().is_some_and(|h| !h.is_empty()));
    }
    let Some((scheme, rest)) = u.split_once(':') else { return false };
    let scheme_ok = scheme.len() >= 2
        && scheme.starts_with(|c: char| c.is_ascii_lowercase())
        && scheme.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '-' | '.'));
    scheme_ok && !FORBIDDEN_REDIRECT_SCHEMES.contains(&scheme) && rest.len() > 1 && reqwest::Url::parse(u).is_ok()
}

/// Whether a loopback URL (`http://127.0.0.1`, `http://[::1]`, `http://localhost`): native apps
/// listen there on a port they pick at run time.
fn loopback(url: &reqwest::Url) -> bool {
    url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
}

/// Whether `requested` may be used as the redirect of an app that registered `registered`:
/// an exact match, or the same loopback URL on any port (RFC 8252 §7.3), so a desktop client
/// can listen on whatever port is free.
pub fn redirect_matches(registered: &[String], requested: &str) -> bool {
    if registered.iter().any(|u| u == requested) {
        return true;
    }
    let Ok(want) = reqwest::Url::parse(requested) else { return false };
    if !loopback(&want) || want.username() != "" || want.password().is_some() {
        return false;
    }
    registered.iter().filter_map(|u| reqwest::Url::parse(u).ok()).any(|r| {
        loopback(&r) && r.host_str() == want.host_str() && r.path() == want.path() && r.query() == want.query()
    })
}

fn url_ok(u: &str) -> bool {
    u.starts_with("https://") || u.starts_with("http://")
}

// ---- registration --------------------------------------------------------------------------

/// What can be sent to create or change an app (JSON body, a manifest or the new-app form).
#[derive(serde::Deserialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AppInput {
    pub webhook_events: Option<Vec<String>>,
    pub name: Option<String>,
    pub redirect_uris: Option<Vec<String>>,
    pub description: Option<String>,
    pub developer: Option<String>,
    pub developer_url: Option<String>,
    pub icon_url: Option<String>,
    pub webhook_url: Option<String>,
    pub scopes: Option<Vec<String>>,
    pub public: Option<bool>,
    pub client_credentials: Option<bool>,
}

const APP_EVENTS: [&str; 4] = ["AppUserNotification", "PermissionChange", "OAuthAuthorization", "IssueSLA"];

/// Older installs receive the original three streams. An explicit [] opts out of all four.
pub(crate) fn app_events(c: &Connection, client: &str) -> rusqlite::Result<Vec<String>> {
    let raw: Option<String> = c.query_row("SELECT webhook_events FROM oauth_apps WHERE client_id = ?1", [client], |r| r.get(0))?;
    Ok(match raw {
        Some(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        None => APP_EVENTS[..3].iter().map(|s| s.to_string()).collect(),
    })
}

impl AppInput {
    /// Check fields that are present. `creating` needs a name and callback URLs.
    fn check(&self, creating: bool) -> Result<(), String> {
        if let Some(events) = &self.webhook_events {
            for (i, event) in events.iter().enumerate() {
                if !APP_EVENTS.contains(&event.as_str()) || events[..i].contains(event) {
                    return Err(format!("Unknown or repeated webhook event: {event}"));
                }
            }
        }
        if creating && self.name.as_deref().is_none_or(|n| n.trim().is_empty()) {
            return Err("name is required".into());
        }
        if self.name.as_deref().is_some_and(|n| n.trim().is_empty() || n.len() > 100) {
            return Err("name must be 1-100 characters".into());
        }
        match &self.redirect_uris {
            None if creating => return Err("redirectUris must be one or more http(s) URLs or app URL schemes".into()),
            Some(u) if !urls_ok(u) => return Err("redirectUris must be one or more http(s) URLs or app URL schemes".into()),
            _ => {}
        }
        for (field, v) in [("webhookUrl", &self.webhook_url), ("iconUrl", &self.icon_url), ("developerUrl", &self.developer_url)] {
            if let Some(u) = v.as_deref().filter(|u| !u.is_empty())
                && !url_ok(u)
            {
                return Err(format!("{field} must be an http(s) URL"));
            }
        }
        if let Some(s) = &self.scopes {
            super::oauth::parse_scopes(&s.join(" "))?;
        }
        Ok(())
    }
    /// The webhook URL may not point inside the server's network unless the operator allows it
    /// (`outbound::guard_literal`; deliveries check the resolved address again).
    fn check_webhook(&self, store: &Store) -> Result<(), String> {
        match self.webhook_url.as_deref().filter(|u| !u.is_empty()) {
            Some(u) => crate::outbound::guard_literal(store, u).map_err(|e| format!("webhookUrl can't be used: {e}")),
            None => Ok(()),
        }
    }
}

/// Create an app owned by `owner`. Returns its JSON plus the client secret (and webhook signing
/// secret, when it has a webhook URL), each shown once.
pub fn create(store: &Store, owner: &str, input: &AppInput) -> Result<Value, String> {
    input.check(true)?;
    input.check_webhook(store)?;
    let admin = store.with_conn(|c| is_admin(c, owner)).map_err(|e| e.to_string())?;
    if input.client_credentials == Some(true) && !admin {
        return Err("only workspace admins can enable the client credentials grant".into());
    }
    let client_id = uuid::Uuid::new_v4().simple().to_string();
    let secret = random("tangent_secret_");
    let webhook_secret = input.webhook_url.as_deref().filter(|u| !u.is_empty()).map(|_| random("tangent_whsec_"));
    let scopes = input.scopes.as_ref().map(|s| super::oauth::parse_scopes(&s.join(" ")).unwrap_or_default().join(" ")).unwrap_or_else(|| "read".into());
    let ts = crate::time::format_ts(store.now_ms());
    store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO oauth_apps (client_id, secret_hash, name, redirect_uris, owner_id, created_at, updated_at, description, developer, developer_url, icon_url, webhook_url, webhook_secret, scopes, public, client_credentials, webhook_events) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                params![
                    client_id,
                    hash_token(&secret),
                    input.name.as_deref().unwrap_or_default().trim(),
                    serde_json::to_string(input.redirect_uris.as_deref().unwrap_or_default()).unwrap_or_default(),
                    owner,
                    ts,
                    input.description,
                    input.developer,
                    input.developer_url,
                    input.icon_url,
                    input.webhook_url,
                    webhook_secret,
                    scopes,
                    input.public.unwrap_or(false),
                    input.client_credentials.unwrap_or(false),
                    input.webhook_events.as_ref().map(|v| json!(v).to_string()),
                ],
            )
        })
        .map_err(|e| e.to_string())?;
    let a = app(store, &client_id).ok_or("the app was not saved")?;
    let mut out = app_json(store, &a);
    out["clientSecret"] = json!(secret);
    if let Some(w) = webhook_secret {
        out["webhookSecret"] = json!(w);
    }
    Ok(out)
}

/// `POST /oauth/apps` (and `/api/oauth/apps`): register an app. The body is an `AppInput`, or
/// `{"manifest": {...}}` with the same fields. Any member may register a private app.
pub async fn create_app(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if st.store.with_conn(|c| crate::auth::role_of(c, &user)).ok().flatten().as_deref() == Some("guest") {
        return error(StatusCode::FORBIDDEN, "guests cannot register apps");
    }
    let raw: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let input: AppInput = match serde_json::from_value(raw.get("manifest").cloned().unwrap_or(raw)) {
        Ok(i) => i,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("not a valid app: {e}")),
    };
    match create(&st.store, &user, &input) {
        Ok(out) => {
            audit(&st, &headers, &user, "oauth.app_created", json!({ "client_id": out["clientId"], "name": out["name"] }));
            reply(StatusCode::OK, out)
        }
        Err(e) => error(StatusCode::BAD_REQUEST, e),
    }
}

/// `GET /api/oauth/apps`: apps the caller owns (admins: every app the workspace made). Clients
/// MCP tools registered themselves (`dynamic`) are not listed: a person sees one under
/// Authorized apps once they authorize it.
pub async fn list_apps(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let admin = st.store.with_conn(|c| is_admin(c, &user)).unwrap_or(false);
    let list = if admin { apps_where(&st.store, "WHERE dynamic = 0 AND ?1 = ?1", "") } else { apps_where(&st.store, "WHERE dynamic = 0 AND owner_id = ?1", &user) };
    match list {
        Ok(l) => reply(StatusCode::OK, json!({ "apps": l.iter().map(|a| app_json(&st.store, a)).collect::<Vec<_>>() })),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `GET /api/oauth/apps/{id}`.
pub async fn get_app(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match managed(&st, &user, &id) {
        Ok(a) => reply(StatusCode::OK, app_json(&st.store, &a)),
        Err(r) => r,
    }
}

/// `PATCH /api/oauth/apps/{id}`: change any `AppInput` field (callback URLs included).
pub async fn update_app(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let a = match managed(&st, &user, &id) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input: AppInput = match serde_json::from_slice(&body) {
        Ok(i) => i,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("not a valid change: {e}")),
    };
    if let Err(e) = input.check(false).and_then(|_| input.check_webhook(&st.store)) {
        return error(StatusCode::BAD_REQUEST, e);
    }
    let admin = st.store.with_conn(|c| is_admin(c, &user)).unwrap_or(false);
    if input.client_credentials == Some(true) && !admin {
        return error(StatusCode::FORBIDDEN, "only workspace admins can enable the client credentials grant");
    }
    let ts = crate::time::format_ts(st.store.now_ms());
    let res = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        let set = |col: &str, v: &dyn rusqlite::ToSql| tx.execute(&format!("UPDATE oauth_apps SET {col} = ?1, updated_at = ?2 WHERE client_id = ?3"), params![v, ts, id]);
        if let Some(v) = &input.name {
            set("name", &v.trim())?;
            if let Some(actor) = &a.actor_user_id {
                tx.execute("UPDATE users SET name = ?1 WHERE id = ?2", params![v.trim(), actor])?;
            }
        }
        if let Some(v) = &input.redirect_uris {
            set("redirect_uris", &serde_json::to_string(v).unwrap_or_default())?;
        }
        for (col, v) in [("description", &input.description), ("developer", &input.developer), ("developer_url", &input.developer_url), ("icon_url", &input.icon_url)] {
            if let Some(v) = v {
                set(col, v)?;
            }
        }
        if let Some(v) = &input.webhook_events {
            set("webhook_events", &json!(v).to_string())?;
        }
        if let Some(v) = &input.webhook_url {
            set("webhook_url", v)?;
            tx.execute("UPDATE oauth_apps SET webhook_secret = COALESCE(webhook_secret, ?1) WHERE client_id = ?2", params![random("tangent_whsec_"), id])?;
            if v.is_empty() {
                tx.execute("DELETE FROM webhooks WHERE app_client_id = ?1", [&id])?;
            } else if tx.execute("UPDATE webhooks SET url = ?1, updated_at = ?2 WHERE app_client_id = ?3", params![v, ts, id])? == 0
                && tx.query_row("SELECT EXISTS(SELECT 1 FROM app_installs WHERE client_id = ?1)", [&id], |r| r.get::<_, bool>(0))?
            {
                let updated = tx.query_row(&format!("SELECT {APP_COLUMNS} FROM oauth_apps WHERE client_id = ?1"), [&id], app_row)?;
                app_webhook(&tx, &updated, &ts)?;
            }
        }
        if let Some(v) = &input.scopes {
            set("scopes", &super::oauth::parse_scopes(&v.join(" ")).unwrap_or_default().join(" "))?;
        }
        if let Some(v) = input.public {
            set("public", &v)?;
            if !v {
                tx.execute("UPDATE oauth_apps SET listing = 'none' WHERE client_id = ?1", [&id])?;
            }
        }
        if let Some(v) = input.client_credentials {
            set("client_credentials", &v)?;
        }
        // Never let a publisher replace a reviewed callback, permissions or public identity in place.
        if input.redirect_uris.is_some() || input.scopes.is_some() || input.name.is_some() || input.icon_url.is_some()
            || input.developer.is_some() || input.developer_url.is_some() || input.description.is_some()
        {
            tx.execute("UPDATE oauth_apps SET listing = 'submitted' WHERE client_id = ?1 AND listing = 'listed' AND public = 1", [&id])?;
        }
        tx.commit()
    });
    if let Err(e) = res {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    // A renamed app's actor shows the new name in the apps.
    if input.name.is_some()
        && let Some(actor) = &a.actor_user_id
    {
        let _ = st.store.write_internal("", |tx, ctx| record(tx, ctx, &schema::USERS, actor, None));
    }
    audit(&st, &headers, &user, "oauth.app_updated", json!({ "client_id": id }));
    let a = app(&st.store, &id).unwrap_or(a);
    reply(StatusCode::OK, app_json(&st.store, &a))
}

/// Deactivate the app's actor and drop its install, tokens and webhook, as `actor` (the admin
/// doing it; empty for the server).
pub fn uninstall_app(store: &Store, a: &App, actor: &str) -> anyhow::Result<()> {
    uninstall_conn(store, a, actor)
}

fn uninstall_conn(store: &Store, a: &App, actor: &str) -> anyhow::Result<()> {
    store.write_internal(actor, |tx, ctx| uninstall_tx(tx, ctx, a))
}

/// Uninstall inside a write: an agent's sessions end and its delegations clear, the app hears
/// it was revoked, and its install, webhook, tokens and actor go.
pub(crate) fn uninstall_tx(tx: &rusqlite::Transaction<'_>, ctx: &mut crate::store::Ctx<'_>, a: &App) -> rusqlite::Result<()> {
    crate::agent_apps::before_uninstall(tx, ctx, &a.client_id)?;
    // Tell the app first, while its webhook URL and secret are still known (API-13).
    super::webhook_streams::app_revoked(tx, &a.client_id)?;
    tx.execute("DELETE FROM app_installs WHERE client_id = ?1", [&a.client_id])?;
    crate::agent_apps::sync_user_tx(tx, ctx, &a.client_id)?;
    tx.execute("DELETE FROM webhooks WHERE app_client_id = ?1", [&a.client_id])?;
    if let Some(actor) = &a.actor_user_id {
        tx.execute("DELETE FROM oauth_tokens WHERE user_id = ?1", [actor])?;
        tx.execute("DELETE FROM oauth_codes WHERE user_id = ?1", [actor])?;
        if tx.execute("UPDATE users SET active = 0 WHERE id = ?1 AND active = 1", [actor])? > 0 {
            record(tx, ctx, &schema::USERS, actor, None)?;
        }
        // A client that registered itself may come back with another person. It starts as a new
        // agent then: what the old one worked on was given to it by, and for, somebody else.
        if a.dynamic {
            tx.execute("UPDATE oauth_apps SET actor_user_id = NULL WHERE client_id = ?1", [&a.client_id])?;
        }
    }
    // REST hooks the app or its grants made go with it.
    super::rest_hooks::prune(tx)?;
    Ok(())
}

/// `DELETE /api/oauth/apps/{id}`: delete the app with every grant, token and install.
pub async fn delete_app(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let a = match managed(&st, &user, &id) {
        Ok(a) => a,
        Err(r) => return r,
    };
    if let Err(e) = uninstall_conn(&st.store, &a, &user) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    if let Err(e) = st.store.with_conn(|c| c.execute("DELETE FROM oauth_apps WHERE client_id = ?1", [&id])) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    audit(&st, &headers, &user, "oauth.app_deleted", json!({ "client_id": id, "name": a.name }));
    reply(StatusCode::OK, json!({ "deleted": true }))
}

/// `DELETE /api/oauth/apps/{id}/install` (admins): uninstall the app from the workspace.
pub async fn uninstall(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !st.store.with_conn(|c| is_admin(c, &user)).unwrap_or(false) {
        return error(StatusCode::FORBIDDEN, "only workspace admins can uninstall apps");
    }
    let Some(a) = app(&st.store, &id) else { return error(StatusCode::NOT_FOUND, "no app with that client id") };
    match uninstall_conn(&st.store, &a, &user) {
        Ok(()) => {
            audit(&st, &headers, &user, "oauth.app_uninstalled", json!({ "client_id": id }));
            reply(StatusCode::OK, json!({ "uninstalled": true }))
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /api/oauth/apps/{id}/rotate-secret`: a new client secret. The old one stops working at
/// once; client-credentials tokens are revoked; people's token pairs keep working, but every
/// later refresh with a secret must use the new one.
pub async fn rotate_secret(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = managed(&st, &user, &id) {
        return r;
    }
    let secret = random("tangent_secret_");
    let ts = crate::time::format_ts(st.store.now_ms());
    let res = st.store.with_conn(|c| -> rusqlite::Result<usize> {
        let tx = c.unchecked_transaction()?;
        tx.execute("UPDATE oauth_apps SET secret_hash = ?1, updated_at = ?2 WHERE client_id = ?3", params![hash_token(&secret), ts, id])?;
        let n = tx.execute("DELETE FROM oauth_tokens WHERE client_id = ?1 AND via = 'client_credentials'", [&id])?;
        tx.commit()?;
        Ok(n)
    });
    match res {
        Ok(n) => {
            audit(&st, &headers, &user, "oauth.secret_rotated", json!({ "client_id": id, "client_credentials_tokens_revoked": n }));
            reply(StatusCode::OK, json!({ "clientSecret": secret, "revokedClientCredentialsTokens": n }))
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /api/oauth/apps/{id}/rotate-webhook-secret`: a new signing secret for the app's webhook
/// deliveries. Deliveries from now on are signed with it; the old one no longer verifies.
pub async fn rotate_webhook_secret(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = managed(&st, &user, &id) {
        return r;
    }
    let secret = random("tangent_whsec_");
    let ts = crate::time::format_ts(st.store.now_ms());
    let res = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        tx.execute("UPDATE oauth_apps SET webhook_secret = ?1, updated_at = ?2 WHERE client_id = ?3", params![secret, ts, id])?;
        tx.execute("UPDATE webhooks SET secret = ?1, updated_at = ?2 WHERE app_client_id = ?3", params![secret, ts, id])?;
        tx.commit()
    });
    match res {
        Ok(()) => {
            audit(&st, &headers, &user, "oauth.webhook_secret_rotated", json!({ "client_id": id }));
            reply(StatusCode::OK, json!({ "webhookSecret": secret }))
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

// ---- the new-app form and manifests (API-11) --------------------------------------------------

/// Prefill values from the query string: `name`, `description`, `developer`, `developerUrl`,
/// `iconUrl`, `webhookUrl`, `redirectUris` / `callbackUrls` (comma-separated), `scopes`,
/// `public`, or `manifest` holding the same fields as JSON.
fn prefill(q: &HashMap<String, String>) -> AppInput {
    let mut a: AppInput = q.get("manifest").and_then(|m| serde_json::from_str(m).ok()).unwrap_or_default();
    let get = |k: &str| q.get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let list = |v: String| v.split([',', ' ', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect::<Vec<_>>();
    if let Some(v) = get("name") {
        a.name = Some(v);
    }
    for (k, slot) in [("description", &mut a.description), ("developer", &mut a.developer), ("developerUrl", &mut a.developer_url), ("iconUrl", &mut a.icon_url), ("webhookUrl", &mut a.webhook_url)] {
        if let Some(v) = get(k) {
            *slot = Some(v);
        }
    }
    if let Some(v) = get("redirectUris").or_else(|| get("callbackUrls")) {
        a.redirect_uris = Some(list(v));
    }
    if let Some(v) = get("webhookEvents") {
        a.webhook_events = Some(list(v));
    }
    if let Some(v) = get("scopes") {
        a.scopes = Some(list(v));
    }
    if let Some(v) = get("public") {
        a.public = Some(v == "true" || v == "1");
    }
    a
}

fn new_app_form(a: &AppInput, csrf: &str, error: Option<&str>) -> String {
    let v = |o: &Option<String>| escape(o.as_deref().unwrap_or_default());
    let scopes = a.scopes.clone().unwrap_or_else(|| vec!["read".into()]);
    let boxes: String = ["read", "write", "issues:create", "comments:create", "admin"]
        .iter()
        .map(|s| format!(r#"<label class="check"><input type="checkbox" name="scope" value="{s}"{}> {}</label>"#, if scopes.iter().any(|x| x == s) { " checked" } else { "" }, escape(scope_label(s))))
        .collect();
    let event_boxes: String = APP_EVENTS
        .iter()
        .map(|s| {
            let checked = a.webhook_events.as_ref().map_or(*s != "IssueSLA", |events| events.iter().any(|e| e == s));
            format!(r#"<label class="check"><input type="checkbox" name="event" value="{s}"{}> {s}</label>"#, if checked { " checked" } else { "" })
        })
        .collect();
    let public = a.public.unwrap_or(false);
    format!(
        r#"<h1>New OAuth app</h1><p class="lede">Register an app that people can authorize to use this workspace.</p>{err}
<form method="post" action="/oauth/apps/new"><input type="hidden" name="csrf" value="{csrf}">
<label for="name">Name</label><input id="name" name="name" value="{name}" maxlength="100" required>
<label for="developer">Developer</label><input id="developer" name="developer" value="{developer}">
<label for="developerUrl">Developer URL</label><input id="developerUrl" name="developerUrl" value="{developer_url}">
<label for="description">Description</label><textarea id="description" name="description" rows="2">{description}</textarea>
<label for="redirectUris">Callback URLs, one per line</label><textarea id="redirectUris" name="redirectUris" rows="2" required>{redirects}</textarea>
<label for="iconUrl">Icon URL</label><input id="iconUrl" name="iconUrl" value="{icon}">
<label for="webhookUrl">Webhook URL</label><input id="webhookUrl" name="webhookUrl" value="{webhook}">
<input type="hidden" name="selectEvents" value="true"><fieldset><legend>App webhook events</legend>{event_boxes}</fieldset>
<fieldset><legend>Default permissions</legend>{boxes}</fieldset>
<fieldset><legend>Who can install it</legend>
<label class="check"><input type="radio" name="public" value="false"{private_checked}> Private: only you and workspace admins</label>
<label class="check"><input type="radio" name="public" value="true"{public_checked}> Public: any member, and listable in the app directory</label></fieldset>
<button type="submit">Create app</button></form>"#,
        err = error.map(|e| format!("<p class=\"err\" role=\"alert\">{}</p>", escape(e))).unwrap_or_default(),
        name = v(&a.name),
        developer = v(&a.developer),
        developer_url = v(&a.developer_url),
        description = v(&a.description),
        redirects = escape(&a.redirect_uris.clone().unwrap_or_default().join("\n")),
        icon = v(&a.icon_url),
        webhook = v(&a.webhook_url),
        private_checked = if public { "" } else { " checked" },
        public_checked = if public { " checked" } else { "" },
    )
}

/// `GET /oauth/apps/new?...`: the new-app form, prefilled from the URL or a manifest. Needs the
/// consent pages' browser sign-in; without it, a sign-in form.
pub async fn new_app_page(State(st): State<CompatState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let a = prefill(&q);
    let Some((_, token)) = session(&st.store, &headers) else {
        let body = format!(
            r#"<h1>New OAuth app</h1><p class="lede">Sign in to register an app.</p>{}"#,
            signin(st.config.mail, "", r#"<button type="submit">Sign in</button>"#)
        );
        return html(StatusCode::OK, "New OAuth app", &body, Some(SIGNIN_SCRIPT));
    };
    html(StatusCode::OK, "New OAuth app", &new_app_form(&a, &csrf_for(&token), None), None)
}

/// `POST /oauth/apps/new`: create from the form; shows the client id and secret once.
pub async fn new_app_submit(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(&body).unwrap_or_default();
    let one = |k: &str| pairs.iter().find(|(x, _)| x == k).map(|(_, v)| v.trim().to_string()).filter(|v| !v.is_empty());
    let Some((user, token)) = session(&st.store, &headers) else { return message_page(StatusCode::UNAUTHORIZED, "Sign in first", "Reload the page and sign in to create an app.") };
    if one("csrf").as_deref() != Some(csrf_for(&token).as_str()) {
        return message_page(StatusCode::FORBIDDEN, "Form expired", "Reload the page and try again.");
    }
    let input = AppInput {
        name: one("name"),
        redirect_uris: one("redirectUris").map(|v| v.split(['\n', ',', ' ']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()),
        description: one("description"),
        developer: one("developer"),
        developer_url: one("developerUrl"),
        icon_url: one("iconUrl"),
        webhook_url: one("webhookUrl"),
        webhook_events: one("selectEvents").map(|_| pairs.iter().filter(|(k, _)| k == "event").map(|(_, v)| v.clone()).collect()),
        scopes: Some(pairs.iter().filter(|(k, _)| k == "scope").map(|(_, v)| v.clone()).collect()),
        public: Some(one("public").as_deref() == Some("true")),
        client_credentials: None,
    };
    if st.store.with_conn(|c| crate::auth::role_of(c, &user)).ok().flatten().is_none_or(|r| r == "guest") {
        return message_page(StatusCode::FORBIDDEN, "Not allowed", "Guests cannot register apps.");
    }
    match create(&st.store, &user, &input) {
        Ok(out) => {
            audit(&st, &headers, &user, "oauth.app_created", json!({ "client_id": out["clientId"], "name": out["name"] }));
            let wh = out["webhookSecret"].as_str().map(|w| format!("<div><span>Webhook signing secret</span><code>{}</code></div>", escape(w))).unwrap_or_default();
            let body = format!(
                r#"<h1>{name} is ready</h1><p class="lede">Copy the secret now: it is shown once. Rotate it from the app's settings if it leaks.</p>
<div class="key"><div><span>Client ID</span><code>{id}</code></div><div><span>Client secret</span><code>{secret}</code></div>{wh}</div>"#,
                name = escape(out["name"].as_str().unwrap_or_default()),
                id = escape(out["clientId"].as_str().unwrap_or_default()),
                secret = escape(out["clientSecret"].as_str().unwrap_or_default()),
            );
            html(StatusCode::OK, "App created", &body, None)
        }
        Err(e) => html(StatusCode::BAD_REQUEST, "New OAuth app", &new_app_form(&input, &csrf_for(&token), Some(&e)), None),
    }
}

// ---- people's authorizations (SEC-10) --------------------------------------------------------

/// `GET /api/oauth/authorizations`: the apps the caller granted access to, with their scopes.
pub async fn my_authorizations(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let rows = st.store.with_conn(|c| -> rusqlite::Result<Vec<Value>> {
        c.prepare(
            "SELECT g.client_id, a.name, a.developer, a.icon_url, g.scopes, g.created_at, g.updated_at, \
             (SELECT t.team_ids FROM oauth_tokens t WHERE t.user_id = g.user_id AND t.client_id = g.client_id AND t.kind = 'access' ORDER BY t.created_at DESC LIMIT 1), a.dynamic, a.redirect_uris \
             FROM oauth_grants g JOIN oauth_apps a ON a.client_id = g.client_id WHERE g.user_id = ?1 ORDER BY g.created_at",
        )?
        .query_map([&user], |r| {
            Ok(json!({
                "clientId": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "developer": r.get::<_, Option<String>>(2)?,
                "iconUrl": r.get::<_, Option<String>>(3)?, "scopes": r.get::<_, String>(4)?.split_whitespace().collect::<Vec<_>>(),
                "authorizedAt": r.get::<_, String>(5)?, "updatedAt": r.get::<_, String>(6)?,
                // A connection limited to some teams at consent (MCP team scoping, `mcp_auth.rs`).
                "teamIds": r.get::<_, Option<String>>(7)?.and_then(|t| serde_json::from_str::<Value>(&t).ok()),
                // Registered by an MCP client itself (`mcp_auth.rs`).
                "dynamic": r.get::<_, bool>(8)?,
                // Where its sign-in returns to, so the directory can tell which listing it is
                // when several products share a name (`integrations::clients_problem`).
                "redirectUris": serde_json::from_str::<Value>(&r.get::<_, String>(9)?).unwrap_or_else(|_| json!([])),
            }))
        })?
        .collect()
    });
    match rows {
        Ok(r) => reply(StatusCode::OK, json!({ "authorizations": r })),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `DELETE /api/oauth/authorizations/{clientId}`: revoke the app's access: the grant, every
/// token and pending code it holds for the caller.
pub async fn revoke_authorization(State(st): State<CompatState>, headers: HeaderMap, Path(client_id): Path<String>) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let res = st.store.with_conn(|c| -> rusqlite::Result<usize> {
        let tx = c.unchecked_transaction()?;
        let n = tx.execute("DELETE FROM oauth_grants WHERE user_id = ?1 AND client_id = ?2", params![user, client_id])?;
        tx.execute("DELETE FROM oauth_tokens WHERE user_id = ?1 AND client_id = ?2", params![user, client_id])?;
        tx.execute("DELETE FROM oauth_codes WHERE user_id = ?1 AND client_id = ?2", params![user, client_id])?;
        super::rest_hooks::prune(&tx)?;
        if n > 0 {
            super::webhook_streams::authorization_revoked(&tx, &client_id, &user)?;
        }
        tx.commit()?;
        Ok(n)
    });
    match res {
        Ok(0) => error(StatusCode::NOT_FOUND, "you have not authorized that app"),
        Ok(_) => {
            audit(&st, &headers, &user, "oauth.authorization_revoked", json!({ "client_id": client_id }));
            reply(StatusCode::OK, json!({ "revoked": true }))
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

// ---- install approvals (SEC-17) ----------------------------------------------------------------

/// Inbox notifications that are not about an issue (`kind`, `data`), to each user in `to`.
fn notify(store: &Store, actor: &str, to: &[String], kind: &str, data: &Value) -> anyhow::Result<()> {
    store.write_internal(actor, |tx, ctx| {
        for user in to {
            if user == actor {
                continue;
            }
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO notifications (id, user_id, actor_id, kind, issue_id, comment_id, data, created_at) VALUES (?1, ?2, ?3, ?4, NULL, NULL, ?5, ?6)",
                params![id, user, actor, kind, data.to_string(), ctx.ts],
            )?;
            record(tx, ctx, &schema::NOTIFICATIONS, &id, None)?;
        }
        Ok(())
    })
}

/// File a request and notify the workspace's owners, who decide it. Returns the request, or why not.
fn file_request(store: &Store, user: &str, a: &App, reason: &str, scopes: &[String]) -> Result<Value, (StatusCode, String)> {
    let reason = reason.trim();
    if reason.is_empty() || reason.len() > 500 {
        return Err((StatusCode::BAD_REQUEST, "give a reason of 1-500 characters".into()));
    }
    match may_authorize(store, a, user, "user") {
        Err(Denial::NeedsApproval { pending: false }) => {}
        Err(Denial::NeedsApproval { pending: true }) => return Err((StatusCode::CONFLICT, "you already asked; a workspace owner will decide".into())),
        Err(Denial::Forbidden(m)) => return Err((StatusCode::FORBIDDEN, m)),
        Ok(()) => return Err((StatusCode::CONFLICT, "you can authorize this app already; no approval needed".into())),
    }
    let id = uuid::Uuid::new_v4().to_string();
    let ts = crate::time::format_ts(store.now_ms());
    let owners: Vec<String> = store
        .with_conn(|c| -> rusqlite::Result<Vec<String>> {
            c.execute(
                "INSERT INTO app_requests (id, client_id, requester_id, reason, scopes, status, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6)",
                params![id, a.client_id, user, reason, scopes.join(" "), ts],
            )?;
            c.prepare("SELECT id FROM users WHERE role = 'owner' AND active = 1 AND kind = 'person' ORDER BY created_at")?.query_map([], |r| r.get(0))?.collect()
        })
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let data = json!({ "request_id": id, "client_id": a.client_id, "app_name": a.name, "reason": reason });
    notify(store, user, &owners, "app_request", &data).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(request_json(store, &id).unwrap_or(Value::Null))
}

fn request_json(store: &Store, id: &str) -> Option<Value> {
    store.with_conn(|c| c.query_row(&format!("{REQUEST_SELECT} WHERE r.id = ?1"), [id], request_row).optional()).ok().flatten()
}

const REQUEST_SELECT: &str = "SELECT r.id, r.client_id, a.name, r.requester_id, u.name, r.reason, r.scopes, r.status, r.decided_by, r.decided_at, r.created_at \
     FROM app_requests r JOIN oauth_apps a ON a.client_id = r.client_id JOIN users u ON u.id = r.requester_id";

fn request_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>(0)?, "clientId": r.get::<_, String>(1)?, "appName": r.get::<_, String>(2)?,
        "requesterId": r.get::<_, String>(3)?, "requesterName": r.get::<_, String>(4)?, "reason": r.get::<_, String>(5)?,
        "scopes": r.get::<_, String>(6)?.split_whitespace().collect::<Vec<_>>(), "status": r.get::<_, String>(7)?,
        "decidedBy": r.get::<_, Option<String>>(8)?, "decidedAt": r.get::<_, Option<String>>(9)?, "createdAt": r.get::<_, String>(10)?,
    }))
}

/// `POST /oauth/request` (the consent page's form): ask a workspace owner to approve an app.
pub async fn request_form(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let q: HashMap<String, String> = serde_urlencoded::from_bytes(&body).unwrap_or_default();
    let Some((user, token)) = session(&st.store, &headers) else { return message_page(StatusCode::UNAUTHORIZED, "Sign in first", "Go back, reload the page and sign in.") };
    if q.get("csrf").map(String::as_str) != Some(csrf_for(&token).as_str()) {
        return message_page(StatusCode::FORBIDDEN, "Form expired", "Go back, reload the page and try again.");
    }
    let Some(a) = app(&st.store, q.get("client_id").map(String::as_str).unwrap_or_default()) else { return message_page(StatusCode::NOT_FOUND, "Unknown app", "That app does not exist.") };
    let scopes = super::oauth::parse_scopes(q.get("scope").map(String::as_str).unwrap_or_default()).unwrap_or_default();
    match file_request(&st.store, &user, &a, q.get("reason").map(String::as_str).unwrap_or_default(), &scopes) {
        Ok(_) => message_page(StatusCode::OK, "Request sent", &format!("Workspace owners were notified. You'll get a notification when they approve or decline {}.", a.name)),
        Err((s, m)) => message_page(s, "Could not send the request", &m),
    }
}

/// `POST /api/oauth/requests` `{clientId, reason, scopes?}`: the same from the apps.
pub async fn create_request(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let Some(a) = app(&st.store, v["clientId"].as_str().unwrap_or_default()) else { return error(StatusCode::NOT_FOUND, "no app with that client id") };
    let scopes: Vec<String> = v["scopes"].as_array().map(|s| s.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_else(|| vec!["read".into()]);
    match file_request(&st.store, &user, &a, v["reason"].as_str().unwrap_or_default(), &scopes) {
        Ok(r) => reply(StatusCode::CREATED, r),
        Err((s, m)) => error(s, m),
    }
}

/// `GET /api/oauth/requests`: admins and owners see every request; members their own. Only owners
/// decide them (`canDecide`).
pub async fn list_requests(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let admin = st.store.with_conn(|c| is_admin(c, &user)).unwrap_or(false);
    let rows = st.store.with_conn(|c| -> rusqlite::Result<Vec<Value>> {
        let sql = format!("{REQUEST_SELECT} WHERE (?1 = 1 OR r.requester_id = ?2) ORDER BY r.status = 'pending' DESC, r.created_at DESC");
        c.prepare(&sql)?.query_map(params![admin, user], request_row)?.collect()
    });
    let owner = st.store.with_conn(|c| is_owner(c, &user)).unwrap_or(false);
    match rows {
        Ok(r) => reply(StatusCode::OK, json!({ "requests": r, "canDecide": owner })),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /api/oauth/requests/{id}/approve` and `/decline` (owners only): decide and notify the requester.
pub async fn decide_request(State(st): State<CompatState>, headers: HeaderMap, Path((id, decision)): Path<(String, String)>) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !st.store.with_conn(|c| is_owner(c, &user)).unwrap_or(false) {
        return error(StatusCode::FORBIDDEN, "only the workspace owner can approve or decline app requests; admins can see them but not decide");
    }
    let status = match decision.as_str() {
        "approve" => "approved",
        "decline" => "declined",
        _ => return error(StatusCode::NOT_FOUND, "use approve or decline"),
    };
    let ts = crate::time::format_ts(st.store.now_ms());
    let row: Option<(String, String)> = match st.store.with_conn(|c| -> rusqlite::Result<Option<(String, String)>> {
        let found = c.query_row("SELECT requester_id, client_id FROM app_requests WHERE id = ?1 AND status = 'pending'", [&id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        if found.is_some() {
            c.execute("UPDATE app_requests SET status = ?1, decided_by = ?2, decided_at = ?3 WHERE id = ?4", params![status, user, ts, id])?;
        }
        Ok(found)
    }) {
        Ok(r) => r,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let Some((requester, client_id)) = row else { return error(StatusCode::NOT_FOUND, "no pending request with that id") };
    let name = app(&st.store, &client_id).map(|a| a.name).unwrap_or_default();
    let data = json!({ "request_id": id, "client_id": client_id, "app_name": name });
    if let Err(e) = notify(&st.store, &user, &[requester], &format!("app_request_{status}"), &data) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    audit(&st, &headers, &user, &format!("oauth.request_{status}"), json!({ "request_id": id, "client_id": client_id }));
    reply(StatusCode::OK, request_json(&st.store, &id).unwrap_or(Value::Null))
}

// ---- the app directory (API-35) -----------------------------------------------------------------

/// `POST /api/oauth/apps/{id}/listing` `{showcase?: [url..]}`: the owner submits a public app for
/// the directory, with showcase images, optional catalogId and optional marketplaceInstallUrl. `{withdraw: true}` takes it out.
pub async fn submit_listing(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let a = match managed(&st, &user, &id) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let v: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
    if v["withdraw"] == json!(true) {
        let _ = st.store.with_conn(|c| c.execute("UPDATE oauth_apps SET listing = 'none' WHERE client_id = ?1", [&id]));
        return reply(StatusCode::OK, app_json(&st.store, &app(&st.store, &id).unwrap_or(a)));
    }
    if !a.public {
        return error(StatusCode::BAD_REQUEST, "make the app public before listing it");
    }
    if a.icon_url.as_deref().is_none_or(str::is_empty) || a.description.as_deref().is_none_or(str::is_empty) {
        return error(StatusCode::BAD_REQUEST, "a listing needs an icon URL and a description");
    }
    let shots: Vec<String> = v["showcase"].as_array().map(|s| s.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_else(|| a.showcase.clone());
    if shots.len() > 6 || shots.iter().any(|u| !url_ok(u)) {
        return error(StatusCode::BAD_REQUEST, "showcase takes up to 6 http(s) image URLs");
    }
    // A name match alone is never a reason to send a member to an OAuth consent screen.
    // A catalog association is part of the submission the workspace admin reviews.
    let marketplace = match &v["marketplaceInstallUrl"] {
        Value::Null => None,
        Value::String(url) if publisher_origin(&a, url).is_some() => Some(url.as_str()),
        _ => return error(StatusCode::BAD_REQUEST, "use a public HTTPS install page on the same origin as a registered callback, without credentials, query or fragment"),
    };
    let catalog_id = v.get("catalogId").and_then(Value::as_str);
    if let Some(key) = catalog_id {
        let catalog = crate::integrations::catalog();
        if !catalog["entries"].as_array().into_iter().flatten().any(|e| {
            e["id"] == key && e["party"] == "third" && e["via"].as_array().into_iter().flatten().any(|v| v == "oauth")
        }) {
            return error(StatusCode::BAD_REQUEST, "choose a third-party catalog entry with OAuth support");
        }
    }
    if a.scopes.split_whitespace().any(|s| s == "admin") && workspace_install(&a) {
        return error(StatusCode::BAD_REQUEST, "workspace apps cannot request the personal admin scope");
    }
    let res = st.store.with_conn(|c| c.execute("UPDATE oauth_apps SET listing = 'submitted', showcase = ?1, catalog_id = ?2, marketplace_install_url = ?3 WHERE client_id = ?4", params![json!(shots).to_string(), catalog_id, marketplace, id]));
    if let Err(e) = res {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    audit(&st, &headers, &user, "oauth.listing_submitted", json!({ "client_id": id }));
    reply(StatusCode::OK, app_json(&st.store, &app(&st.store, &id).unwrap_or(a)))
}

/// `POST /api/oauth/apps/{id}/listing/review` `{approve: bool}` (admins): list or reject.
pub async fn review_listing(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>, body: axum::body::Bytes) -> Response {
    let user = match person(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !st.store.with_conn(|c| is_admin(c, &user)).unwrap_or(false) {
        return error(StatusCode::FORBIDDEN, "only workspace admins review listings");
    }
    let v: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
    let to = if v["approve"] == json!(true) { "listed" } else { "rejected" };
    let n = st.store.with_conn(|c| {
        let Some(current) = app_in(c, &id)? else { return Ok(Some(0)) };
        if v.get("ifRevision").is_some_and(|expected| expected.as_str() != Some(listing_revision(&current).as_str())) {
            return Ok(Some(0));
        }
        if to == "listed" && (current.description.as_deref().is_none_or(str::is_empty) || current.icon_url.as_deref().is_none_or(str::is_empty)
            || current.marketplace_install_url.as_deref().is_some_and(|url| publisher_origin(&current, url).is_none())
            || (workspace_install(&current) && current.scopes.split_whitespace().any(|s| s == "admin"))) {
            return Ok(None);
        }
        c.execute("UPDATE oauth_apps SET listing = ?1 WHERE client_id = ?2 AND listing IN ('submitted', 'listed') AND public = 1", params![to, id]).map(Some)
    });
    let n = match n {
        Ok(Some(n)) => n,
        Ok(None) => return error(StatusCode::BAD_REQUEST, "check the app description, icon, permissions and marketplace URL before approval"),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if n == 0 {
        if v.get("ifRevision").is_some() {
            return error(StatusCode::CONFLICT, "listing changed, reload it before reviewing");
        }
        return error(StatusCode::NOT_FOUND, "no submitted listing for that app");
    }
    audit(&st, &headers, &user, &format!("oauth.listing_{to}"), json!({ "client_id": id }));
    match app(&st.store, &id) {
        Some(a) => reply(StatusCode::OK, app_json(&st.store, &a)),
        None => error(StatusCode::NOT_FOUND, "no app with that client id"),
    }
}

/// Operators can point several independent installations at one public directory. No
/// server-to-server requests, session tokens or workspace identifiers cross this boundary.
pub(super) fn marketplace_url(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw).ok()?;
    if (url.scheme() != "https" && !loopback(&url)) || url.host_str().is_none()
        || !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    Some(url.to_string())
}

/// A publisher handles workspace selection and starts OAuth with the selected workspace's
/// client ID. Never substitute a client ID or a grant from the directory host.
fn publisher_origin(app: &App, raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some()
        || url.query().is_some() || url.fragment().is_some() || url.as_str() != raw {
        return None;
    }
    app.redirect_uris.iter().any(|uri| reqwest::Url::parse(uri).is_ok_and(|cb| cb.origin() == url.origin()))
        .then(|| url.origin().ascii_serialization())
}

fn listed(store: &Store) -> Vec<App> {
    apps_where(store, "WHERE listing = 'listed' AND public = 1 AND ?1 = ?1", "").unwrap_or_default()
}

fn workspace_install(a: &App) -> bool {
    a.scopes.split_whitespace().any(|s| super::oauth::APP_ONLY_SCOPES.contains(&s))
}

/// The authorize link a directory entry installs through.
fn install_link(a: &App) -> String {
    let redirect = a.redirect_uris.first().cloned().unwrap_or_default();
    let actor = if workspace_install(a) { "&actor=app" } else { "" };
    format!("/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&scope={}{actor}", super::oauth::encode(&a.client_id), super::oauth::encode(&redirect), super::oauth::encode(&a.scopes.replace(' ', ",")))
}

/// One reviewed list serves the public directory and native settings.
pub(crate) fn published(store: &Store) -> Vec<Value> {
    listed(store).iter().map(|a| {
        json!({
            "clientId": a.client_id, "catalogId": a.catalog_id, "name": a.name, "description": a.description,
            "developer": a.developer, "developerUrl": a.developer_url, "iconUrl": a.icon_url, "showcase": a.showcase,
            "scopes": a.scopes.split_whitespace().collect::<Vec<_>>(), "installUrl": install_link(a),
            "workspace": workspace_install(a), "detailsUrl": format!("/apps/{}", a.client_id),
        })
    }).collect()
}

pub async fn directory_json(State(st): State<CompatState>) -> Response {
    reply(StatusCode::OK, json!({ "apps": published(&st.store) }))
}

/// Resolve again at click time so a stale native search result cannot install a withdrawn entry.
pub async fn directory_install(State(st): State<CompatState>, Path(id): Path<String>) -> Response {
    match app(&st.store, &id).filter(|a| a.public && a.listing == "listed") {
        Some(a) => axum::response::Redirect::to(&install_link(&a)).into_response(),
        None => message_page(StatusCode::NOT_FOUND, "App unavailable", "This app is no longer listed on this server."),
    }
}

pub async fn directory_detail(State(st): State<CompatState>, Path(id): Path<String>) -> Response {
    match app(&st.store, &id).filter(|a| a.public && a.listing == "listed") {
        Some(a) => directory_cards(&[a], false),
        None => message_page(StatusCode::NOT_FOUND, "App unavailable", "This app is no longer listed on this server."),
    }
}

/// `GET /apps`: the self-hosted app directory page. Each listed app shows its icon, description
/// and showcase images, with an Install link into the consent flow.
pub async fn directory_page(State(st): State<CompatState>) -> Response {
    directory_cards(&listed(&st.store), false)
}

/// Only explicitly opted-in, reviewed apps appear outside the host workspace.
pub async fn marketplace_page(State(st): State<CompatState>) -> Response {
    directory_cards(&listed(&st.store), true)
}

pub async fn marketplace_detail(State(st): State<CompatState>, Path(id): Path<String>) -> Response {
    match app(&st.store, &id).filter(|a| a.public && a.listing == "listed" && a.marketplace_install_url.as_deref().and_then(|url| publisher_origin(a, url)).is_some()) {
        Some(a) => directory_cards(&[a], true),
        None => message_page(StatusCode::NOT_FOUND, "App unavailable", "This app is no longer listed on the marketplace."),
    }
}

fn directory_cards(apps: &[App], shared: bool) -> Response {
    let cards: String = apps
        .iter()
        .filter_map(|a| {
            let (link, destination) = if shared {
                let url = a.marketplace_install_url.as_deref()?;
                let origin = publisher_origin(a, url)?;
                (url.to_owned(), format!(" · Opens {}", escape(&origin)))
            } else {
                (install_link(a), String::new())
            };
            let icon = match a.icon_url.as_deref().filter(|u| url_ok(u)) {
                Some(u) => format!("<img class=\"icon\" src=\"{}\" alt=\"\">", escape(u)),
                None => format!("<div class=\"icon\">{}</div>", escape(&a.name.chars().next().unwrap_or('?').to_string())),
            };
            let shots: String = a.showcase.iter().filter(|u| url_ok(u)).map(|u| format!("<img src=\"{}\" alt=\"Screenshot of {}\">", escape(u), escape(&a.name))).collect();
            Some(format!(
                r#"<article class="card">{icon}<div><h2>{name}</h2><p class="note">{dev}</p><p>{desc}</p><p class="note">{access}{destination}</p>{shots}</div><a class="install" rel="noreferrer" href="{link}">Install</a></article>"#,
                name = escape(&a.name),
                dev = escape(a.developer.as_deref().unwrap_or("Independent developer")),
                desc = escape(a.description.as_deref().unwrap_or_default()),
                access = format!("{} · {}", if workspace_install(a) { "Workspace" } else { "Personal" }, escape(&a.scopes.split_whitespace().collect::<Vec<_>>().join(", "))),
                shots = if shots.is_empty() { String::new() } else { format!("<div class=\"shots\">{shots}</div>") },
                link = escape(&link),
            ))
        })
        .collect();
    let body = if shared {
        let intro = if cards.is_empty() {
            "No apps have been published here yet. Publishers can submit an install page for review."
        } else {
            "Install opens the publisher’s website. Choose your workspace there, then review permissions on your own Tangent server."
        };
        format!(r#"<h1>App marketplace</h1><p class="lede">{intro}</p><div class="apps">{cards}</div>"#)
    } else if cards.is_empty() {
        "<h1>Apps</h1><p class=\"lede\">No apps are listed yet. Developers submit public apps from their app's settings; an admin approves each listing.</p>".to_string()
    } else {
        format!("<h1>Apps</h1><p class=\"lede\">Apps reviewed by this workspace's admins. Installing one opens its consent screen.</p><div class=\"apps\">{cards}</div>")
    };
    page(StatusCode::OK, if shared { "App marketplace" } else { "Apps" }, &body, None, true, None)
}

// ---- writing as an outside person (createAsUser) ----------------------------------------------

/// The installed app behind this request, when it acts as its own actor.
pub fn acting_app(env: &super::Env) -> Option<App> {
    let super::Credential::OAuth(cid) = &env.caller.credential else { return None };
    app(&env.store, cid).filter(|a| a.actor_user_id.as_deref() == Some(env.caller.user_id.as_str()))
}

/// `createAsUser` / `displayIconUrl` from a create input, checked: only an app installed with
/// `actor=app` may send them, and the icon needs a name. Returns `{name, icon_url}`.
pub fn created_as(env: &super::Env, input: &serde_json::Map<String, Value>) -> async_graphql::Result<Option<Value>> {
    let name = input.get("createAsUser").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let icon = input.get("displayIconUrl").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    if name.is_none() && icon.is_none() {
        return Ok(None);
    }
    if acting_app(env).is_none() {
        return Err(super::forbidden("`createAsUser` and `displayIconUrl` are only for OAuth apps installed with actor=app"));
    }
    let Some(name) = name else { return Err(super::invalid("`displayIconUrl` needs `createAsUser`")) };
    if name.len() > 100 {
        return Err(super::invalid("`createAsUser` must be at most 100 characters"));
    }
    if let Some(i) = icon
        && !url_ok(i)
    {
        return Err(super::invalid("`displayIconUrl` must be an http(s) URL"));
    }
    Ok(Some(json!({ "name": name, "icon_url": icon })))
}

/// Set a new row's `created_as` (a server-owned column) and record it like any write.
pub fn label_created_as(env: &super::Env, entity: &'static crate::schema::Entity, id: &str, value: Value) -> async_graphql::Result<i64> {
    let ops = env
        .store
        .write_internal(&env.caller.user_id, |tx, ctx| {
            tx.execute(&format!("UPDATE {} SET created_as = ?1 WHERE id = ?2", entity.name), params![value.to_string(), id])?;
            record(tx, ctx, entity, id, None)?;
            Ok(ctx.ops.last().map(|o| o.seq).unwrap_or(0))
        })
        .map_err(super::internal)?;
    Ok(ops)
}

/// The app a person's OAuth grant acts for, when the request comes through one: the
/// `created_via` value for the issues it creates (`store::Ctx::via`) (`{client_id, name, icon_url}`). `None` for other
/// credentials, and for an app installed as its own actor (its actor's name already says it).
pub fn grant_app(store: &Store, caller: &super::Caller) -> Option<Value> {
    let super::Credential::OAuth(cid) = &caller.credential else { return None };
    let a = app(store, cid)?;
    if a.actor_user_id.as_deref() == Some(caller.user_id.as_str()) {
        return None;
    }
    Some(json!({ "client_id": a.client_id, "name": a.name, "icon_url": a.icon_url }))
}

/// `botActor` of an issue or comment: set when an installed app made it (`author` column names
/// the app's actor), naming the outside person when it used `createAsUser`; or when a person
/// filed it through an app's grant (`created_via`), as Linear names the integration.
pub fn bot_actor(env: &super::Env, row: &Value, author: &str) -> async_graphql::Result<super::model::Out> {
    let Some(user) = row[author].as_str() else { return Ok(super::model::Out::Null) };
    // One of the author's own agents wrote it (agent_identity.rs).
    if let Some(agent) = row["agent_id"].as_str() {
        let (name, owner) = env.db(|c| {
            let seen = !env.access.guest;
            let name: Option<String> = c.query_row("SELECT name FROM agent_identities WHERE id = ?1", [agent], |r| r.get(0)).optional()?.filter(|_| seen);
            Ok((name, c.query_row("SELECT name FROM users WHERE id = ?1", [user], |r| r.get::<_, String>(0)).optional()?))
        })?;
        return Ok(super::model::Out::One(super::model::Obj::Plain(json!({
            "id": agent, "type": "agent", "subType": Value::Null, "name": name.unwrap_or_else(|| "An agent".into()), "userDisplayName": owner, "avatarUrl": Value::Null,
        }))));
    }
    let a: Option<App> = env.db(|c| c.query_row(&format!("SELECT {APP_COLUMNS} FROM oauth_apps WHERE actor_user_id = ?1"), [user], app_row).optional())?;
    let Some(a) = a else {
        return Ok(match row.get("created_via").filter(|v| v.is_object()) {
            Some(v) => super::model::Out::One(super::model::Obj::Plain(json!({
                "id": v["client_id"], "type": "oauthClient", "subType": Value::Null, "name": v["name"], "avatarUrl": v["icon_url"],
            }))),
            None => super::model::Out::Null,
        });
    };
    let created = row.get("created_as").filter(|v| v.is_object());
    let name = created.and_then(|c| c["name"].as_str()).unwrap_or(&a.name);
    let icon = created.and_then(|c| c["icon_url"].as_str()).or(a.icon_url.as_deref());
    Ok(super::model::Out::One(super::model::Obj::Plain(json!({
        "id": a.client_id, "type": "oauthClient", "subType": Value::Null, "name": name, "avatarUrl": icon,
    }))))
}

#[cfg(test)]
mod redirect_tests {
    use super::*;

    #[test]
    fn native_app_redirects() {
        for ok in ["https://vendor.example/cb", "http://127.0.0.1/cb", "vscode://pub.ext/callback", "vscode-insiders://pub.ext/callback", "raycast://oauth?package_name=Extension", "com.example.app:/oauth"] {
            assert!(redirect_uri_ok(ok), "{ok}");
        }
        for bad in ["javascript:alert(1)", "data:text/html,x", "file:///etc/passwd", "ftp://x", "vscode://pub.ext/cb#x", "https://", "x:", "Raycast://oauth", "no-scheme", "http://exa mple.com"] {
            assert!(!redirect_uri_ok(bad), "{bad}");
        }
        let reg = vec!["http://127.0.0.1/callback".to_string(), "vscode://pub.ext/callback".to_string()];
        assert!(redirect_matches(&reg, "http://127.0.0.1:53117/callback"), "any port on loopback");
        assert!(redirect_matches(&reg, "vscode://pub.ext/callback"));
        assert!(!redirect_matches(&reg, "http://127.0.0.1:53117/other"), "the path must match");
        assert!(!redirect_matches(&reg, "http://localhost:53117/callback"), "the host must match");
        assert!(!redirect_matches(&reg, "http://127.0.0.1.evil.test/callback"));
        assert!(!redirect_matches(&reg, "https://127.0.0.1:443/callback"), "loopback is http only");
        assert!(!redirect_matches(&reg, "vscode://other.ext/callback"));
        assert!(!redirect_matches(&["https://vendor.example/cb".to_string()], "https://vendor.example:8443/cb"), "only loopback ports float");
    }
}
