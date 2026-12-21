//! The workspace itself: its settings, announcements, ways to join without an invite, and its
//! deletion (TEAM-02 to TEAM-06, MEM-19, MEM-20, PREF-19).
//!
//! - **Settings** live in one synced row, `workspace/workspace`: name, logo (an uploaded file,
//!   `/api/files/<id>`), URL key and the month the fiscal year starts. Every member reads it
//!   from sync; only admins change it, through `PATCH /api/workspace` (never through sync).
//!   Onboarding (the default home and the welcome message) is `home.rs`.
//! - **Announcements** (`POST /api/workspace/announcements`, admins) reach everyone or the
//!   members of chosen teams as an inbox item, an email and, when an admin set a chat webhook
//!   (a Slack-style incoming webhook: Slack, Mattermost, Rocket.Chat, Discord's `/slack`), a
//!   chat message.
//! - **Joining without an invite**: people whose address is on an approved domain, or who
//!   hold the workspace's invite link, sign in by email as usual. When no account has that
//!   address, the emailed code creates one (role member). An address that already belongs to
//!   someone, active or not, never makes a second account: people who left or were suspended
//!   come back only when an admin reactivates them (PREF-18). Regenerating the invite link
//!   makes the old one stop working at once.
//! - **Deletion**: an owner asks (`POST /api/workspace/deletion`) and gets a 6-digit code by
//!   email; confirming it schedules the deletion 48 hours later and emails every admin. Any
//!   admin can abort until then. When the time comes, the tick wipes every table: issues,
//!   people and their accounts, tokens, settings, and uploaded files. The next start of the
//!   server begins again like a new install.

use crate::audit::{self, Origin};
use crate::auth::{AuthState, Email, error, internal, json_body, normalize_email, reply, role_of, secret};
use crate::schema::{Entity, Kind, ro};
use crate::store::{Ctx, hash_token, read_row, record};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

/// The id of the one workspace row.
pub const ID: &str = "workspace";
pub const DELETION_DELAY_MS: i64 = 48 * 60 * 60 * 1000;
pub const CODE_TTL_MS: i64 = 15 * 60 * 1000;
pub const JOIN_TTL_MS: i64 = 10 * 60 * 1000;
pub const MAX_ATTEMPTS: i64 = 5;
pub const NAME_MAX: usize = 80;
pub const TITLE_MAX: usize = 200;
pub const BODY_MAX: usize = 10_000;
pub const MAX_DOMAINS: usize = 50;

/// The synced workspace row. Every field is the server's: admins change them over HTTP.
pub static WORKSPACE: Entity = Entity {
    name: "workspace",
    fields: &[
        ro("name", Kind::Text),
        ro("logo_url", Kind::Text),
        ro("url_key", Kind::Text),
        ro("fiscal_year_start_month", Kind::Int),
        // The branch format (GIT-08, `git_branch.rs`); null uses the default.
        ro("git_branch_format", Kind::Text),
        // Set while a deletion is scheduled (`deletion_due_at`) and who confirmed it.
        ro("deletion_due_at", Kind::Text),
        ro("deletion_requested_by", Kind::Text),
        ro("updated_at", Kind::Text),
    ],
};

const TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS workspace (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  logo_url TEXT,
  url_key TEXT NOT NULL,
  fiscal_year_start_month INTEGER NOT NULL DEFAULT 1,
  deletion_due_at TEXT,
  deletion_requested_by TEXT,
  updated_at TEXT
);
-- Server-only: someone joining by approved domain or invite link, waiting for their code.
CREATE TABLE IF NOT EXISTS workspace_joins (
  id TEXT PRIMARY KEY,
  email TEXT NOT NULL,
  via TEXT NOT NULL,
  code_hash TEXT NOT NULL,
  created_ms INTEGER NOT NULL,
  expires_ms INTEGER NOT NULL,
  attempts INTEGER NOT NULL DEFAULT 0,
  used_at TEXT
);
CREATE INDEX IF NOT EXISTS workspace_joins_email ON workspace_joins(email);
-- Server-only: what was announced, to whom.
CREATE TABLE IF NOT EXISTS announcements (
  id TEXT PRIMARY KEY,
  author_id TEXT,
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  team_ids TEXT NOT NULL DEFAULT '[]',
  recipients INTEGER NOT NULL DEFAULT 0,
  emailed INTEGER NOT NULL DEFAULT 0,
  chat TEXT,
  created_at TEXT NOT NULL
);
"#;

/// A URL key made from a name: lower-case letters and digits joined by dashes.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(40).collect();
    let out = out.trim_matches('-').to_string();
    if out.len() < 3 { format!("{out}-workspace").trim_start_matches('-').to_string() } else { out }
}

/// 3-40 lower-case letters, digits and dashes, not starting or ending with a dash.
pub fn valid_url_key(k: &str) -> bool {
    (3..=40).contains(&k.len())
        && k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !k.starts_with('-')
        && !k.ends_with('-')
        && !k.contains("--")
}

/// Create the tables and the workspace row (named after `TANGENT_SERVER_NAME`, else Tangent).
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(TABLES)?;
    // Which invite link a join started from (hashed), so a reset link stops it.
    let has: bool = conn.prepare("SELECT 1 FROM pragma_table_info('workspace_joins') WHERE name = 'link_hash'")?.exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE workspace_joins ADD COLUMN link_hash TEXT;")?;
    }
    let has: bool = conn.prepare("SELECT 1 FROM pragma_table_info('workspace') WHERE name = 'git_branch_format'")?.exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE workspace ADD COLUMN git_branch_format TEXT;")?;
    }
    ensure_row(conn)
}

fn ensure_row(conn: &Connection) -> rusqlite::Result<()> {
    let has: i64 = conn.query_row("SELECT COUNT(*) FROM workspace", [], |r| r.get(0))?;
    if has > 0 {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    let mut ctx = Ctx::new("", Some("server"), crate::time::system_ms());
    insert_row(&tx, &mut ctx)?;
    tx.commit()
}

/// The default row, recorded as an op.
fn insert_row(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let name = std::env::var("TANGENT_SERVER_NAME").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "Tangent".into());
    tx.execute(
        "INSERT INTO workspace (id, name, url_key, fiscal_year_start_month, updated_at) VALUES (?1, ?2, ?3, 1, ?4)",
        params![ID, name.chars().take(NAME_MAX).collect::<String>(), slug(&name), ctx.ts],
    )?;
    record(tx, ctx, &WORKSPACE, ID, None)
}

pub fn router() -> Router<AuthState> {
    Router::new()
        .route("/api/workspace", get(get_workspace).patch(patch_workspace))
        .route("/api/workspace/domains", axum::routing::put(put_domains))
        .route("/api/workspace/invite-link", post(reset_link).delete(disable_link))
        .route("/api/workspace/chat-webhook", axum::routing::put(put_chat))
        .route("/api/workspace/announcements", get(list_announcements).post(announce))
        .route("/api/workspace/deletion", post(start_deletion).delete(abort_deletion))
        .route("/api/workspace/deletion/confirm", post(confirm_deletion))
        .route("/api/join/{code}", post(join_by_link))
        .route("/join/{code}", get(join_page))
}

// ---- reading -----------------------------------------------------------------------------------

fn row(conn: &Connection) -> rusqlite::Result<Json> {
    Ok(read_row(conn, &WORKSPACE, ID)?.unwrap_or(Json::Null))
}

/// The month (1-12) the fiscal year starts; fuzzy project and initiative dates count quarters,
/// halves and years from it (projects.rs `snap_in`).
pub fn fiscal_start(conn: &Connection) -> rusqlite::Result<i64> {
    Ok(conn.query_row("SELECT fiscal_year_start_month FROM workspace WHERE id = ?1", [ID], |r| r.get(0)).optional()?.unwrap_or(1))
}

pub fn approved_domains(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    Ok(audit::setting(conn, "approved_domains")?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
}

fn link_code(conn: &Connection) -> rusqlite::Result<Option<String>> {
    audit::setting(conn, "invite_link_code")
}

fn link_url(base: &str, code: &str) -> String {
    format!("{base}/join/{code}")
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct PendingDeletion {
    requested_by: String,
    code_hash: String,
    expires_ms: i64,
    attempts: i64,
}

fn pending_deletion(conn: &Connection) -> rusqlite::Result<Option<PendingDeletion>> {
    Ok(audit::setting(conn, "deletion_code")?.and_then(|s| serde_json::from_str(&s).ok()))
}

/// `GET /api/workspace`: the row, what the caller may do, and for admins the joining settings.
async fn get_workspace(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let base = st.config.base_for(&headers);
    let now = st.store.now_ms();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Json> {
        let role = role_of(c, &user)?.unwrap_or_default();
        let admin = crate::access::is_admin_role(&role);
        let mut out = json!({
            "workspace": row(c)?,
            "role": role,
            "editable": admin,
            "may_delete": role == "owner",
            "email": st.config.mailer.is_configured(),
        });
        if admin {
            let pending = pending_deletion(c)?.filter(|p| p.expires_ms > now);
            out["approved_domains"] = json!(approved_domains(c)?);
            out["invite_link"] = json!(link_code(c)?.map(|code| link_url(&base, &code)));
            out["chat_webhook"] = json!(audit::setting(c, "chat_webhook_url")?.is_some());
            out["deletion_code_sent"] = json!(pending.is_some_and(|p| p.requested_by == user));
        }
        Ok(out)
    });
    match out {
        Ok(j) => reply(StatusCode::OK, j),
        Err(e) => internal(e),
    }
}

// ---- settings ----------------------------------------------------------------------------------

/// `PATCH /api/workspace` `{name?, logo_url?, url_key?, fiscal_year_start_month?,
/// git_branch_format?}` (admins). `git_branch_format` null goes back to the default.
async fn patch_workspace(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let admin = match crate::auth::admin(&st.store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `name`, `logo_url`, `url_key` or `fiscal_year_start_month`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let mut set: Vec<(&str, rusqlite::types::Value)> = vec![];
    for (k, v) in &input {
        match (k.as_str(), v) {
            ("name", Json::String(s)) => {
                let s = s.trim();
                if s.is_empty() || s.chars().count() > NAME_MAX {
                    return error(StatusCode::BAD_REQUEST, format!("the workspace name is 1-{NAME_MAX} characters"));
                }
                set.push(("name", s.to_string().into()));
            }
            ("logo_url", Json::Null) => set.push(("logo_url", rusqlite::types::Value::Null)),
            ("logo_url", Json::String(s)) => {
                let id = s.strip_prefix("/api/files/").unwrap_or_default();
                let known = !id.is_empty() && st.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM files WHERE id = ?1", [id], |r| r.get::<_, i64>(0))).unwrap_or(0) > 0;
                if !known {
                    return error(StatusCode::BAD_REQUEST, "logo_url must be an uploaded file (/api/files/<id>) or null");
                }
                set.push(("logo_url", s.clone().into()));
            }
            ("url_key", Json::String(s)) => {
                let s = s.trim().to_lowercase();
                if !valid_url_key(&s) {
                    return error(StatusCode::BAD_REQUEST, "the URL key is 3-40 lower-case letters, digits and single dashes");
                }
                set.push(("url_key", s.into()));
            }
            ("fiscal_year_start_month", Json::Number(n)) if n.as_i64().is_some_and(|m| (1..=12).contains(&m)) => {
                set.push(("fiscal_year_start_month", n.as_i64().unwrap_or(1).into()));
            }
            ("fiscal_year_start_month", _) => return error(StatusCode::BAD_REQUEST, "fiscal_year_start_month is a month, 1-12"),
            ("git_branch_format", Json::Null) => set.push(("git_branch_format", rusqlite::types::Value::Null)),
            ("git_branch_format", Json::String(s)) => match crate::git_branch::check(s) {
                Ok(f) => set.push(("git_branch_format", f.into())),
                Err(why) => return error(StatusCode::BAD_REQUEST, why),
            },
            ("git_branch_format", _) => return error(StatusCode::BAD_REQUEST, "git_branch_format is text with {{variables}}, or null"),
            (k, _) => return error(StatusCode::BAD_REQUEST, format!("'{k}' cannot be set here")),
        }
    }
    if set.is_empty() {
        return error(StatusCode::BAD_REQUEST, "send at least one setting");
    }
    let origin = Origin::from_headers(&headers);
    let result = st.store.write_internal(&admin, |tx, ctx| {
        let before = row(tx)?;
        let mut changed = Map::new();
        for (col, value) in &set {
            tx.execute(&format!("UPDATE workspace SET {col} = ?1 WHERE id = ?2"), params![value, ID])?;
        }
        tx.execute("UPDATE workspace SET updated_at = ?1 WHERE id = ?2", params![ctx.ts, ID])?;
        let after = row(tx)?;
        for (col, _) in &set {
            if before[*col] != after[*col] {
                changed.insert(col.to_string(), json!({ "from": before[*col], "to": after[*col] }));
            }
        }
        record(tx, ctx, &WORKSPACE, ID, None)?;
        if !changed.is_empty() {
            audit::log(tx, &origin, ctx.now_ms, "workspace.updated", Some(&admin), None, Json::Object(changed))?;
        }
        Ok(after)
    });
    match result {
        Ok(w) => reply(StatusCode::OK, json!({ "workspace": w })),
        Err(e) => internal(e),
    }
}

/// `example.com`, lower-cased: letters, digits, dashes and dots, with at least one dot.
pub fn normalize_domain(raw: &str) -> Option<String> {
    let d = raw.trim().trim_start_matches('@').to_lowercase();
    let ok = d.len() <= 253
        && d.contains('.')
        && !d.starts_with('.')
        && !d.ends_with('.')
        && !d.contains("..")
        && d.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    ok.then_some(d)
}

/// `PUT /api/workspace/domains` `{domains: [..]}` (admins): the approved email domains.
async fn put_domains(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let admin = match crate::auth::admin(&st.store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `domains`, a list like [\"example.com\"]") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(list) = input.get("domains").and_then(Json::as_array) else { return error(StatusCode::BAD_REQUEST, "domains must be a list") };
    if list.len() > MAX_DOMAINS {
        return error(StatusCode::BAD_REQUEST, format!("at most {MAX_DOMAINS} domains"));
    }
    let mut domains: Vec<String> = vec![];
    for d in list {
        let Some(d) = d.as_str().and_then(normalize_domain) else { return error(StatusCode::BAD_REQUEST, format!("'{}' is not a domain like example.com", d.as_str().unwrap_or("?"))) };
        if !domains.contains(&d) {
            domains.push(d);
        }
    }
    let origin = Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let done = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        let before = approved_domains(&tx)?;
        let saved = json!(domains).to_string();
        audit::set_setting(&tx, "approved_domains", if domains.is_empty() { None } else { Some(&saved) })?;
        if before != domains {
            audit::log(&tx, &origin, now, "workspace.domains_changed", Some(&admin), None, json!({ "from": before, "to": domains }))?;
        }
        tx.commit()
    });
    match done {
        Ok(()) => reply(StatusCode::OK, json!({ "approved_domains": domains })),
        Err(e) => internal(e),
    }
}

/// `POST /api/workspace/invite-link` (admins): a new invite link. The old one stops working.
async fn reset_link(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let admin = match crate::auth::admin(&st.store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let code = secret("join_");
    let origin = Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let done = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        let had = link_code(&tx)?.is_some();
        audit::set_setting(&tx, "invite_link_code", Some(&code))?;
        audit::log(&tx, &origin, now, "workspace.invite_link_reset", Some(&admin), None, json!({ "replaced": had }))?;
        tx.commit()
    });
    match done {
        Ok(()) => reply(StatusCode::OK, json!({ "invite_link": link_url(&st.config.base_for(&headers), &code) })),
        Err(e) => internal(e),
    }
}

/// `DELETE /api/workspace/invite-link` (admins): turn the invite link off.
async fn disable_link(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let admin = match crate::auth::admin(&st.store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let origin = Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let done = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        if link_code(&tx)?.is_some() {
            audit::set_setting(&tx, "invite_link_code", None)?;
            audit::log(&tx, &origin, now, "workspace.invite_link_disabled", Some(&admin), None, json!({}))?;
        }
        tx.commit()
    });
    match done {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}

/// `PUT /api/workspace/chat-webhook` `{url}` (admins; `null` removes it): where announcements
/// are also posted, as `{"text": …}` (a Slack-style incoming webhook). Never shown again.
async fn put_chat(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let admin = match crate::auth::admin(&st.store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `url` (or null)") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let url = match input.get("url") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) => {
            let ok = reqwest::Url::parse(s.trim()).ok().is_some_and(|u| (u.scheme() == "https" || u.scheme() == "http") && u.host_str().is_some());
            if !ok {
                return error(StatusCode::BAD_REQUEST, "url must be an http(s) address");
            }
            // Never a host inside the server's network (unless the operator allows it).
            if let Err(e) = crate::outbound::guard(&st.store, s.trim()).await {
                return error(StatusCode::BAD_REQUEST, format!("url can't be used: {e}"));
            }
            Some(s.trim().to_string())
        }
        Some(_) => return error(StatusCode::BAD_REQUEST, "url must be a string or null"),
    };
    let origin = Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let done = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        audit::set_setting(&tx, "chat_webhook_url", url.as_deref())?;
        audit::log(&tx, &origin, now, "workspace.chat_webhook_changed", Some(&admin), None, json!({ "set": url.is_some() }))?;
        tx.commit()
    });
    match done {
        Ok(()) => reply(StatusCode::OK, json!({ "chat_webhook": url.is_some() })),
        Err(e) => internal(e),
    }
}

// ---- announcements -----------------------------------------------------------------------------

fn announcement_email(workspace: &str, author: &str, title: &str, body: &str, to: &str) -> Email {
    Email {
        to: to.to_string(),
        subject: format!("[{workspace}] {title}"),
        body: format!("{author} posted an announcement to {workspace}:\n\n{title}\n\n{body}\n\nYou can also read it in your Tangent inbox.\n"),
    }
}

/// `POST /api/workspace/announcements` `{title, body, team_ids?}` (admins). Without
/// `team_ids` (or with an empty list) it goes to every active person; with teams, to their
/// members. Returns `{announcement, recipients, emailed, chat}`.
async fn announce(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let admin = match crate::auth::admin(&st.store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `title`, `body` and optional `team_ids`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let title = input.get("title").and_then(Json::as_str).map(str::trim).unwrap_or_default().to_string();
    let text = input.get("body").and_then(Json::as_str).map(str::trim).unwrap_or_default().to_string();
    if title.is_empty() || title.chars().count() > TITLE_MAX {
        return error(StatusCode::BAD_REQUEST, format!("the title is 1-{TITLE_MAX} characters"));
    }
    if text.chars().count() > BODY_MAX {
        return error(StatusCode::BAD_REQUEST, format!("the message is at most {BODY_MAX} characters"));
    }
    let mut teams: Vec<String> = vec![];
    match input.get("team_ids") {
        None | Some(Json::Null) => {}
        Some(Json::Array(ids)) => {
            for id in ids {
                let Some(id) = id.as_str() else { return error(StatusCode::BAD_REQUEST, "team_ids must be a list of team ids") };
                let n: i64 = st.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1 AND deleted_at IS NULL", [id], |r| r.get(0))).unwrap_or(0);
                if n == 0 {
                    return error(StatusCode::BAD_REQUEST, format!("team '{id}' does not exist"));
                }
                if !teams.iter().any(|t| t == id) {
                    teams.push(id.to_string());
                }
            }
        }
        Some(_) => return error(StatusCode::BAD_REQUEST, "team_ids must be a list of team ids"),
    }
    let id = uuid::Uuid::new_v4().to_string();
    let origin = Origin::from_headers(&headers);
    let data = json!({ "announcement_id": id, "title": title, "body": text, "team_ids": teams });
    let created = st.store.write_internal(&admin, |tx, ctx| -> rusqlite::Result<(Vec<(String, String)>, String, String)> {
        let people: Vec<(String, Option<String>)> = if teams.is_empty() {
            tx.prepare("SELECT id, email FROM users WHERE kind = 'person' AND active = 1 ORDER BY created_at")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?
        } else {
            let list = json!(teams).to_string();
            tx.prepare(
                "SELECT DISTINCT u.id, u.email FROM users u JOIN team_members m ON m.user_id = u.id \
                 WHERE u.kind = 'person' AND u.active = 1 AND m.team_id IN (SELECT value FROM json_each(?1)) ORDER BY u.created_at",
            )?
            .query_map([list], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?
        };
        let mut reached = vec![];
        for (user, email) in &people {
            if user == &admin {
                continue; // like every inbox item: never to the person who acted
            }
            if crate::inbox::notify_about(tx, ctx, user, "announcement", &[], None, data.clone(), None)? {
                reached.push((user.clone(), email.clone().unwrap_or_default()));
            }
        }
        tx.execute(
            "INSERT INTO announcements (id, author_id, title, body, team_ids, recipients, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, admin, title, text, json!(teams).to_string(), reached.len() as i64, ctx.ts],
        )?;
        audit::log(tx, &origin, ctx.now_ms, "workspace.announcement", Some(&admin), Some(("announcement", &id)), json!({ "title": title, "team_ids": teams, "recipients": reached.len() }))?;
        let author: String = tx.query_row("SELECT name FROM users WHERE id = ?1", [&admin], |r| r.get(0))?;
        let workspace: String = tx.query_row("SELECT name FROM workspace WHERE id = ?1", [ID], |r| r.get(0))?;
        Ok((reached, author, workspace))
    });
    let (reached, author, workspace) = match created {
        Ok(v) => v,
        Err(e) => return internal(e),
    };
    // Email, then chat; neither undoes the inbox items when it fails.
    let mut emailed = 0;
    if st.config.mailer.is_configured() {
        for (_, email) in reached.iter().filter(|(_, e)| !e.is_empty()) {
            if st.config.mailer.send(&announcement_email(&workspace, &author, &title, &text, email)).await.is_ok() {
                emailed += 1;
            }
        }
    }
    let chat = match st.store.with_conn(|c| audit::setting(c, "chat_webhook_url")) {
        Ok(Some(url)) => {
            let message = json!({ "text": format!("*{title}*\n{text}\n— {author}, {workspace}") }).to_string();
            // Checked again at send time (DNS can change), pinned to the checked address, and
            // only the status is kept: the remote answer is never stored or shown.
            match crate::outbound::guard(&st.store, &url).await {
                Err(e) => format!("failed: {e}"),
                Ok((host, addr)) => {
                    let client = crate::outbound::pinned_client(&host, addr, std::time::Duration::from_secs(10));
                    let delays = [std::time::Duration::from_millis(200)];
                    match crate::outbound::send(&st.store, None, &delays, || client.post(&url).header("content-type", "application/json").body(message.clone())).await {
                        Ok(_) => "sent".to_string(),
                        Err(e) => format!("failed: {}", e.status_only()),
                    }
                }
            }
        }
        Ok(None) => "not_configured".to_string(),
        Err(e) => return internal(e),
    };
    let _ = st.store.with_conn(|c| c.execute("UPDATE announcements SET emailed = ?1, chat = ?2 WHERE id = ?3", params![emailed, chat, id]));
    reply(
        StatusCode::CREATED,
        json!({ "announcement": { "id": id, "title": title, "body": text, "team_ids": teams }, "recipients": reached.len(), "emailed": emailed, "chat": chat }),
    )
}

/// `GET /api/workspace/announcements` (admins): the announcements sent, newest first.
async fn list_announcements(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    if let Err(r) = crate::auth::admin(&st.store, &headers) {
        return r;
    }
    let rows = st.store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
        let mut stmt = c.prepare("SELECT id, author_id, title, body, team_ids, recipients, emailed, chat, created_at FROM announcements ORDER BY created_at DESC LIMIT 100")?;
        let rows = stmt.query_map([], |r| {
            let teams: String = r.get(4)?;
            Ok(json!({
                "id": r.get::<_, String>(0)?, "author_id": r.get::<_, Option<String>>(1)?, "title": r.get::<_, String>(2)?,
                "body": r.get::<_, String>(3)?, "team_ids": serde_json::from_str::<Json>(&teams).unwrap_or(json!([])),
                "recipients": r.get::<_, i64>(5)?, "emailed": r.get::<_, i64>(6)?, "chat": r.get::<_, Option<String>>(7)?, "created_at": r.get::<_, String>(8)?,
            }))
        })?;
        rows.collect()
    });
    match rows {
        Ok(a) => reply(StatusCode::OK, json!({ "announcements": a })),
        Err(e) => internal(e),
    }
}

// ---- joining without an invite (MEM-19, MEM-20) ------------------------------------------------

fn six_digits() -> String {
    format!("{:06}", uuid::Uuid::new_v4().as_u128() % 1_000_000)
}

fn join_code_hash(id: &str, code: &str) -> String {
    hash_token(&format!("join:{id}:{code}"))
}

/// Whether `email` may join by approved domain: its domain is approved and the address may
/// join at all (`may_join`).
pub fn domain_allows(conn: &Connection, email: &str, now_ms: i64) -> rusqlite::Result<bool> {
    let Some((_, domain)) = email.split_once('@') else { return Ok(false) };
    if !approved_domains(conn)?.iter().any(|d| d == domain) {
        return Ok(false);
    }
    may_join(conn, email, now_ms)
}

fn address_taken(conn: &Connection, email: &str) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM users WHERE lower(email) = ?1", [email], |r| r.get(0))?;
    Ok(n > 0)
}

/// A pending (unused, unrevoked, unexpired) invite for the address.
pub(crate) fn has_fresh_invite(conn: &Connection, email: &str, now_ms: i64) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM invites WHERE email = ?1 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_ms > ?2",
        params![email, now_ms],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// Whether the address may join without an invite: no account (in any state) uses it, and it
/// has no pending invite. Such an address signs in, or accepts its invite (which carries its
/// role and teams).
pub(crate) fn may_join(conn: &Connection, email: &str, now_ms: i64) -> rusqlite::Result<bool> {
    Ok(!address_taken(conn, email)? && !has_fresh_invite(conn, email, now_ms)?)
}

fn join_email(workspace: &str, code: &str, to: &str) -> Email {
    Email {
        to: to.to_string(),
        subject: format!("Your code to join {workspace}: {code}"),
        body: format!(
            "Your code to join {workspace} is {code}\n\n\
             Enter it where you asked for it. It expires in 10 minutes and works once. If you didn't ask to join, ignore this email.\n"
        ),
    }
}

/// Start a join for `email` (`via`: `domain` or `link`, with the link's code): store a code
/// and email it in the background. The caller already decided the address may join.
pub(crate) fn start_join(st: &AuthState, email: &str, via: &str, link: Option<&str>) -> rusqlite::Result<()> {
    let now = st.store.now_ms();
    let id = uuid::Uuid::new_v4().to_string();
    let code = six_digits();
    let workspace = st.store.with_conn(|c| -> rusqlite::Result<String> {
        let tx = c.unchecked_transaction()?;
        tx.execute("DELETE FROM workspace_joins WHERE email = ?1 AND used_at IS NULL", [email])?;
        tx.execute(
            "INSERT INTO workspace_joins (id, email, via, code_hash, created_ms, expires_ms, link_hash) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, email, via, join_code_hash(&id, &code), now, now + JOIN_TTL_MS, link.map(hash_token)],
        )?;
        let name: String = tx.query_row("SELECT name FROM workspace WHERE id = ?1", [ID], |r| r.get(0))?;
        tx.commit()?;
        Ok(name)
    })?;
    let message = join_email(&workspace, &code, email);
    let config = st.config.clone();
    tokio::spawn(async move {
        if !config.mailer.is_configured() {
            tracing::warn!("someone asked to join the workspace, but email is not configured (see docs/auth.md)");
        } else if let Err(e) = config.mailer.send(&message).await {
            tracing::warn!("could not send a join code: {e}");
        }
    });
    Ok(())
}

/// A pending, unexpired join for `email` exists.
pub(crate) fn has_pending_join(conn: &Connection, email: &str, now: i64) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM workspace_joins WHERE email = ?1 AND used_at IS NULL AND expires_ms > ?2 AND attempts < ?3",
        params![email, now, MAX_ATTEMPTS],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

const COLORS: &[&str] = &["#E5484D", "#30A46C", "#8E4EC6", "#0091FF", "#F76B15", "#12A594", "#D6409F", "#6E79D6"];

/// A display name from an address: `ada.lovelace@x` -> `Ada Lovelace`.
pub fn name_from_email(email: &str) -> String {
    let local = email.split('@').next().unwrap_or("user");
    let words: Vec<String> = local
        .split(['.', '_', '-', '+'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        })
        .collect();
    if words.is_empty() { "New member".into() } else { words.join(" ") }
}

/// Check a join code and create the account: `{user, token}` or `None` (wrong, expired or used
/// code, or the address was taken meanwhile). Wrong codes count; after 5 the join stops working.
pub(crate) fn verify_join(st: &AuthState, headers: &HeaderMap, email: &str, code: &str, name: Option<&str>) -> anyhow::Result<Option<(Json, String)>> {
    let user_id = uuid::Uuid::new_v4().to_string();
    let color = COLORS[user_id.bytes().map(usize::from).sum::<usize>() % COLORS.len()];
    let name = name.map(str::trim).filter(|n| !n.is_empty()).map(|n| n.chars().take(100).collect::<String>()).unwrap_or_else(|| name_from_email(email));
    let origin = Origin::from_headers(headers);
    st.store.write_internal(&user_id, |tx, ctx| {
        let join: Option<(String, String, String, Option<String>)> = tx
            .query_row(
                "SELECT id, code_hash, via, link_hash FROM workspace_joins WHERE email = ?1 AND used_at IS NULL AND expires_ms > ?2 AND attempts < ?3 ORDER BY created_ms DESC LIMIT 1",
                params![email, ctx.now_ms, MAX_ATTEMPTS],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((join_id, expected, via, link_hash)) = join else { return Ok(None) };
        if join_code_hash(&join_id, code) != expected {
            tx.execute("UPDATE workspace_joins SET attempts = attempts + 1 WHERE id = ?1", [&join_id])?;
            return Ok(None);
        }
        tx.execute("UPDATE workspace_joins SET used_at = ?1 WHERE id = ?2", params![ctx.ts, join_id])?;
        // Still allowed now? (The domain may have been removed, the link reset, or the address
        // taken since the code was sent.)
        if !may_join(tx, email, ctx.now_ms)? {
            return Ok(None);
        }
        // SEC-04, SEC-11: joining is an email sign-in.
        crate::identity::policy::check_new(tx, email, "member", "email")?;
        if via == "domain" && !domain_allows(tx, email, ctx.now_ms)? {
            return Ok(None);
        }
        // A link join: the link it started from must still be the workspace's link (a reset or
        // turned-off link stops joins already under way, as removing a domain does).
        if via == "link" && (link_hash.is_none() || link_code(tx)?.map(|c| hash_token(&c)) != link_hash) {
            return Ok(None);
        }
        tx.execute(
            "INSERT INTO users (id, name, email, color, created_at, role) VALUES (?1, ?2, ?3, ?4, ?5, 'member')",
            params![user_id, name, email, color, ctx.ts],
        )?;
        crate::account::assign_handle(tx, &user_id)?;
        record(tx, ctx, &crate::schema::USERS, &user_id, None)?;
        let token = crate::auth::insert_token(tx, &user_id, "join", &ctx.ts)?;
        audit::log(tx, &origin, ctx.now_ms, "member.joined", Some(&user_id), Some(("user", &user_id)), json!({ "email": email, "role": "member", "via": via }))?;
        audit::log(tx, &origin, ctx.now_ms, "auth.signin", Some(&user_id), Some(("user", &user_id)), json!({ "method": format!("join_{via}") }))?;
        Ok(Some((read_row(tx, &crate::schema::USERS, &user_id)?.unwrap_or(Json::Null), token)))
    })
}

/// Creates a member who joined through a sign-in provider at an approved domain (Google sign-in,
/// security/oidc.rs), inside the caller's transaction. Returns the new user's id.
pub(crate) fn join_member(tx: &rusqlite::Transaction<'_>, origin: &Origin, now_ms: i64, email: &str, name: Option<&str>, via: &str) -> rusqlite::Result<String> {
    let user_id = uuid::Uuid::new_v4().to_string();
    let color = COLORS[user_id.bytes().map(usize::from).sum::<usize>() % COLORS.len()];
    let name = name.map(str::trim).filter(|n| !n.is_empty()).map(|n| n.chars().take(100).collect::<String>()).unwrap_or_else(|| name_from_email(email));
    let mut ctx = Ctx::new(&user_id, Some("server"), now_ms);
    tx.execute("INSERT INTO users (id, name, email, color, created_at, role) VALUES (?1, ?2, ?3, ?4, ?5, 'member')", params![user_id, name, email, color, ctx.ts])?;
    crate::account::assign_handle(tx, &user_id)?;
    record(tx, &mut ctx, &crate::schema::USERS, &user_id, None)?;
    audit::log(tx, origin, now_ms, "member.joined", Some(&user_id), Some(("user", &user_id)), json!({ "email": email, "role": "member", "via": via }))?;
    Ok(user_id)
}

const JOIN_STARTED: &str = "If this address can join, we sent it a code. It expires in 10 minutes.";

/// `POST /api/join/{code}` `{email}`: start joining with the invite link. Answers the same
/// whether or not the address already has an account; an address in use gets nothing.
async fn join_by_link(State(st): State<AuthState>, Path(code): Path<String>, body: Bytes) -> Response {
    let valid = match st.store.with_conn(link_code) {
        Ok(c) => c.is_some_and(|c| c == code),
        Err(e) => return internal(e),
    };
    if !valid {
        return error(StatusCode::GONE, "this invite link was reset or turned off; ask an admin for the new one");
    }
    let input = match json_body(&body, "send a JSON object with your `email`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(email) = input.get("email").and_then(Json::as_str).and_then(normalize_email) else {
        return error(StatusCode::BAD_REQUEST, "enter a valid email address");
    };
    match crate::auth::email::allow(&st.store, &format!("email-start:{email}"), crate::auth::email::STARTS_PER_WINDOW) {
        Ok(true) => {}
        Ok(false) => return error(StatusCode::TOO_MANY_REQUESTS, "too many emails for this address; try again in an hour"),
        Err(e) => return internal(e),
    }
    let now = st.store.now_ms();
    let allowed = match st.store.with_conn(|c| may_join(c, &email, now)) {
        Ok(t) => t,
        Err(e) => return internal(e),
    };
    if allowed && let Err(e) = start_join(&st, &email, "link", Some(&code)) {
        return internal(e);
    }
    reply(StatusCode::OK, json!({ "ok": true, "message": JOIN_STARTED }))
}

/// `GET /join/{code}`: the invite link's page: an email, then the emailed code and a name.
async fn join_page(State(st): State<AuthState>, Path(code): Path<String>) -> Response {
    use crate::auth::pages::{DONE, escape, page_with_script};
    let server_name = &st.config.server_name;
    let (valid, workspace) = match st.store.with_conn(|c| -> rusqlite::Result<(bool, String)> {
        let valid = link_code(c)?.is_some_and(|c| c == code);
        let name: String = c.query_row("SELECT name FROM workspace WHERE id = ?1", [ID], |r| r.get(0)).unwrap_or_else(|_| server_name.clone());
        Ok((valid, name))
    }) {
        Ok(v) => v,
        Err(e) => return internal(e),
    };
    if !valid {
        let body = "<h1>This invite link can't be used</h1><p class=\"lede\">It was reset or turned off. Ask an admin of the workspace for the current link.</p>";
        return page_with_script(StatusCode::NOT_FOUND, "Invite link", server_name, body, None, "");
    }
    let body = format!(
        r#"<section id="start">
<h1>Join {ws}</h1>
<p class="lede">Enter your email. We'll send you a code to confirm it.</p>
<form id="go">
<label for="email">Email</label>
<input id="email" name="email" type="email" autocomplete="email" required>
<div id="second" hidden>
<label for="code">6-digit code</label>
<input id="code" name="code" inputmode="numeric" autocomplete="one-time-code" maxlength="7">
<label for="name">Your name</label>
<input id="name" name="name" autocomplete="name" maxlength="100">
</div>
<button type="submit">Continue</button>
<p id="err" class="err" role="alert" hidden></p>
</form>
</section>{DONE}"#,
        ws = escape(&workspace),
    );
    let data = json!({ "start": format!("/api/join/{code}"), "verify": "/api/auth/email/verify" });
    page_with_script(StatusCode::OK, &format!("Join {workspace}"), server_name, &body, Some(data), JOIN_SCRIPT)
}

const JOIN_SCRIPT: &str = r#"
const data = JSON.parse(document.getElementById('data').textContent);
const form = document.getElementById('go');
const err = document.getElementById('err');
let step = 1;
async function post(url, body) {
  const res = await fetch(url, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  const out = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error((out.error && out.error.message) || 'The server did not answer. Try again.');
  return out;
}
form.addEventListener('submit', async (event) => {
  event.preventDefault();
  const button = form.querySelector('button');
  button.disabled = true;
  err.hidden = true;
  const email = document.getElementById('email').value;
  try {
    if (step === 1) {
      await post(data.start, { email });
      step = 2;
      document.getElementById('email').readOnly = true;
      document.getElementById('second').hidden = false;
      document.getElementById('code').focus();
    } else {
      const out = await post(data.verify, { email, code: document.getElementById('code').value, name: document.getElementById('name').value });
      document.getElementById('start').hidden = true;
      document.getElementById('done').hidden = false;
      document.getElementById('server').textContent = out.server;
      document.getElementById('token').textContent = out.token;
      document.getElementById('open').href = out.connect_url;
      document.getElementById('open').focus();
    }
  } catch (e) {
    err.textContent = e.message;
    err.hidden = false;
  }
  button.disabled = false;
});
"#;

// ---- deletion (TEAM-06, PREF-19) ---------------------------------------------------------------

fn deletion_code_email(workspace: &str, code: &str, to: &str) -> Email {
    Email {
        to: to.to_string(),
        subject: format!("Confirm deleting {workspace}: {code}"),
        body: format!(
            "You asked to delete the workspace {workspace}.\n\nYour confirmation code is {code}\n\n\
             Entering it schedules the deletion 48 hours from then; until that time any admin can cancel it in Settings › Workspace. \
             The code expires in 15 minutes. If you didn't ask for this, ignore this email and nothing happens.\n"
        ),
    }
}

fn deletion_scheduled_email(workspace: &str, who: &str, due: &str, to: &str) -> Email {
    Email {
        to: to.to_string(),
        subject: format!("{workspace} will be deleted in 48 hours"),
        body: format!(
            "{who} scheduled the workspace {workspace} for deletion. On {due} (UTC) every issue, page, project, setting \
             and account in it will be deleted for good.\n\n\
             Admins can cancel the deletion until then in Settings › Workspace.\n"
        ),
    }
}

fn deletion_cancelled_email(workspace: &str, who: &str, to: &str) -> Email {
    Email {
        to: to.to_string(),
        subject: format!("Deleting {workspace} was cancelled"),
        body: format!("{who} cancelled the scheduled deletion of {workspace}. Nothing was deleted.\n"),
    }
}

fn admin_addresses(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    conn.prepare("SELECT email FROM users WHERE kind = 'person' AND active = 1 AND role IN ('owner', 'admin') AND email IS NOT NULL ORDER BY created_at")?
        .query_map([], |r| r.get(0))?
        .collect()
}

/// `POST /api/workspace/deletion` (owners): email the caller a code that confirms deleting.
async fn start_deletion(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let now = st.store.now_ms();
    let found = st.store.with_conn(|c| -> rusqlite::Result<(Option<String>, Option<String>, Json)> {
        let role = role_of(c, &user)?;
        let email: Option<String> = c.query_row("SELECT email FROM users WHERE id = ?1", [&user], |r| r.get(0)).optional()?.flatten();
        Ok((role, email, row(c)?))
    });
    let (role, email, ws) = match found {
        Ok(v) => v,
        Err(e) => return internal(e),
    };
    if role.as_deref() != Some("owner") {
        return error(StatusCode::FORBIDDEN, "only workspace owners can delete the workspace");
    }
    if ws["deletion_due_at"].is_string() {
        return error(StatusCode::CONFLICT, "the workspace is already scheduled for deletion");
    }
    let Some(email) = email else { return error(StatusCode::CONFLICT, "add an email address to your account first: the confirmation code is emailed") };
    if !st.config.mailer.is_configured() {
        return error(StatusCode::CONFLICT, "email is not configured on this server, so the confirmation code cannot be sent (see docs/auth.md)");
    }
    let code = six_digits();
    let pending = PendingDeletion { requested_by: user.clone(), code_hash: hash_token(&format!("delete:{user}:{code}")), expires_ms: now + CODE_TTL_MS, attempts: 0 };
    let origin = Origin::from_headers(&headers);
    let saved = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        audit::set_setting(&tx, "deletion_code", Some(&serde_json::to_string(&pending).unwrap_or_default()))?;
        audit::log(&tx, &origin, now, "workspace.deletion_requested", Some(&user), None, json!({}))?;
        tx.commit()
    });
    if let Err(e) = saved {
        return internal(e);
    }
    let name = ws["name"].as_str().unwrap_or("the workspace").to_string();
    match st.config.mailer.send(&deletion_code_email(&name, &code, &email)).await {
        Ok(()) => reply(StatusCode::OK, json!({ "email_sent": true, "email": email })),
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("could not send the confirmation code: {e}")),
    }
}

/// `POST /api/workspace/deletion/confirm` `{code}` (the owner who asked): schedule the
/// deletion 48 hours from now and tell every admin.
async fn confirm_deletion(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::signed_in(&st.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with the emailed `code`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let code: String = input.get("code").and_then(Json::as_str).unwrap_or_default().chars().filter(|c| !c.is_whitespace()).collect();
    let origin = Origin::from_headers(&headers);
    enum Out {
        Scheduled(Json, Vec<String>, String),
        Refused(StatusCode, &'static str),
    }
    let result = st.store.write_internal(&user, |tx, ctx| -> rusqlite::Result<Out> {
        if role_of(tx, &user)?.as_deref() != Some("owner") {
            return Ok(Out::Refused(StatusCode::FORBIDDEN, "only workspace owners can delete the workspace"));
        }
        let Some(mut p) = pending_deletion(tx)?.filter(|p| p.requested_by == user && p.expires_ms > ctx.now_ms && p.attempts < MAX_ATTEMPTS) else {
            return Ok(Out::Refused(StatusCode::UNAUTHORIZED, "that code is wrong or has expired; request a new one"));
        };
        if hash_token(&format!("delete:{user}:{code}")) != p.code_hash {
            p.attempts += 1;
            audit::set_setting(tx, "deletion_code", Some(&serde_json::to_string(&p).unwrap_or_default()))?;
            return Ok(Out::Refused(StatusCode::UNAUTHORIZED, "that code is wrong or has expired; request a new one"));
        }
        audit::set_setting(tx, "deletion_code", None)?;
        let due = crate::time::format_ts(ctx.now_ms + DELETION_DELAY_MS);
        tx.execute("UPDATE workspace SET deletion_due_at = ?1, deletion_requested_by = ?2, updated_at = ?3 WHERE id = ?4", params![due, user, ctx.ts, ID])?;
        record(tx, ctx, &WORKSPACE, ID, None)?;
        audit::log(tx, &origin, ctx.now_ms, "workspace.deletion_scheduled", Some(&user), None, json!({ "due_at": due }))?;
        let who: String = tx.query_row("SELECT name FROM users WHERE id = ?1", [&user], |r| r.get(0))?;
        Ok(Out::Scheduled(row(tx)?, admin_addresses(tx)?, who))
    });
    match result {
        Ok(Out::Scheduled(ws, admins, who)) => {
            let name = ws["name"].as_str().unwrap_or_default().to_string();
            let due = ws["deletion_due_at"].as_str().unwrap_or_default().to_string();
            let mut emailed = 0;
            for to in admins {
                if st.config.mailer.send(&deletion_scheduled_email(&name, &who, &due, &to)).await.is_ok() {
                    emailed += 1;
                }
            }
            reply(StatusCode::OK, json!({ "workspace": ws, "admins_emailed": emailed }))
        }
        Ok(Out::Refused(s, m)) => error(s, m),
        Err(e) => internal(e),
    }
}

/// `DELETE /api/workspace/deletion` (admins): cancel a scheduled deletion, or a code not yet
/// confirmed.
async fn abort_deletion(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let admin = match crate::auth::admin(&st.store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let origin = Origin::from_headers(&headers);
    let result = st.store.write_internal(&admin, |tx, ctx| -> rusqlite::Result<Option<(Json, Vec<String>, String)>> {
        let ws = row(tx)?;
        let had_code = pending_deletion(tx)?.is_some();
        audit::set_setting(tx, "deletion_code", None)?;
        if !ws["deletion_due_at"].is_string() {
            return Ok(had_code.then(|| (ws, vec![], String::new())));
        }
        tx.execute("UPDATE workspace SET deletion_due_at = NULL, deletion_requested_by = NULL, updated_at = ?1 WHERE id = ?2", params![ctx.ts, ID])?;
        record(tx, ctx, &WORKSPACE, ID, None)?;
        audit::log(tx, &origin, ctx.now_ms, "workspace.deletion_cancelled", Some(&admin), None, json!({}))?;
        let who: String = tx.query_row("SELECT name FROM users WHERE id = ?1", [&admin], |r| r.get(0))?;
        Ok(Some((row(tx)?, admin_addresses(tx)?, who)))
    });
    match result {
        Ok(Some((ws, admins, who))) => {
            let name = ws["name"].as_str().unwrap_or_default().to_string();
            for to in admins {
                let _ = st.config.mailer.send(&deletion_cancelled_email(&name, &who, &to)).await;
            }
            reply(StatusCode::OK, json!({ "workspace": ws }))
        }
        Ok(None) => error(StatusCode::NOT_FOUND, "no deletion is scheduled"),
        Err(e) => internal(e),
    }
}

/// Tables a wipe keeps: SQLite's own and the record of one-time upgrades (so they don't run
/// again on an empty database).
const KEPT: &[&str] = &["applied_upgrades", "sqlite_sequence", "compat_meta"];

/// The tick's part: when a scheduled deletion is due, delete everything. Returns the stored
/// files' content hashes when it did, so the store removes those blobs (and nothing else: the
/// files folder may be shared with other data).
pub(crate) fn tick(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<Option<Vec<String>>> {
    let due: Option<String> = tx.query_row("SELECT deletion_due_at FROM workspace WHERE id = ?1", [ID], |r| r.get(0)).optional()?.flatten();
    let Some(due) = due else { return Ok(None) };
    if crate::time::parse_ts(&due).is_none_or(|ms| ms > ctx.now_ms) {
        return Ok(None);
    }
    let blobs: Vec<String> = tx.prepare("SELECT DISTINCT sha256 FROM files")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    wipe(tx)?;
    // The empty workspace still has its row, so the next start looks like a new install.
    insert_row(tx, ctx)?;
    audit::set_setting(tx, "workspace_deleted_at", Some(&ctx.ts))?;
    ctx.ops.clear();
    Ok(Some(blobs))
}

/// Delete every row of every table (full-text indexes through their virtual tables).
fn wipe(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch("PRAGMA defer_foreign_keys = ON")?;
    let tables: Vec<(String, String)> = tx
        .prepare("SELECT name, COALESCE(sql, '') FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let virtuals: Vec<&str> = tables.iter().filter(|(_, sql)| sql.to_uppercase().starts_with("CREATE VIRTUAL")).map(|(n, _)| n.as_str()).collect();
    for (name, _) in &tables {
        // Shadow tables of a virtual table (`search_data`, …) are emptied through it.
        let shadow = virtuals.iter().any(|v| name != v && name.starts_with(&format!("{v}_")));
        if KEPT.contains(&name.as_str()) || shadow {
            continue;
        }
        tx.execute(&format!("DELETE FROM \"{}\"", name.replace('"', "\"\"")), [])?;
    }
    Ok(())
}
