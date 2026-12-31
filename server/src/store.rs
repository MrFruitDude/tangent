//! SQLite-backed store: applies mutations transactionally and appends to the op log.

#[path = "archive.rs"]
pub(crate) mod archive;

use crate::schema::{self, Entity, Kind};
use rusqlite::types::{Value, ValueRef};
use rusqlite::{Connection, OptionalExtension, Transaction, params, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Op {
    pub seq: i64,
    pub entity: String,
    pub id: String,
    pub kind: String,
    pub data: Option<Json>,
    pub actor_id: Option<String>,
    pub client_id: Option<String>,
    pub mutation_id: Option<String>,
    pub created_at: String,
    /// The person's agent that wrote it (agent_identity.rs), when it was not the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// The only user allowed to see this op (`None`: everyone). Never sent on the wire.
    #[serde(skip)]
    pub audience: Option<String>,
    /// Which teams the row belongs to (`access::Scope::encode`). Never sent on the wire.
    #[serde(skip)]
    pub scope: Option<String>,
}

impl Op {
    /// Whether `viewer` may receive this op.
    pub fn visible_to(&self, viewer: &str) -> bool {
        self.audience.as_deref().is_none_or(|a| a == viewer)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Mutation {
    #[serde(default)]
    pub mutation_id: Option<String>,
    pub entity: String,
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub data: Map<String, Json>,
}

#[derive(Debug, Serialize)]
pub struct MutationError {
    pub mutation_id: Option<String>,
    pub message: String,
}

impl std::fmt::Display for MutationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub(crate) fn fail<T>(m: &Mutation, message: impl Into<String>) -> Result<T, MutationError> {
    Err(MutationError { mutation_id: m.mutation_id.clone(), message: message.into() })
}

pub struct Store {
    conn: Mutex<Connection>,
    pub events: broadcast::Sender<Arc<Vec<Op>>>,
    // Private invalidation signal. Never send board contents through replica sync.
    pub(crate) work_changed: tokio::sync::watch::Sender<()>,
    /// What agents are doing right now, for their pages. In memory only.
    pub(crate) live: crate::agent_live::Live,
    /// Fixed "now" in epoch ms for tests; 0 means the system clock.
    clock: AtomicI64,
    files_dir: Mutex<Option<PathBuf>>,
    max_upload: AtomicUsize,
    /// Whether admin-configured outbound URLs may point at loopback, private or link-local
    /// addresses (`TANGENT_ALLOW_PRIVATE_OUTBOUND=1`, for self-hosted local models; `outbound::guard`).
    allow_private_outbound: AtomicBool,
    /// github.com's API for people's own sign-ins; tests point it at a stand-in.
    github_api: Mutex<Option<String>>,
    /// Proxies whose forwarding headers are believed (`TANGENT_TRUSTED_PROXIES`, `audit::stamp_peer`).
    /// Empty: no forwarding header is believed, and the socket peer is the client.
    trusted_proxies: std::sync::RwLock<Vec<crate::security::allowlist::Range>>,
    /// Key that encrypts uploaded files at rest, derived from the database key
    /// (`security::encryption::file_key`); `None` stores them as they came.
    file_key: Mutex<Option<[u8; 32]>>,
}

/// Default cap for one uploaded file.
pub const DEFAULT_MAX_UPLOAD: usize = 25 * 1024 * 1024;

/// The current system time as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
pub fn now() -> String {
    crate::time::format_ts(crate::time::system_ms())
}

pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn json_to_sql(kind: Kind, v: &Json) -> Value {
    match (kind, v) {
        (_, Json::Null) => Value::Null,
        (Kind::Json, v) => Value::Text(v.to_string()),
        (_, Json::Bool(b)) => Value::Integer(i64::from(*b)),
        (Kind::Real, Json::Number(n)) => Value::Real(n.as_f64().unwrap_or(0.0)),
        (_, Json::Number(n)) => n.as_i64().map(Value::Integer).unwrap_or_else(|| Value::Real(n.as_f64().unwrap_or(0.0))),
        (_, Json::String(s)) => Value::Text(s.clone()),
        (_, other) => Value::Text(other.to_string()),
    }
}

fn type_ok(kind: Kind, v: &Json) -> bool {
    match kind {
        _ if v.is_null() => true,
        Kind::Text => v.is_string(),
        Kind::Int => v.is_i64() || v.is_u64(),
        Kind::Real => v.is_number(),
        Kind::Json => v.is_array() || v.is_object(),
        Kind::Bool => v.is_boolean() || v.as_i64().is_some_and(|n| n == 0 || n == 1),
    }
}

/// Read one row of `entity` as a JSON object.
pub fn read_row(conn: &Connection, entity: &Entity, id: &str) -> rusqlite::Result<Option<Json>> {
    let sql = format!("SELECT * FROM {} WHERE id = ?1", entity.name);
    let mut stmt = conn.prepare_cached(&sql)?;
    let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
    stmt.query_row([id], |row| Ok(row_to_json(entity, &names, row))).optional()
}

pub fn row_to_json(entity: &Entity, names: &[String], row: &rusqlite::Row<'_>) -> Json {
    let mut obj = Map::new();
    for (i, name) in names.iter().enumerate() {
        let v = match row.get_ref(i) {
            Ok(ValueRef::Null) | Err(_) => Json::Null,
            Ok(ValueRef::Integer(n)) if entity.field(name).is_some_and(|f| f.kind == Kind::Bool) => json!(n != 0),
            Ok(ValueRef::Integer(n)) => json!(n),
            Ok(ValueRef::Real(f)) => json!(f),
            Ok(ValueRef::Text(t)) => {
                let s = String::from_utf8_lossy(t);
                if entity.is_json(name) { serde_json::from_str(&s).unwrap_or(Json::Null) } else { Json::String(s.into_owned()) }
            }
            Ok(ValueRef::Blob(_)) => Json::Null,
        };
        obj.insert(name.clone(), v);
    }
    Json::Object(obj)
}

pub fn read_all(conn: &Connection, entity: &Entity) -> rusqlite::Result<Vec<Json>> {
    let sql = format!("SELECT * FROM {}", entity.name);
    let mut stmt = conn.prepare(&sql)?;
    let names: Vec<String> = stmt.column_names().map(|s| s.to_string()).collect();
    let rows = stmt.query_map([], |row| Ok(row_to_json(entity, &names, row)))?;
    rows.collect()
}

/// One write transaction: who is acting, the time it happens at, and the ops it produced.
pub(crate) struct Ctx<'a> {
    /// The acting user, or "" for the server itself (cycle generation and rollover).
    pub actor_id: &'a str,
    pub client_id: Option<&'a str>,
    pub ts: String,
    pub now_ms: i64,
    pub ops: Vec<Op>,
    /// Where the request came from, for the audit log.
    pub origin: crate::audit::Origin,
    /// Teams created in this batch (team id, mutation id): they get default states at the end.
    pub created_teams: Vec<(String, Option<String>)>,
    /// Teams whose cycle settings changed in this batch.
    pub cycle_teams: Vec<String>,
    /// Cycle work to do once the batch applied (cycles.rs).
    pub cycles: crate::cycles::Pending,
    /// Parents whose sub-issues changed, checked once the batch applied (relations.rs).
    pub parents_to_check: Vec<(String, Option<String>)>,
    /// Who saw the pages a write may move, compared once it applied (documents.rs).
    pub docs: crate::documents::Pending,
    /// The app a person is writing through with their own OAuth grant (`{client_id, name,
    /// icon_url}`, `compat::apps::grant_app`): issues created in this batch record it as
    /// `created_via`, in the create itself.
    pub via: Option<Json>,
    /// A server connector writing what it synced from outside (`Store::mutate_connector`), such
    /// as Jira's id. Set only by the server, never from a request: guards and loop prevention
    /// trust this, not the client id.
    pub connector: Option<&'a str>,
    /// Who page revisions written in this batch are by, when not the actor: the Tangent agent
    /// writing at a person's request (`Store::mutate_by_agent`). Set only by the server.
    pub revision_agent: Option<&'a str>,
    /// The person's agent this is written by (agent_identity.rs). Read it with [`Ctx::agent_id`].
    pub agent: Option<crate::agent_identity::Writer>,
}

impl<'a> Ctx<'a> {
    pub fn new(actor_id: &'a str, client_id: Option<&'a str>, now_ms: i64) -> Self {
        Ctx { actor_id, client_id, ts: crate::time::format_ts(now_ms), now_ms, ops: vec![], origin: Default::default(), created_teams: vec![], cycle_teams: vec![], cycles: Default::default(), parents_to_check: vec![], docs: Default::default(), via: None, connector: None, revision_agent: None, agent: crate::agent_identity::current() }
    }

    /// The agent that signs what this transaction writes. Only its own person's writes are its.
    pub fn agent_id(&self) -> Option<&str> {
        self.agent.as_ref().filter(|a| a.owner == self.actor_id).map(|a| a.id.as_str())
    }
}

/// The one user allowed to see a row, or `None` when everyone may. Notifications belong to
/// their recipient; a view that is not shared belongs to its owner.
pub fn audience_of(entity: &str, row: &Json) -> Option<String> {
    let s = |k: &str| row.get(k).and_then(Json::as_str).map(str::to_string);
    match entity {
        "notifications" | "favorites" | "thread_subscriptions" | "user_preferences" | "user_settings" | "drafts" | "reminders" | "view_subscriptions" => s("user_id"),
        // Reviews (reviews.rs): each person's pull requests and review settings are theirs alone.
        "pull_requests" | "review_settings" => s("user_id"),
        // A display default (no `user_id`) is everyone's; a person's own options are theirs (saved_views.rs).
        "view_preferences" => s("user_id"),
        "views" if !row.get("shared").and_then(Json::as_bool).unwrap_or(false) => s("owner_id"),
        // A personal dashboard and its tiles are their owner's (dashboards.rs).
        "dashboards" | "dashboard_tiles" => crate::dashboards::audience(entity, row),
        // A dry run is private to whoever started it (automations/).
        "automation_runs" if row.get("dry_run").and_then(Json::as_bool).unwrap_or(false) => s("started_by"),
        _ => None,
    }
}

/// SQL condition (with `?1` = viewer) selecting the rows of a private entity a viewer may see.
fn visibility_clause(entity: &str) -> Option<&'static str> {
    match entity {
        "notifications" | "favorites" | "thread_subscriptions" | "user_preferences" | "user_settings" | "drafts" | "reminders" | "view_subscriptions" => Some("WHERE user_id = ?1"),
        "pull_requests" | "review_settings" => Some("WHERE user_id = ?1"),
        "view_preferences" => Some("WHERE user_id IS NULL OR user_id = ?1"),
        "views" => Some("WHERE shared = 1 OR owner_id = ?1"),
        "dashboards" => Some("WHERE personal = 0 OR owner_id = ?1"),
        "dashboard_tiles" => Some("WHERE audience_id IS NULL OR audience_id = ?1"),
        "automation_runs" => Some("WHERE dry_run = 0 OR started_by = ?1"),
        _ => None,
    }
}

impl Store {
    pub fn open(path: &str) -> anyhow::Result<Self> {
        Self::open_keyed(path, None)
    }

    /// `open`, unlocking an encrypted database with `key` first (SQLCipher builds,
    /// `security::encryption`).
    pub fn open_keyed(path: &str, key: Option<&str>) -> anyhow::Result<Self> {
        let mut conn = Connection::open(path)?;
        if let Some(key) = key {
            crate::security::encryption::apply_key(&conn, key)?;
        }
        Self::migrate(&mut conn)?;
        Ok(Self::over(conn, path, key))
    }

    /// Bring a database, new or from any earlier version, to the current schema.
    fn migrate(conn: &mut Connection) -> anyhow::Result<()> {
        conn.execute_batch(schema::MIGRATIONS)?;
        let link_sources_new = external_links::source_column_is_new(conn)?;
        let priority_rank_new: bool = conn.query_row("SELECT COUNT(*) = 0 FROM pragma_table_info('issues') WHERE name = 'priority_sort_order'", [], |r| r.get(0))?;
        // Columns added after v1 shipped: add them to databases created before.
        for (table, column, decl) in schema::ADDED_COLUMNS {
            let has: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| r.get(0))?;
            if has == 0 {
                conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
            }
        }
        crate::initiatives::migrate(conn)?;
        crate::customers::migrate(conn)?;
        crate::asks::migrate(conn)?;
        project_taxonomy::migrate(conn)?;
        crate::documents::migrate(conn)?;
        crate::teams::migrate(conn)?;
        crate::team_home::migrate(conn)?;
        crate::doc_collab::migrate(conn)?;
        crate::notify_delivery::migrate(conn)?;
        project_templates::migrate(conn)?;
        rules::migrate(conn)?;
        crate::releases::migrate(conn)?;
        crate::ai_writing::migrate(conn)?;
        crate::reviews::migrate(conn)?;
        if priority_rank_new {
            // Existing issues keep their relative order in priority-ordered views.
            conn.execute_batch("UPDATE issues SET priority_sort_order = sort_order")?;
        }
        crate::targets::migrate_comments(conn)?;
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS issues_cycle ON issues(cycle_id);
             CREATE INDEX IF NOT EXISTS issues_project ON issues(project_id);
             CREATE INDEX IF NOT EXISTS issues_milestone ON issues(milestone_id);
             CREATE INDEX IF NOT EXISTS comments_parent ON comments(parent_id);
             CREATE INDEX IF NOT EXISTS comments_project_update ON comments(project_update_id);
             CREATE INDEX IF NOT EXISTS notifications_project ON notifications(project_id);
             CREATE INDEX IF NOT EXISTS ops_audience ON ops(audience, seq);
             -- Which issue versions were ever in a cycle (`compat/analytics.rs` `cycle_versions`).
             CREATE INDEX IF NOT EXISTS ops_issue_cycle ON ops(json_extract(data, '$.cycle_id'), entity_id) WHERE entity = 'issues' AND audience IS NULL;
             CREATE INDEX IF NOT EXISTS issues_pending_assignee ON issues(pending_assignee_email) WHERE pending_assignee_email IS NOT NULL;
             CREATE INDEX IF NOT EXISTS projects_pending_lead ON projects(pending_lead_email) WHERE pending_lead_email IS NOT NULL;
             -- The tick's wake-ups (`inbox::WAKE_SQL`, `triage::wake`) and the inbox cap
             -- (`inbox::CAP_SQL`, one person's open alerts newest first, after every new alert).
             CREATE INDEX IF NOT EXISTS notifications_snoozed ON notifications(snoozed_until) WHERE snoozed_until IS NOT NULL;
             CREATE INDEX IF NOT EXISTS notifications_open ON notifications(user_id, created_at) WHERE deleted_at IS NULL;
             CREATE INDEX IF NOT EXISTS issues_snoozed ON issues(snoozed_until) WHERE snoozed_until IS NOT NULL;",
        )?;
        conn.execute_batch(triage::LEAVE_TRIAGE_TRIGGER)?;
        crate::compat::db::migrate(conn)?;
        crate::auth::migrate(conn)?;
        crate::teams::migrate_member_count(conn)?;
        crate::account::migrate(conn)?;
        crate::audit::migrate(conn)?;
        crate::exports::migrate(conn)?;
        crate::members::migrate(conn)?;
        crate::calendar::migrate(conn)?;
        crate::cycles::migrate(conn)?;
        external_links::migrate(conn)?;
        crate::connections::migrate(conn)?;
        crate::github_app::migrate(conn)?;
        crate::github_issues::migrate(conn)?;
        crate::codehost_out::ensure(conn)?;
        crate::ai::migrate(conn)?;
        crate::triage_ai::migrate(conn)?;
        crate::captions::migrate(conn)?;
        crate::thread_summaries::migrate(conn)?;
        crate::agent::migrate(conn)?;
        crate::agent_apps::migrate(conn)?;
        crate::agent_identity::migrate(conn)?;
        crate::agent::local::migrate(conn)?;
        crate::agent_teams::migrate(conn)?;
        crate::agent_live::migrate(conn)?;
        crate::agent_activity::migrate(conn)?;
        crate::home::migrate(conn)?;
        crate::agent_instructions::migrate(conn)?;
        crate::agent_review::migrate(conn)?;
        crate::mcp_auth::migrate(conn)?;
        crate::automations::migrate(conn)?;
        crate::chat::migrate(conn)?;
        crate::chat::teams::migrate(conn)?;
        crate::support::migrate(conn)?;
        crate::monitoring::migrate(conn)?;
        crate::jira_sync::migrate(conn)?;
        crate::project_page::migrate(conn)?;
        lifecycle::migrate(conn)?;
        recurring::migrate(conn)?;
        crate::comments::migrate(conn)?;
        crate::imports::migrate(conn)?;
        crate::workspace::migrate(conn)?;
        crate::security::migrate(conn)?;
        crate::identity::migrate(conn)?;
        crate::launch::migrate(conn)?;
        crate::pulse::migrate(conn)?;
        crate::dashboards::migrate(conn)?;
        crate::analytics_feed::migrate(conn)?;
        crate::access::backfill_op_scopes(conn)?;
        crate::alerts::tracking::backfill(conn)?;
        // One-time upgrades: later writes already carry the right scope.
        if first_run_of(conn, "rescope_relation_ops")? {
            relations::rescope_relation_ops(conn)?;
        }
        if first_run_of(conn, "rescope_page_default_ops")? {
            crate::saved_views::rescope_default_ops(conn)?;
        }
        let label_usage_is_new = labels::migrate(conn)?;
        {
            // Every team has its locked Duplicate status (older databases get one now).
            let tx = conn.transaction()?;
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
            let mut ctx = Ctx::new("", Some("server"), now);
            workflow::backfill(&tx, &mut ctx)?;
            projects::backfill(&tx, &mut ctx)?;
            project_taxonomy::backfill(&tx, &mut ctx)?;
            labels::backfill(&tx, &mut ctx, label_usage_is_new)?;
            crate::cycles::backfill(&tx, &mut ctx)?;
            external_links::backfill(&tx, &mut ctx, link_sources_new)?;
            templates::backfill_sources(&tx, &mut ctx)?;
            triage::backfill(&tx, &mut ctx)?;
            if first_run_of(&tx, "number_unnamed_agents")? {
                crate::agent_identity::backfill(&tx, &mut ctx)?;
            }
            lifecycle::backfill_auto_archive(&tx, &mut ctx)?;
            archive::migrate(&tx)?;
            tx.commit()?;
        }
        Ok(())
    }

    /// A store over a migrated connection.
    fn over(conn: Connection, path: &str, key: Option<&str>) -> Self {
        let (events, _) = broadcast::channel(1024);
        // Uploaded files live next to the database: `tangent.db` -> `tangent-files/`.
        let files_dir = (path != ":memory:").then(|| {
            let p = std::path::Path::new(path);
            let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "tangent".into());
            p.with_file_name(format!("{stem}-files"))
        });
        Self { conn: Mutex::new(conn), events, work_changed: tokio::sync::watch::channel(()).0, live: Default::default(), clock: AtomicI64::new(0), files_dir: Mutex::new(files_dir), max_upload: AtomicUsize::new(DEFAULT_MAX_UPLOAD), allow_private_outbound: AtomicBool::new(crate::outbound::private_allowed_by_env()),
            github_api: Mutex::new(None),
            trusted_proxies: Default::default(),
            file_key: Mutex::new(key.map(crate::security::encryption::file_key)),
        }
    }

    /// The store's "now" in epoch ms: the system clock unless a test fixed it.
    pub fn now_ms(&self) -> i64 {
        match self.clock.load(Ordering::Relaxed) {
            0 => crate::time::system_ms(),
            ms => ms,
        }
    }

    /// Fix "now" (epoch ms) for every later write and tick; `None` returns to the system clock.
    pub fn set_now(&self, ms: Option<i64>) {
        self.clock.store(ms.unwrap_or(0), Ordering::Relaxed);
    }

    /// The fixed "now", if a test or the demo seed set one.
    pub fn fixed_now(&self) -> Option<i64> {
        Some(self.clock.load(Ordering::Relaxed)).filter(|ms| *ms != 0)
    }

    pub fn files_dir(&self) -> Option<PathBuf> {
        self.files_dir.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_files_dir(&self, dir: Option<PathBuf>) {
        *self.files_dir.lock().unwrap_or_else(|e| e.into_inner()) = dir;
    }

    pub fn max_upload(&self) -> usize {
        self.max_upload.load(Ordering::Relaxed)
    }

    pub fn set_max_upload(&self, bytes: usize) {
        self.max_upload.store(bytes, Ordering::Relaxed);
    }

    /// Whether admin-configured outbound URLs may reach private addresses (`outbound::guard`).
    pub fn allow_private_outbound(&self) -> bool {
        self.allow_private_outbound.load(Ordering::Relaxed)
    }

    pub fn set_allow_private_outbound(&self, allow: bool) {
        self.allow_private_outbound.store(allow, Ordering::Relaxed);
    }

    /// github.com's API address (`github_app::Host::public_github`).
    pub fn github_api(&self) -> String {
        self.github_api.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(|| "https://api.github.com".into())
    }

    /// Tests only: no setting, route or variable reaches it, so a token can't be sent elsewhere.
    pub fn set_github_api(&self, url: &str) {
        *self.github_api.lock().unwrap_or_else(|e| e.into_inner()) = Some(url.trim_end_matches('/').into());
    }

    /// The proxies whose `X-Forwarded-*` headers are believed (`audit::stamp_peer`).
    pub fn trusted_proxies(&self) -> Vec<crate::security::allowlist::Range> {
        self.trusted_proxies.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_trusted_proxies(&self, ranges: Vec<crate::security::allowlist::Range>) {
        *self.trusted_proxies.write().unwrap_or_else(|e| e.into_inner()) = ranges;
    }

    /// The key uploaded files are encrypted with, if any (`files.rs`).
    pub fn file_key(&self) -> Option<[u8; 32]> {
        *self.file_key.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Encrypt files uploaded from now on with `key` (set from the database key when the store
    /// opens; tests set one directly). Files stored before stay readable either way.
    pub fn set_file_key(&self, key: Option<[u8; 32]>) {
        *self.file_key.lock().unwrap_or_else(|e| e.into_inner()) = key;
    }

    /// An empty database in memory, for tests. Migrating one takes hundreds of statements, so a
    /// process does it once and hands out copies.
    pub fn open_memory() -> anyhow::Result<Self> {
        static EMPTY: Mutex<Option<Connection>> = Mutex::new(None);
        let mut conn = Connection::open_in_memory()?;
        {
            let mut empty = EMPTY.lock().unwrap_or_else(|e| e.into_inner());
            let empty = match &mut *empty {
                Some(ready) => ready,
                none => {
                    let mut first = Connection::open_in_memory()?;
                    Self::migrate(&mut first)?;
                    none.insert(first)
                }
            };
            rusqlite::backup::Backup::new(empty, &mut conn)?.step(-1)?;
        }
        // A setting of the connection, not of the database (`schema::MIGRATIONS`).
        conn.execute_batch("PRAGMA foreign_keys = ON")?;
        Ok(Self::over(conn, ":memory:", None))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run a read (or a write outside the op log, such as tokens) on the connection.
    pub fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> T) -> T {
        f(&self.lock())
    }

    pub fn user_count(&self) -> i64 {
        self.lock().query_row("SELECT COUNT(*) FROM users WHERE kind = 'person'", [], |r| r.get(0)).unwrap_or(0)
    }

    /// Create a user directly (outside the mutation path) and return its id.
    pub fn create_user(&self, name: &str, email: Option<&str>, color: &str) -> anyhow::Result<String> {
        let id = uuid::Uuid::new_v4().to_string();
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let mut ctx = Ctx::new(&id, None, self.now_ms());
        tx.execute("INSERT INTO users (id, name, email, color, created_at) VALUES (?1, ?2, ?3, ?4, ?5)", params![id, name, email, color, ctx.ts])?;
        crate::account::assign_handle(&tx, &id)?;
        record(&tx, &mut ctx, &schema::USERS, &id, None)?;
        tx.commit()?;
        drop(conn);
        let _ = self.events.send(Arc::new(ctx.ops));
        Ok(id)
    }

    /// Find or create a system user (the actor for an integration such as GitHub). System
    /// users have a fixed id, no email and no tokens: they cannot sign in, are not assignable
    /// and are left out of member lists.
    pub fn ensure_system_user(&self, id: &str, name: &str, color: &str) -> anyhow::Result<String> {
        let mut conn = self.lock();
        let exists: i64 = conn.query_row("SELECT COUNT(*) FROM users WHERE id = ?1", [id], |r| r.get(0))?;
        if exists > 0 {
            return Ok(id.to_string());
        }
        let tx = conn.transaction()?;
        let mut ctx = Ctx::new("", Some("server"), self.now_ms());
        tx.execute(
            "INSERT INTO users (id, name, email, color, created_at, kind) VALUES (?1, ?2, NULL, ?3, ?4, 'system')",
            params![id, name, color, ctx.ts],
        )?;
        record(&tx, &mut ctx, &schema::USERS, id, None)?;
        tx.commit()?;
        drop(conn);
        let _ = self.events.send(Arc::new(ctx.ops));
        Ok(id.to_string())
    }

    pub fn create_token(&self, user_id: &str, label: &str) -> anyhow::Result<String> {
        let token = format!("tangent_{}", uuid::Uuid::new_v4().simple());
        self.lock().execute(
            "INSERT INTO tokens (token_hash, user_id, label, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![hash_token(&token), user_id, label, now()],
        )?;
        Ok(token)
    }

    pub fn add_token(&self, user_id: &str, token: &str, label: &str) -> anyhow::Result<()> {
        self.lock().execute(
            "INSERT OR IGNORE INTO tokens (token_hash, user_id, label, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![hash_token(token), user_id, label, now()],
        )?;
        Ok(())
    }

    pub fn user_by_email(&self, email: &str) -> Option<String> {
        self.lock().query_row("SELECT id FROM users WHERE lower(email) = lower(?1)", [email], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn first_user(&self) -> Option<String> {
        self.lock().query_row("SELECT id FROM users WHERE kind = 'person' ORDER BY created_at LIMIT 1", [], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn authenticate(&self, token: &str) -> Option<String> {
        let conn = self.lock();
        let hash = hash_token(token);
        let user: Option<String> = conn
            // System users (integration actors) never sign in, even if a token exists for one.
            .query_row(
                // Scoped API keys work only on `/graphql` (`compat::keys`), never with full rights here.
                "SELECT t.user_id FROM tokens t JOIN users u ON u.id = t.user_id WHERE t.token_hash = ?1 AND u.kind = 'person' AND u.active = 1 \
                 AND NOT EXISTS (SELECT 1 FROM api_keys k WHERE k.token_hash = t.token_hash AND (k.scopes IS NOT NULL OR k.team_ids IS NOT NULL))",
                [&hash],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        // Sessions idle for 30 days lapse; others note this use (security/sessions.rs).
        let user = user?;
        crate::security::sessions::check_and_touch(&conn, &hash, self.now_ms()).ok()?.then_some(user)
    }

    pub fn user(&self, id: &str) -> Option<Json> {
        read_row(&self.lock(), &schema::USERS, id).ok().flatten()
    }

    /// Every row of every entity, private ones included. Server-internal (seeding, tests);
    /// clients get `bootstrap_for`.
    pub fn bootstrap(&self) -> anyhow::Result<Json> {
        self.bootstrap_inner(None, false, false)
    }

    /// The replica `viewer` may see: everything except other people's private rows and the
    /// teams hidden from them (`access::visible_team_ids`).
    pub fn bootstrap_for(&self, viewer: &str) -> anyhow::Result<Json> {
        self.bootstrap_inner(Some(viewer), false, false)
    }

    /// Whether `user` is an active person (not suspended or departed).
    pub fn is_active(&self, user: &str) -> bool {
        crate::auth::role_of(&self.lock(), user).ok().flatten().is_some()
    }

    /// What `user` may see (`access::Access::for_user`).
    pub fn access_for(&self, user: &str) -> anyhow::Result<crate::access::Access> {
        Ok(crate::access::Access::for_user(&self.lock(), user)?)
    }

    pub(crate) fn bootstrap_inner(&self, viewer: Option<&str>, compact_archive: bool, lean: bool) -> anyhow::Result<Json> {
        let conn = self.lock();
        let seq: i64 = conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0))?;
        let access = match viewer {
            Some(v) => crate::access::Access::for_user(&conn, v)?,
            None => crate::access::Access::server(),
        };
        let mut entities = Map::new();
        for e in schema::ENTITIES {
            let slim = if lean { crate::details::bootstrap(&conn, e, viewer)? } else { None };
            let rows = match (viewer, visibility_clause(e.name)) {
                _ if slim.is_some() => slim.unwrap_or_default(),
                _ if compact_archive && e.name == "issues" => archive::bootstrap(&conn)?,
                (Some(v), Some(clause)) => crate::compat::db::rows(&conn, e, clause, [v])?,
                _ => read_all(&conn, e)?,
            };
            let mut rows = access.filter_rows(&conn, e.name, rows)?;
            if lean {
                crate::details::strip_all(&mut rows);
            }
            entities.insert(e.name.to_string(), Json::Array(rows));
        }
        let mut out = json!({ "seq": seq, "entities": entities });
        if lean {
            out["lean"] = Json::Bool(true);
        }
        Ok(out)
    }

    /// Every op after `since`, private ones included. Server-internal (webhooks, tests).
    pub fn ops_since(&self, since: i64, limit: i64) -> anyhow::Result<Vec<Op>> {
        self.ops_inner(since, limit, None)
    }

    /// The ops after `since` that `viewer` may see.
    pub fn ops_for(&self, since: i64, limit: i64, viewer: &str) -> anyhow::Result<Vec<Op>> {
        self.ops_inner(since, limit, Some(viewer))
    }

    /// Reads pages of the log until `limit` ops the viewer may see are found or the log ends.
    fn ops_inner(&self, since: i64, limit: i64, viewer: Option<&str>) -> anyhow::Result<Vec<Op>> {
        let conn = self.lock();
        let access = match viewer {
            Some(v) => crate::access::Access::for_user(&conn, v)?,
            None => crate::access::Access::server(),
        };
        let mut out = vec![];
        let mut cursor = since;
        loop {
            let page = read_ops(&conn, cursor, limit, viewer)?;
            let full = page.len() as i64 == limit;
            let Some(end) = page.last().map(|o| o.seq) else { break };
            out.extend(page.into_iter().filter(|o| access.sees_op(o)).map(|o| access.redact_op(o)));
            cursor = end;
            if !full || out.len() as i64 >= limit {
                break;
            }
        }
        out.truncate(limit.max(0) as usize);
        Ok(out)
    }
}

fn read_ops(conn: &Connection, since: i64, limit: i64, viewer: Option<&str>) -> anyhow::Result<Vec<Op>> {
    {
        let mut stmt = conn.prepare_cached(
            "SELECT seq, entity, entity_id, kind, data, actor_id, client_id, mutation_id, created_at, audience, scope, agent_id FROM ops \
             WHERE seq > ?1 AND (?3 IS NULL OR audience IS NULL OR audience = ?3) ORDER BY seq LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![since, limit, viewer], |r| {
            let data: Option<String> = r.get(4)?;
            Ok(Op {
                seq: r.get(0)?,
                entity: r.get(1)?,
                id: r.get(2)?,
                kind: r.get(3)?,
                data: data.and_then(|d| serde_json::from_str(&d).ok()),
                actor_id: r.get(5)?,
                client_id: r.get(6)?,
                mutation_id: r.get(7)?,
                created_at: r.get(8)?,
                audience: r.get(9)?,
                scope: r.get(10)?,
                agent_id: r.get(11)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// Client ids only a server connector writes with ([`Store::mutate_connector`]): Jira, the
/// importers, Slack, Gong, the code hosts, the support sidebars, Sentry and the monitoring
/// connectors (whose vendor ids are link sources, never client ids). `mutate` drops them, so a
/// connector's own writes can only come from `mutate_connector`.
pub const CONNECTOR_IDS: &[&str] = &[
    crate::jira_sync::CLIENT_ID,
    crate::imports::CLIENT_ID,
    crate::chat::slack::CLIENT_ID,
    crate::chat::teams::CLIENT_ID,
    crate::chat::discord::CLIENT_ID,
    crate::gong::PROVIDER,
    crate::github_app::PROVIDER,
    crate::github_issues::CLIENT_ID,
    crate::gitlab::PROVIDER,
    crate::origin::PROVIDER,
    "bitbucket",
    "codehost",
    "zendesk",
    "intercom",
    "front",
    "salesforce",
    crate::monitoring::SENTRY_CLIENT_ID,
    crate::monitoring::CLIENT_ID,
];

/// Client ids the server writes with on its own paths, besides the connectors': the
/// GraphQL API, MCP, automations, Asks intake, inbound hooks, agent sessions and the
/// server itself. A request (`/api/mutate`) that sends any reserved id is an ordinary write.
pub const SERVER_CLIENT_IDS: &[&str] = &[crate::compat::mutation::CLIENT_ID, "mcp", crate::automations::CLIENT, "asks", "inbound", "agent-session", "server", "agent"];

/// Whether a request may not claim `client_id` (it belongs to a connector or the server).
pub fn reserved_client_id(client_id: &str) -> bool {
    CONNECTOR_IDS.contains(&client_id) || SERVER_CLIENT_IDS.contains(&client_id)
}

impl Store {

    /// Apply a batch of mutations in one transaction. Broadcasts the resulting ops.
    pub fn mutate(&self, actor_id: &str, client_id: Option<&str>, mutations: &[Mutation]) -> Result<Vec<Op>, MutationError> {
        self.mutate_from(actor_id, client_id, mutations, crate::audit::Origin::default())
    }

    /// `mutate`, knowing where the request came from (for the audit log).
    pub fn mutate_from(&self, actor_id: &str, client_id: Option<&str>, mutations: &[Mutation], origin: crate::audit::Origin) -> Result<Vec<Op>, MutationError> {
        self.mutate_via(actor_id, client_id, mutations, origin, None)
    }

    /// A write a client sent (`/api/mutate`): a reserved client id ([`reserved_client_id`]) is
    /// dropped, so the request is an ordinary write and never passes as a connector's or the
    /// server's own (no skipped notifications, rules or pushes, no connector issue source).
    pub fn mutate_request(&self, actor_id: &str, client_id: Option<&str>, mutations: &[Mutation], origin: crate::audit::Origin) -> Result<Vec<Op>, MutationError> {
        let client_id = client_id.filter(|c| !reserved_client_id(c));
        self.write_batch(actor_id, client_id, None, mutations, origin, None)
    }

    /// `mutate_from`, through an app a person's OAuth grant acts for (`Ctx::via`). A client id
    /// reserved for a connector ([`CONNECTOR_IDS`]) is dropped: such a request is an ordinary
    /// write, so it can't pass as the connector's own.
    pub fn mutate_via(&self, actor_id: &str, client_id: Option<&str>, mutations: &[Mutation], origin: crate::audit::Origin, via: Option<Json>) -> Result<Vec<Op>, MutationError> {
        let client_id = client_id.filter(|c| !CONNECTOR_IDS.contains(c));
        self.write_batch(actor_id, client_id, None, mutations, origin, via)
    }

    /// A connector's write (Jira sync): carries the connector's client id in the op log and
    /// sets `Ctx::connector`, which only the server can do.
    pub fn mutate_connector(&self, actor_id: &str, connector: &'static str, mutations: &[Mutation]) -> Result<Vec<Op>, MutationError> {
        self.write_batch(actor_id, Some(connector), Some(connector), mutations, crate::audit::Origin::default(), None)
    }

    /// A person's write that the Tangent agent made for them (an AI page edit): the person's
    /// access applies, and the page revisions it makes are the agent's (`agent_id`, kind
    /// `agent`) in the same transaction, so everyone told about the write sees the agent at once.
    pub fn mutate_by_agent(&self, actor_id: &str, client_id: Option<&str>, agent_id: &str, mutations: &[Mutation]) -> Result<Vec<Op>, MutationError> {
        self.write_batch_full(actor_id, client_id, None, mutations, crate::audit::Origin::default(), None, Some(agent_id))
    }

    fn write_batch(&self, actor_id: &str, client_id: Option<&str>, connector: Option<&str>, mutations: &[Mutation], origin: crate::audit::Origin, via: Option<Json>) -> Result<Vec<Op>, MutationError> {
        self.write_batch_full(actor_id, client_id, connector, mutations, origin, via, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn write_batch_full(
        &self,
        actor_id: &str,
        client_id: Option<&str>,
        connector: Option<&str>,
        mutations: &[Mutation],
        origin: crate::audit::Origin,
        via: Option<Json>,
        revision_agent: Option<&str>,
    ) -> Result<Vec<Op>, MutationError> {
        let internal = |e: rusqlite::Error| MutationError { mutation_id: None, message: format!("database error: {e}") };
        let ops = {
            let mut conn = self.lock();
            let tx = conn.transaction().map_err(internal)?;
            let mut ctx = Ctx::new(actor_id, client_id, self.now_ms());
            ctx.origin = origin;
            ctx.via = via;
            ctx.connector = connector;
            ctx.revision_agent = revision_agent;
            if !mutations.is_empty() {
                crate::agent_identity::sign_unnamed(&tx, &mut ctx).map_err(internal)?;
            }
            for m in mutations {
                apply(&tx, &mut ctx, m)?;
            }
            finish_batch(&tx, &mut ctx).map_err(internal)?;
            tx.commit().map_err(internal)?;
            ctx.ops
        };
        if !ops.is_empty() {
            let _ = self.events.send(Arc::new(ops.clone()));
        }
        Ok(ops)
    }

    /// `mutate`, with the mutations worked out from the database inside the same transaction,
    /// so nothing can change between reading a row and writing it back (read-modify-write).
    /// `plan` returning no mutations writes nothing.
    pub fn mutate_computed(
        &self,
        actor_id: &str,
        client_id: Option<&str>,
        plan: impl FnOnce(&Connection) -> rusqlite::Result<Vec<Mutation>>,
    ) -> Result<Vec<Op>, MutationError> {
        self.mutate_computed_with(actor_id, client_id, plan, |_, _| Ok(()))
    }

    /// Server-only metadata that must be restored before end-of-batch scheduling.
    pub(crate) fn mutate_computed_with(
        &self,
        actor_id: &str,
        client_id: Option<&str>,
        plan: impl FnOnce(&Connection) -> rusqlite::Result<Vec<Mutation>>,
        after_apply: impl FnOnce(&Transaction<'_>, &mut Ctx<'_>) -> rusqlite::Result<()>,
    ) -> Result<Vec<Op>, MutationError> {
        let internal = |e: rusqlite::Error| MutationError { mutation_id: None, message: format!("database error: {e}") };
        let ops = {
            let mut conn = self.lock();
            let tx = conn.transaction().map_err(internal)?;
            let mutations = plan(&tx).map_err(internal)?;
            if mutations.is_empty() {
                return Ok(vec![]);
            }
            let mut ctx = Ctx::new(actor_id, client_id, self.now_ms());
            // Server code only (never a request): a connector's id marks its own writes.
            ctx.connector = client_id.filter(|c| CONNECTOR_IDS.contains(c));
            crate::agent_identity::sign_unnamed(&tx, &mut ctx).map_err(internal)?;
            for m in &mutations {
                apply(&tx, &mut ctx, m)?;
            }
            after_apply(&tx, &mut ctx).map_err(internal)?;
            finish_batch(&tx, &mut ctx).map_err(internal)?;
            tx.commit().map_err(internal)?;
            ctx.ops
        };
        if !ops.is_empty() {
            let _ = self.events.send(Arc::new(ops.clone()));
        }
        Ok(ops)
    }

    /// A server-side write that skips mutation validation, for rows only the server owns
    /// (GitHub installations). `f` records its own ops with `record`; they are broadcast
    /// like any other batch.
    pub(crate) fn write_internal<T>(&self, actor_id: &str, f: impl FnOnce(&Transaction<'_>, &mut Ctx<'_>) -> rusqlite::Result<T>) -> anyhow::Result<T> {
        let (out, ops) = {
            let mut conn = self.lock();
            let tx = conn.transaction()?;
            let mut ctx = Ctx::new(actor_id, Some("server"), self.now_ms());
            let out = f(&tx, &mut ctx)?;
            tx.commit()?;
            (out, ctx.ops)
        };
        if !ops.is_empty() {
            let _ = self.events.send(Arc::new(ops));
        }
        Ok(out)
    }

    /// `write_internal` that commits only when `f` returns `Ok(Ok(_))`; an `Ok(Err(_))` (a
    /// refusal, such as a guard in member administration) rolls everything back.
    pub(crate) fn write_internal_try<T, E>(
        &self,
        actor_id: &str,
        f: impl FnOnce(&Transaction<'_>, &mut Ctx<'_>) -> rusqlite::Result<Result<T, E>>,
    ) -> anyhow::Result<Result<T, E>> {
        let (out, ops) = {
            let mut conn = self.lock();
            let tx = conn.transaction()?;
            let mut ctx = Ctx::new(actor_id, Some("server"), self.now_ms());
            match f(&tx, &mut ctx)? {
                Ok(v) => {
                    tx.commit()?;
                    (Ok(v), ctx.ops)
                }
                Err(e) => (Err(e), vec![]),
            }
        };
        if !ops.is_empty() {
            let _ = self.events.send(Arc::new(ops));
        }
        Ok(out)
    }

    /// Periodic server work: keep upcoming cycles generated and roll over ended cycles.
    /// Idempotent: a second tick at the same "now" changes nothing.
    pub fn tick(&self) -> anyhow::Result<Vec<Op>> {
        let ops = {
            let mut conn = self.lock();
            let tx = conn.transaction()?;
            let mut ctx = Ctx::new("", Some("server"), self.now_ms());
            // TEAM-06: a scheduled workspace deletion that is due wipes everything, files too.
            if let Some(blobs) = crate::workspace::tick(&tx, &mut ctx)? {
                tx.commit()?;
                drop(conn);
                if let Some(dir) = self.files_dir() {
                    crate::files::remove_blobs(&dir, &blobs, self.file_key());
                }
                return Ok(vec![]);
            }
            crate::cycles::tick(&tx, &mut ctx)?;
            // Sessions idle for 30 days lapse, and their open sync sockets close (SEC-09).
            crate::security::sessions::sweep(&tx, ctx.now_ms)?;
            projects::purge(&tx, &mut ctx)?;
            crate::releases::purge(&tx, &mut ctx)?;
            lifecycle::purge_trash(&tx, &mut ctx)?;
            recurring::tick(&tx, &mut ctx)?;
            lifecycle::auto_close(&tx, &mut ctx)?;
            lifecycle::auto_archive(&tx, &mut ctx)?;
            lifecycle::archive_cycles(&tx, &mut ctx)?;
            projects::auto_archive(&tx, &mut ctx)?;
            crate::project_updates::tick(&tx, &mut ctx)?;
            crate::initiatives::tick(&tx, &mut ctx)?;
            crate::pulse::tick(&tx, &mut ctx)?; // INBOX-23: update digests
            drafts::purge(&tx, &mut ctx)?;
            reminders::fire(&tx, &mut ctx)?;
            crate::inbox::wake_snoozed(&tx, &mut ctx)?;
            crate::reviews::tick(&tx, &mut ctx)?;
            crate::agent_apps::tick(&tx, &mut ctx)?;
            crate::teams::purge(&tx, &mut ctx)?;
            crate::invite_assign::sweep(&tx, &mut ctx)?;
            triage::wake(&tx, &mut ctx)?;
            crate::codehost::prune_events(&tx, ctx.now_ms)?;
            crate::chat::prune_seen_events(&tx, ctx.now_ms)?;
            crate::notify_delivery::prune(&tx, ctx.now_ms)?;
            crate::doc_collab::prune(&tx, ctx.now_ms)?;
            crate::intake_addresses::drop_orphaned(&tx)?;
            crate::mcp_auth::prune(&tx, &mut ctx)?;
            // INS-18: the hourly spreadsheet copy, last so this tick's own ops count next hour.
            crate::analytics_feed::tick(&tx, &mut ctx)?;
            tx.commit()?;
            ctx.ops
        };
        if !ops.is_empty() {
            let _ = self.events.send(Arc::new(ops.clone()));
        }
        Ok(ops)
    }
}

/// Work that runs once per batch, after every mutation applied: default workflow states for
/// teams created without any, and cycle generation for teams whose settings changed.
fn finish_batch(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    for (team_id, mid) in std::mem::take(&mut ctx.created_teams) {
        crate::auth::add_creator_membership(tx, ctx, &team_id, mid.as_deref())?;
        let count: i64 = tx.query_row("SELECT COUNT(*) FROM workflow_states WHERE team_id = ?1", [&team_id], |r| r.get(0))?;
        if count == 0 {
            for (i, (name, ty, color)) in crate::seed::DEFAULT_STATES.iter().enumerate() {
                let id = uuid::Uuid::new_v4().to_string();
                let locked = *name == workflow::DUPLICATE_STATE;
                tx.execute(
                    "INSERT INTO workflow_states (id, team_id, name, type, color, position, locked) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![id, team_id, name, ty, color, i as f64, locked],
                )?;
                record(tx, ctx, &schema::WORKFLOW_STATES, &id, mid.as_deref())?;
            }
        }
        // Teams copied from another (or seeded) bring their own states: lock their Duplicate.
        workflow::ensure_duplicate_state(tx, ctx, &team_id, mid.as_deref())?;
        triage::after_team_created(tx, ctx, &team_id, mid.as_deref())?;
    }
    relations::finish_batch(tx, ctx)?;
    let teams = std::mem::take(&mut ctx.cycle_teams);
    crate::cycles::finish_batch(tx, ctx, teams)
}

/// Append the current state of a row to the op log (an upsert, or a delete when it is gone).
pub(crate) fn record(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, entity: &Entity, id: &str, mutation_id: Option<&str>) -> rusqlite::Result<()> {
    record_full(tx, ctx, entity, id, mutation_id, None)
}

/// `record`, knowing who could see the row before this change (`prev`). That matters twice:
/// a deleted private row's op goes only to its old audience, and a row that turns private
/// (a view that stops being shared) first gets a public delete so other replicas drop it.
pub(crate) fn record_full(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    entity: &Entity,
    id: &str,
    mutation_id: Option<&str>,
    prev: Option<Option<String>>,
) -> rusqlite::Result<()> {
    let data = read_row(tx, entity, id)?;
    let audience = match &data {
        Some(d) => audience_of(entity.name, d),
        None => prev.clone().flatten(),
    };
    if data.is_some() && audience.is_some() && prev == Some(None) {
        push_op(tx, ctx, entity, id, mutation_id, None, None)?;
    }
    push_op(tx, ctx, entity, id, mutation_id, data, audience)
}

pub(crate) fn push_op(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    entity: &Entity,
    id: &str,
    mutation_id: Option<&str>,
    data: Option<Json>,
    audience: Option<String>,
) -> rusqlite::Result<()> {
    let scope = crate::access::op_scope(tx, entity, id, data.as_ref())?;
    let client_id = ctx.client_id.map(str::to_string);
    insert_op(tx, ctx, entity, id, mutation_id, data, audience, scope, client_id)
}

/// An op for one person only, outside any mutation: a row they can now see (`Some`) or can no
/// longer see (`None`). Sent by `access::resync_users`; `client_id` is "access".
pub(crate) fn push_access_op(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, entity: &Entity, id: &str, data: Option<Json>, user: &str) -> rusqlite::Result<()> {
    // The audience alone decides who gets it.
    insert_op(tx, ctx, entity, id, None, data, Some(user.to_string()), Some("all".into()), Some("access".into()))
}

#[allow(clippy::too_many_arguments)]
fn insert_op(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    entity: &Entity,
    id: &str,
    mutation_id: Option<&str>,
    data: Option<Json>,
    audience: Option<String>,
    scope: Option<String>,
    client_id: Option<String>,
) -> rusqlite::Result<()> {
    let kind = if data.is_some() { "upsert" } else { "delete" };
    if entity.name == "issues" {
        crate::project_page::note_issue_op(tx, id, data.as_ref())?;
    }
    let data_text = data.as_ref().map(|d| d.to_string());
    let actor = (!ctx.actor_id.is_empty()).then_some(ctx.actor_id);
    let agent_id = ctx.agent_id().map(str::to_string);
    tx.execute(
        "INSERT INTO ops (entity, entity_id, kind, data, actor_id, client_id, mutation_id, created_at, audience, scope, agent_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![entity.name, id, kind, data_text, actor, client_id, mutation_id, ctx.ts, audience, scope, agent_id],
    )?;
    ctx.ops.push(Op {
        seq: tx.last_insert_rowid(),
        entity: entity.name.to_string(),
        id: id.to_string(),
        kind: kind.to_string(),
        data,
        actor_id: actor.map(str::to_string),
        client_id,
        mutation_id: mutation_id.map(str::to_string),
        created_at: ctx.ts.clone(),
        agent_id,
        audience,
        scope,
    });
    Ok(())
}

/// Delete a row and everything that depends on it (per `schema::dependents`), recording an
/// op for each row removed or changed, children first.
pub(crate) fn delete_cascading(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, entity: &Entity, id: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    // Already removed by an earlier cascade in this delete (a reply under a deleted root).
    let Some(row) = read_row(tx, entity, id)? else { return Ok(()) };
    for (child, column, action) in schema::dependents(entity.name) {
        let mut stmt = tx.prepare(&format!("SELECT id FROM {} WHERE {column} = ?1", child.name))?;
        let ids: Vec<String> = stmt.query_map([id], |r| r.get(0))?.collect::<Result<_, _>>()?;
        drop(stmt);
        for child_id in ids {
            match action {
                schema::OnDelete::Cascade => delete_cascading(tx, ctx, child, &child_id, mid)?,
                schema::OnDelete::SetNull => {
                    tx.execute(&format!("UPDATE {} SET {column} = NULL WHERE id = ?1", child.name), [&child_id])?;
                    record(tx, ctx, child, &child_id, mid)?;
                }
            }
        }
    }
    crate::store::structure::forget_references(tx, ctx, entity, id, mid)?;
    let presets = if entity.name == "labels" { Some(labels::before_delete(tx, id)?) } else { None };
    let prev = Some(audience_of(entity.name, &row));
    tx.execute(&format!("DELETE FROM {} WHERE id = ?1", entity.name), [id])?;
    if let Some(p) = presets {
        labels::after_delete(tx, p)?;
    }
    record_full(tx, ctx, entity, id, mid, prev)
}

pub(crate) fn state_type(tx: &Transaction<'_>, state_id: &str) -> rusqlite::Result<Option<(String, String)>> {
    tx.query_row("SELECT team_id, type FROM workflow_states WHERE id = ?1", [state_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()
}

/// A server-driven write through the same checks and hooks as a client's (`apply`), inside a
/// transaction the caller owns (invite_assign.rs).
pub(crate) fn apply_internal(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation) -> Result<(), MutationError> {
    apply(tx, ctx, m)
}

/// A write made by the "Tangent" system user in its own savepoint, as rules make theirs
/// (releases.rs status automations). False when it was refused; the rest goes on.
pub(crate) fn apply_as_system(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation) -> rusqlite::Result<bool> {
    lifecycle::system_user(tx, ctx)?;
    lifecycle::apply_as(tx, ctx, lifecycle::SYSTEM_USER, None, m)
}

fn apply(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation) -> Result<(), MutationError> {
    let r = apply_one(tx, ctx, m);
    // Whatever happened, nothing this write noted for its own after-write hooks outlives it.
    crate::subteams::forget_found(m);
    r
}

fn apply_one(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) };
    let Some(entity) = schema::entity(&m.entity) else { return fail(m, format!("unknown entity '{}'", m.entity)) };
    if entity.name == "users" && m.kind != "update" {
        return fail(m, "users are managed by the server");
    }
    if entity.name == "agent_identities" {
        return fail(m, "agents describe themselves with the MCP tool introduce_yourself");
    }
    if entity.name == "agent_teams" {
        return fail(m, "agents join and leave teams themselves, with the MCP tools join_team and leave_team");
    }
    if entity.name == "github_installations" {
        return fail(m, "GitHub installations are managed by the GitHub connector");
    }
    if entity.name == "cycle_snapshots" {
        return fail(m, "cycle progress is recorded by the server");
    }
    if entity.name == "media_captions" {
        return fail(m, "captions change through /api/files/{id}/captions");
    }
    if entity.name == "workspace" {
        return fail(m, "workspace settings change through /api/workspace");
    }
    if entity.name == "notifications" && m.kind == "create" {
        return fail(m, "notifications are created by the server");
    }
    if m.id.is_empty() || m.id.len() > 64 {
        return fail(m, "id must be 1-64 characters");
    }
    for (k, v) in &m.data {
        let Some(f) = entity.field(k) else { return fail(m, format!("unknown field '{k}' on {}", entity.name)) };
        // Only a server-side import may request a source cycle number.
        let source_number = entity.name == "cycles" && m.kind == "create" && k == "number" && ctx.connector == Some(crate::imports::CLIENT_ID);
        if !f.writable && !source_number {
            return fail(m, format!("field '{k}' is read-only"));
        }
        if !type_ok(f.kind, v) {
            return fail(m, format!("field '{k}' has the wrong type"));
        }
    }

    let mut data = m.data.clone();
    crate::auth::before_write(tx, ctx, m, entity, &mut data)?;
    crate::teams::before_write(tx, ctx, m, entity, &mut data)?;
    crate::subteams::before_write(tx, ctx, m, entity, &mut data)?;
    crate::invite_assign::before_write(tx, ctx, m, entity, &mut data)?;
    crate::issue_sharing::before_write(tx, ctx, m, entity, &mut data)?;
    crate::thread_summaries::before_write(tx, ctx, m, entity, &data)?;
    rules::before_write(tx, ctx, m, entity, &mut data)?;
    crate::agent_apps::before_write(tx, ctx, m, entity, &mut data)?;
    if entity.name == "issues" {
        crate::agent_delegate::before_write(tx, ctx, m, &mut data)?;
    }
    if entity.name == "issues" && m.kind == "update" {
        lifecycle::clear_outside_assignee(tx, m, &mut data)?;
    }
    crate::access::check_write(tx, ctx, m, entity, &data)?;
    projects::check_archived_hosts(tx, m, entity, &data)?;
    crate::jira_sync::guard_write(tx, ctx, m, entity, &data)?;
    crate::github_issues::guard_write(tx, ctx, m, entity, &data)?;
    // Keep access notifications in the same transaction as the team change.
    let app_access = if entity.name == "teams" && (m.kind != "update" || data.contains_key("private") || data.contains_key("deleted_at")) {
        crate::compat::webhook_streams::watching_apps(tx).map_err(db)?
    } else {
        vec![]
    };
    match m.kind.as_str() {
        "create" => {
            for f in entity.fields.iter().filter(|f| f.required) {
                if data.get(f.name).is_none_or(Json::is_null) {
                    return fail(m, format!("field '{}' is required", f.name));
                }
            }
            before_create(tx, ctx, m, entity, &mut data)?;
            if crate::agent_identity::AUTHORED.contains(&entity.name)
                && let Some(agent) = ctx.agent_id()
            {
                data.insert("agent_id".into(), json!(agent));
            }
            let mut cols = vec!["id".to_string()];
            let mut vals = vec![Value::Text(m.id.clone())];
            for (k, v) in &data {
                let kind = entity.field(k).map(|f| f.kind).unwrap_or(Kind::Text);
                cols.push(k.clone());
                vals.push(json_to_sql(kind, v));
            }
            let placeholders: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
            let sql = format!("INSERT INTO {} ({}) VALUES ({})", entity.name, cols.join(", "), placeholders.join(", "));
            tx.execute(&sql, params_from_iter(vals)).map_err(db)?;
            record(tx, ctx, entity, &m.id, m.mutation_id.as_deref()).map_err(db)?;
            crate::inbox::after_write(tx, ctx, m, entity, None).map_err(db)?;
            crate::project_updates::after_write(tx, ctx, m, entity, None).map_err(db)?;
            crate::initiatives::after_write(tx, ctx, m, entity, None).map_err(db)?;
            crate::customers::after_write(tx, ctx, m, entity, None).map_err(db)?;
            crate::documents::after_write(tx, ctx, m, entity, None).map_err(db)?;
            crate::access::after_write(tx, ctx, m, entity, None).map_err(db)?;
            crate::issue_sharing::after_write(tx, ctx, m, entity, None)?;
            crate::subteams::after_write(tx, ctx, m, entity, None)?;
            relations::after_write(tx, ctx, m, entity, None).map_err(db)?;
            triage::after_write(tx, ctx, m, entity, None).map_err(db)?;
            project_templates::after_create(tx, ctx, m, entity)?;
            rules::after_write(tx, ctx, m, entity, None)?;
            crate::agent_apps::after_write(tx, ctx, m, entity, None)?;
            crate::releases::after_write(tx, ctx, m, entity, None)?;
            crate::reviews::after_write(tx, ctx, entity, None)?;
        }
        "update" => {
            let Some(before) = read_row(tx, entity, &m.id).map_err(db)? else {
                return fail(m, format!("{} '{}' does not exist", entity.name, m.id));
            };
            for f in entity.fields.iter().filter(|f| f.required) {
                if data.get(f.name).is_some_and(Json::is_null) {
                    return fail(m, format!("field '{}' cannot be cleared", f.name));
                }
            }
            before_update(tx, ctx, m, entity, &before, &mut data)?;
            if data.is_empty() {
                return Ok(());
            }
            let mut sets = vec![];
            let mut vals = vec![];
            for (i, (k, v)) in data.iter().enumerate() {
                let kind = entity.field(k).map(|f| f.kind).unwrap_or(Kind::Text);
                sets.push(format!("{k} = ?{}", i + 1));
                vals.push(json_to_sql(kind, v));
            }
            vals.push(Value::Text(m.id.clone()));
            let sql = format!("UPDATE {} SET {} WHERE id = ?{}", entity.name, sets.join(", "), vals.len());
            tx.execute(&sql, params_from_iter(vals)).map_err(db)?;
            let prev = audience_of(entity.name, &before);
            record_full(tx, ctx, entity, &m.id, m.mutation_id.as_deref(), Some(prev)).map_err(db)?;
            crate::inbox::after_write(tx, ctx, m, entity, Some(&before)).map_err(db)?;
            crate::project_updates::after_write(tx, ctx, m, entity, Some(&before)).map_err(db)?;
            crate::initiatives::after_write(tx, ctx, m, entity, Some(&before)).map_err(db)?;
            crate::customers::after_write(tx, ctx, m, entity, Some(&before)).map_err(db)?;
            crate::documents::after_write(tx, ctx, m, entity, Some(&before)).map_err(db)?;
            crate::access::after_write(tx, ctx, m, entity, Some(&before)).map_err(db)?;
            crate::issue_sharing::after_write(tx, ctx, m, entity, Some(&before))?;
            crate::subteams::after_write(tx, ctx, m, entity, Some(&before))?;
            if entity.name == "teams" {
                project_taxonomy::after_team_update(tx, ctx, m, &before)?;  // PROJ-24
            }
            relations::after_write(tx, ctx, m, entity, Some(&before)).map_err(db)?;
            if entity.name == "issues" {
                lifecycle::after_issue_update(tx, ctx, &before).map_err(db)?;
                lifecycle::move_sub_issues(tx, ctx, m, &before)?;
            }
            rules::after_write(tx, ctx, m, entity, Some(&before))?;
            crate::agent_apps::after_write(tx, ctx, m, entity, Some(&before))?;
            crate::releases::after_write(tx, ctx, m, entity, Some(&before))?;
            crate::reviews::after_write(tx, ctx, entity, Some(&before))?;
            crate::team_home::after_place_change(tx, ctx, m, entity, &before).map_err(db)?;
        }
        "delete" => {
            let Some(before) = read_row(tx, entity, &m.id).map_err(db)? else {
                return Ok(()); // idempotent
            };
            before_delete(tx, ctx, m, entity, &before)?;
            project_taxonomy::before_delete(tx, ctx, m, entity, &before)?;
            crate::documents::before_delete(tx, ctx, m, entity, &before)?;
            relations::before_issue_delete(ctx, m, entity, &before);
            // Children first, each recorded, so replicas stay in step with ON DELETE rules.
            delete_cascading(tx, ctx, entity, &m.id, m.mutation_id.as_deref()).map_err(db)?;
            crate::project_updates::after_delete(tx, ctx, m, entity, &before).map_err(db)?;
            crate::initiatives::after_delete(tx, ctx, m, entity, &before).map_err(db)?;
            crate::documents::after_write(tx, ctx, m, entity, Some(&before)).map_err(db)?;
            if entity.name == "rules" {
                rules::after_write(tx, ctx, m, entity, Some(&before))?;
            }
            if entity.name == "initiative_projects" {
                crate::project_views::after_initiative_link(tx, ctx, &before, false, m.mutation_id.as_deref()).map_err(db)?;
            }
            if entity.name == "issue_releases" {
                crate::releases::after_write(tx, ctx, m, entity, Some(&before))?;
            }
            if entity.name == "project_relations" {
                crate::project_views::after_relation_change(tx, ctx, &before, false, m.mutation_id.as_deref()).map_err(db)?;
            }
            crate::access::after_write(tx, ctx, m, entity, Some(&before)).map_err(db)?;
            crate::issue_sharing::after_write(tx, ctx, m, entity, Some(&before))?;
            crate::subteams::after_write(tx, ctx, m, entity, Some(&before))?;
        }
        other => return fail(m, format!("unknown mutation kind '{other}'")),
    }
    for (client, before) in app_access {
        crate::compat::webhook_streams::app_teams_changed(tx, &client, Some(before)).map_err(db)?;
    }
    Ok(())
}

fn friendly_db_error(e: &rusqlite::Error) -> String {
    let s = e.to_string();
    if s.contains("FOREIGN KEY") {
        "a referenced record does not exist".into()
    } else if s.contains("UNIQUE") {
        "a record with that value already exists".into()
    } else if s.contains("NOT NULL") {
        "a required field cannot be empty".into()
    } else {
        format!("database error: {s}")
    }
}

fn str_field<'a>(data: &'a Map<String, Json>, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Json::as_str)
}

/// The value a field will have after this change: the new value if sent, else the old one.
fn merged<'a>(data: &'a Map<String, Json>, before: Option<&'a Json>, key: &str) -> Option<&'a Json> {
    match data.get(key) {
        Some(v) => Some(v),
        None => before.and_then(|b| b.get(key)),
    }
}

/// Validate a team key and that no other team uses it, now or as a former key.
fn check_team_key(tx: &Transaction<'_>, m: &Mutation, team_id: &str, key: &str) -> Result<String, MutationError> {
    let key = key.to_uppercase();
    if key.is_empty() || key.len() > 7 || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
        return fail(m, "team key must be 1-7 letters or digits");
    }
    let taken: Option<String> = tx
        .query_row(
            "SELECT name FROM teams WHERE id != ?2 AND (key = ?1 OR EXISTS (SELECT 1 FROM json_each(teams.previous_keys) WHERE value = ?1))",
            params![key, team_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) })?;
    if let Some(name) = taken {
        return fail(m, format!("team key '{key}' is already used by {name}"));
    }
    Ok(key)
}

/// Team settings: (field, min, max). These columns have defaults and cannot be cleared.
const TEAM_SETTINGS: &[(&str, i64, i64)] =
    &[("cycle_duration_weeks", 1, 8), ("cycle_start_day", 0, 6), ("cycle_cooldown_weeks", 0, 4), ("upcoming_cycle_count", 1, 15)];

fn check_team_settings(ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    for (field, min, max) in TEAM_SETTINGS {
        match data.get(*field) {
            None => {}
            Some(Json::Null) => return fail(m, format!("field '{field}' cannot be cleared")),
            Some(v) => {
                let n = v.as_i64().unwrap_or(-1);
                if !(*min..=*max).contains(&n) {
                    return fail(m, format!("{field} must be {min}-{max}"));
                }
            }
        }
    }
    if let Some(v) = data.get("cycles_enabled") {
        if v.is_null() {
            return fail(m, "field 'cycles_enabled' cannot be cleared");
        }
        let on = v.as_bool().unwrap_or_else(|| v.as_i64() == Some(1));
        data.insert("cycles_enabled".into(), Json::Bool(on));
        // A new team that starts without cycles did not switch them off. A sub-team has its
        // parent's answer already (subteams.rs).
        data.entry("cycles_off").or_insert(Json::Bool(!on && m.kind == "update"));
    }
    match data.get("timezone") {
        Some(Json::Null) => return fail(m, "field 'timezone' cannot be cleared"),
        Some(Json::String(tz)) if tz.trim().is_empty() || tz.len() > 64 => return fail(m, "timezone must be an IANA name such as Europe/Zurich"),
        _ => {}
    }
    if TEAM_SETTINGS.iter().any(|(f, _, _)| data.contains_key(*f)) || data.contains_key("cycles_enabled") {
        ctx.cycle_teams.push(m.id.clone());
    }
    Ok(())
}

/// Whether `id` is a system user (an integration actor such as GitHub).
fn is_system_user(tx: &Transaction<'_>, id: &str) -> rusqlite::Result<bool> {
    let n: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE id = ?1 AND kind = 'system'", [id], |r| r.get(0))?;
    Ok(n > 0)
}

/// `teams.github_pr_states`: an object whose keys are pull request stages and whose values
/// are a workflow state id of this team, or null for "do nothing".
fn check_pr_states(tx: &Transaction<'_>, m: &Mutation, team_id: &str, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) };
    match data.get("github_pr_states") {
        None => Ok(()),
        Some(Json::Null) => {
            data.insert("github_pr_states".into(), json!({}));
            Ok(())
        }
        Some(Json::Object(map)) => {
            for (stage, state) in map {
                // Per-target-branch overrides (codehost.rs).
                if stage == "branches" {
                    let mut valid = |id: &str| state_type(tx, id).map(|s| s.is_some_and(|(t, _)| t == team_id));
                    if let Err(msg) = crate::codehost::check_branch_rules(state, &mut valid).map_err(db)? {
                        return fail(m, msg);
                    }
                    continue;
                }
                if !schema::PR_STAGES.contains(&stage.as_str()) {
                    return fail(m, format!("github_pr_states keys must be among {}", schema::PR_STAGES.join(", ")));
                }
                match state {
                    Json::Null => {}
                    Json::String(id) => match state_type(tx, id).map_err(db)? {
                        Some((t, _)) if t == team_id => {}
                        _ => return fail(m, format!("github_pr_states.{stage} must be a workflow state of this team")),
                    },
                    _ => return fail(m, format!("github_pr_states.{stage} must be a state id or null")),
                }
            }
            Ok(())
        }
        Some(_) => fail(m, "github_pr_states must be an object"),
    }
}

/// Parent, cycle and project references of an issue (`issue_id`, in `team_id`).
fn check_issue_refs(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, team_id: &str, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) };
    if let Some(assignee) = str_field(data, "assignee_id")
        && is_system_user(tx, assignee).map_err(db)?
    {
        return fail(m, "the assignee must be a workspace member");
    }
    if let Some(parent) = str_field(data, "parent_id").map(str::to_string) {
        // Walk up from the new parent; meeting this issue would close a loop.
        let mut cur = Some(parent.clone());
        let mut depth = 0;
        while let Some(id) = cur {
            if id == m.id {
                return fail(m, if parent == m.id { "an issue cannot be its own parent" } else { "that parent would create a loop of sub-issues" });
            }
            let next: Option<Option<String>> = tx.query_row("SELECT parent_id FROM issues WHERE id = ?1", [&id], |r| r.get(0)).optional().map_err(db)?;
            match next {
                None if id == parent => return fail(m, "parent issue does not exist"),
                None => break,
                Some(p) => cur = p,
            }
            depth += 1;
            if depth > 1000 {
                return fail(m, "sub-issue chain is too deep");
            }
        }
    }
    if let Some(cycle) = str_field(data, "cycle_id").map(str::to_string) {
        // A later import can bring an issue omitted on the first pass, after the
        // source cycle was frozen. Normal clients may never assign to those slots.
        let historical = m.kind == "create" && ctx.connector == Some(crate::imports::CLIENT_ID);
        let row: Option<(String, Option<String>)> =
            tx.query_row("SELECT team_id, completed_at FROM cycles WHERE id = ?1 AND (archived_at IS NULL OR ?2)", params![cycle, historical], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db)?;
        match row {
            None => return fail(m, "cycle does not exist"),
            Some((t, _)) if t != team_id => return fail(m, "cycle belongs to another team"),
            Some((_, Some(_))) if !historical => return fail(m, "cycle is already completed"),
            _ => {}
        }
    }
    if let Some(project) = str_field(data, "project_id").map(str::to_string) {
        let teams: Option<String> = tx.query_row("SELECT team_ids FROM projects WHERE id = ?1", [&project], |r| r.get(0)).optional().map_err(db)?;
        let Some(teams) = teams else { return fail(m, "project does not exist") };
        let mut ids: Vec<String> = serde_json::from_str(&teams).unwrap_or_default();
        // Adding an issue from another team brings that team into the project.
        if !ids.iter().any(|t| t == team_id) {
            ids.push(team_id.to_string());
            crate::documents::snapshot_hosted(tx, ctx, "project_id", &project).map_err(db)?;
            tx.execute("UPDATE projects SET team_ids = ?1, updated_at = ?2 WHERE id = ?3", params![json!(ids).to_string(), ctx.ts, project]).map_err(db)?;
            projects::team_joined(tx, ctx, &project, team_id, m.mutation_id.as_deref()).map_err(db)?;
            record(tx, ctx, &schema::PROJECTS, &project, m.mutation_id.as_deref()).map_err(db)?;
        }
    }
    Ok(())
}

/// Normalise a timestamp field to the server's fixed format.
fn normalize_ts(m: &Mutation, data: &mut Map<String, Json>, field: &str) -> Result<Option<i64>, MutationError> {
    match data.get(field) {
        Some(Json::String(s)) => {
            let Some(ms) = crate::time::parse_ts(s) else { return fail(m, format!("{field} must be a date or an RFC 3339 timestamp")) };
            data.insert(field.into(), Json::String(crate::time::format_ts(ms)));
            Ok(Some(ms))
        }
        _ => Ok(None),
    }
}

fn check_project(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) };
    if data.get("description").is_some_and(Json::is_null) {
        data.insert("description".into(), json!(""));
    }
    match data.get("status") {
        Some(Json::Null) => return fail(m, "field 'status' cannot be cleared"),
        Some(Json::String(s)) => {
            if !schema::PROJECT_STATUSES.contains(&s.as_str()) {
                return fail(m, format!("project status must be one of {}", schema::PROJECT_STATUSES.join(", ")));
            }
            let changed = before.and_then(|b| b["status"].as_str()) != Some(s.as_str());
            if changed {
                let ts = json!(ctx.ts);
                let (completed, canceled) = match s.as_str() {
                    "completed" => (ts, Json::Null),
                    "canceled" => (Json::Null, ts),
                    _ => (Json::Null, Json::Null),
                };
                data.insert("completed_at".into(), completed);
                data.insert("canceled_at".into(), canceled);
            }
        }
        _ => {}
    }
    for f in ["start_date", "target_date"] {
        if let Some(s) = str_field(data, f)
            && !crate::time::is_date(s)
        {
            return fail(m, format!("{f} must be a date (YYYY-MM-DD)"));
        }
    }
    if let (Some(start), Some(target)) = (merged(data, before, "start_date").and_then(Json::as_str), merged(data, before, "target_date").and_then(Json::as_str))
        && target < start
    {
        return fail(m, "target_date must not be before start_date");
    }
    match data.get("team_ids") {
        Some(Json::Null) => {
            data.insert("team_ids".into(), json!([]));
        }
        Some(Json::Array(ids)) => {
            let mut clean: Vec<String> = vec![];
            for id in ids {
                let Some(id) = id.as_str() else { return fail(m, "team_ids must be a list of team ids") };
                let exists: i64 = tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1", [id], |r| r.get(0)).map_err(db)?;
                if exists == 0 {
                    return fail(m, format!("team '{id}' does not exist"));
                }
                if !clean.iter().any(|c| c == id) {
                    clean.push(id.to_string());
                }
            }
            data.insert("team_ids".into(), json!(clean));
        }
        Some(_) => return fail(m, "team_ids must be a list of team ids"),
        None => {}
    }
    Ok(())
}

/// One filter group: `match`, `conditions`, nested `groups` (at most 8 deep) and `timeZone`.
fn check_filter_outline(f: &Map<String, Json>, depth: usize) -> Result<(), String> {
    if depth > 8 {
        return Err("filters nest too deeply".into());
    }
    if f.get("match").is_some_and(|v| !matches!(v.as_str(), Some("all" | "any"))) {
        return Err("filters.match must be \"all\" or \"any\"".into());
    }
    if f.get("timeZone").is_some_and(|v| !v.is_string() && !v.is_null()) {
        return Err("filters.timeZone must be a time zone name".into());
    }
    if let Some(conds) = f.get("conditions") {
        let Some(conds) = conds.as_array() else { return Err("filters.conditions must be a list".into()) };
        for c in conds {
            let ok = c["field"].is_string() && c["op"].is_string() && (c.get("values").is_none() || c["values"].is_array());
            if !ok {
                return Err("each filter condition needs string field and op, and a values list".into());
            }
        }
    }
    if let Some(groups) = f.get("groups") {
        let Some(groups) = groups.as_array() else { return Err("filters.groups must be a list".into()) };
        for g in groups {
            let Some(g) = g.as_object() else { return Err("each filter group must be an object".into()) };
            check_filter_outline(g, depth + 1)?;
        }
    }
    Ok(())
}

/// The stored view formats are defined by the clients (docs/sync-protocol.md); the server
/// checks only their outline so a broken client cannot store garbage.
fn check_view(m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match data.get("filters") {
        Some(Json::Null) => {
            data.insert("filters".into(), json!({"match": "all", "conditions": []}));
        }
        Some(Json::Object(f)) => {
            if let Err(e) = check_filter_outline(f, 0) {
                return fail(m, &e);
            }
        }
        Some(_) => return fail(m, "filters must be an object"),
        None => {}
    }
    match data.get("display") {
        Some(Json::Null) => {
            data.insert("display".into(), json!({}));
        }
        Some(Json::Object(_)) | None => {}
        Some(_) => return fail(m, "display must be an object"),
    }
    if let Some(v) = data.get("shared").filter(|v| !v.is_null()) {
        let on = v.as_bool().unwrap_or_else(|| v.as_i64() == Some(1));
        data.insert("shared".into(), Json::Bool(on));
    } else if data.contains_key("shared") {
        data.insert("shared".into(), Json::Bool(false));
    }
    Ok(())
}

fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) };
    let ts = Json::String(ctx.ts.clone());
    match entity.name {
        "teams" => {
            let key = check_team_key(tx, m, &m.id, str_field(data, "key").unwrap_or_default())?;
            data.insert("key".into(), Json::String(key));
            check_team_settings(ctx, m, data)?;
            crate::cycles::before_team_write(ctx, m, None, data)?;
            check_pr_states(tx, m, &m.id, data)?;
            workflow::check_team(tx, m, &m.id, data)?;
            crate::triage_duty::check_team(tx, m, &m.id, data)?;
            triage::check_team(tx, ctx, m, data, None)?;
            templates::check_team_defaults(tx, m, &m.id, data)?;
            data.entry("auto_archive_months").or_insert(json!(lifecycle::DEFAULT_AUTO_ARCHIVE_MONTHS));
            lifecycle::check_team(tx, m, &m.id, data)?;
            data.insert("created_at".into(), ts);
            data.entry("cycles_off").or_insert(Json::Bool(false));
            ctx.created_teams.push((m.id.clone(), m.mutation_id.clone()));
        }
        "workflow_states" => {
            let t = str_field(data, "type").unwrap_or_default();
            if !schema::STATE_TYPES.contains(&t) {
                return fail(m, format!("state type must be one of {}", schema::STATE_TYPES.join(", ")));
            }
            if str_field(data, "name").is_some_and(|n| n.trim().is_empty()) {
                return fail(m, "a status needs a name");
            }
            triage::check_state_write(tx, ctx, m, data, None)?;
        }
        "issues" => {
            triage::check_issue_create(m, data)?;
            lifecycle::check_trash(m, ctx, None, data)?;
            let team_id = str_field(data, "team_id").unwrap_or_default().to_string();
            let seq: Option<i64> = tx
                .query_row("UPDATE teams SET issue_seq = issue_seq + 1 WHERE id = ?1 RETURNING issue_seq", [&team_id], |r| r.get(0))
                .optional()
                .map_err(db)?;
            let Some(number) = seq else { return fail(m, "team does not exist") };
            data.insert("number".into(), json!(number));
            relations::inherit_from_parent(tx, ctx, m, &team_id, data)?;
            match str_field(data, "state_id") {
                Some(state_id) => {
                    let st = state_type(tx, state_id).map_err(db)?;
                    match st {
                        Some((t, _)) if t == team_id => {}
                        _ => return fail(m, "state does not belong to this team"),
                    }
                }
                None => {
                    // Integrations and people outside the team start in triage (triage.rs).
                    let routed = triage::routed_state(tx, ctx, &team_id, data).map_err(db)?;
                    let default = match routed {
                        Some(s) => Some(s),
                        None => workflow::default_state(tx, &team_id).map_err(db)?,
                    };
                    let Some(default) = default else { return fail(m, "team has no backlog or todo state") };
                    data.insert("state_id".into(), Json::String(default));
                }
            }
            if let Some(p) = data.get("priority").and_then(Json::as_i64)
                && !(0..=4).contains(&p)
            {
                return fail(m, "priority must be 0-4");
            }
            workflow::check_estimate(tx, m, &team_id, data)?;
            workflow::check_due_date(m, data)?;
            if !data.contains_key("sort_order") {
                let max: f64 = tx.query_row("SELECT COALESCE(MAX(sort_order), 0) FROM issues", [], |r| r.get(0)).map_err(db)?;
                data.insert("sort_order".into(), json!(max + 1.0));
            }
            if data.get("priority_sort_order").is_none_or(Json::is_null) {
                let manual = data["sort_order"].clone();
                data.insert("priority_sort_order".into(), manual);
            }
            check_issue_refs(tx, ctx, m, &team_id, data)?;
            crate::cycles::before_issue_write(tx, ctx, m, &team_id, None, data)?;
            projects::check_issue_project(tx, m, data)?;
            structure::check_issue_milestone(tx, m, data, None)?;
            labels::check_issue_labels(tx, ctx, m, &team_id, data, None)?;
            templates::check_issue_create(tx, ctx, m, &team_id, data)?;
            data.insert("creator_id".into(), Json::String(ctx.actor_id.to_string()));
            if let Some(via) = &ctx.via {
                data.insert("created_via".into(), via.clone());
            }
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
            let state_id = data["state_id"].as_str().unwrap_or_default().to_string();
            apply_state_timestamps(tx, ctx, &state_id, data).map_err(db)?;
            record(tx, ctx, &schema::TEAMS, &team_id, m.mutation_id.as_deref()).map_err(db)?;
        }
        "labels" => labels::before_create(tx, ctx, m, data)?,
        "recurring_issues" => recurring::before_write(tx, ctx, m, data, None)?,
        "templates" => templates::before_write(tx, ctx, m, data, None)?,
        "project_templates" => project_templates::before_write(tx, ctx, m, data, None)?,
        "document_templates" => project_templates::before_document_template(tx, ctx, m, data, None)?,
        "drafts" => drafts::before_create(tx, ctx, m, data)?,
        "reminders" => reminders::before_create(tx, ctx, m, data)?,
        "comments" => {
            crate::targets::check_one_target(m, data, crate::targets::COMMENT_TARGETS, "a comment")?;
            structure::check_comment_parent(tx, m, data)?;
            crate::comments::before_create(tx, ctx, m, data)?;
            data.insert("user_id".into(), Json::String(ctx.actor_id.to_string()));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        "user_preferences" => relations::preference_before_create(tx, ctx, m, data)?,
        "user_settings" => crate::account::settings_before_create(tx, ctx, m, data)?,
        "pull_requests" | "review_settings" => crate::reviews::before_create(tx, ctx, m, entity, data)?,
        "view_subscriptions" | "view_preferences" => crate::saved_views::before_create(tx, ctx, m, entity.name, data)?,
        "issue_relations" | "milestones" | "project_links" | "project_labels" | "favorites" | "thread_subscriptions" => {
            if entity.name == "project_labels" {
                project_taxonomy::label_before_write(tx, m, data, None)?;
            }
            if entity.name == "issue_relations" {
                relations::check_relation_visible(tx, ctx, m, data)?;
            }
            structure::before_create(tx, ctx, m, entity, data)?;
            // An issue marked as a duplicate moves to its team's Duplicate status.
            if entity.name == "issue_relations" && str_field(data, "type") == Some("duplicate") {
                let dup = str_field(data, "issue_id").unwrap_or_default().to_string();
                workflow::move_to_duplicate(tx, ctx, m, &dup)?;
                // Support tickets follow the surviving issue (INT-51).
                crate::support::follow_duplicate(tx, ctx, m, &dup, str_field(data, "related_issue_id").unwrap_or_default())?;
            }
        }
        "cycles" => {
            let team_id = str_field(data, "team_id").unwrap_or_default().to_string();
            if data.get("archived_at").is_some_and(|v| !v.is_null()) {
                return fail(m, "create the cycle before archiving it");
            }
            let start = normalize_ts(m, data, "starts_at")?;
            let end = normalize_ts(m, data, "ends_at")?;
            if end <= start {
                return fail(m, "ends_at must be after starts_at");
            }
            let number: i64 = tx.query_row("SELECT COALESCE(MAX(number), 0) + 1 FROM cycles WHERE team_id = ?1", [&team_id], |r| r.get(0)).map_err(db)?;
            // A populated destination keeps its numbering and archived slots.
            let number = data.get("number").and_then(Json::as_i64).filter(|&n| n >= number && n <= i32::MAX as i64).unwrap_or(number);
            data.insert("number".into(), json!(number));
            data.insert("created_at".into(), ts);
        }
        "projects" => {
            project_templates::before_project_create(tx, ctx, m, data)?;
            project_taxonomy::status_from_id(tx, m, data)?;
            if !data.contains_key("status") {
                data.insert("status".into(), json!("backlog"));
            }
            projects::snap_dates(tx, m, data, None)?;
            crate::project_updates::check_schedule(m, data)?;
            check_project(tx, ctx, m, data, None)?;
            projects::check(tx, ctx, m, data, None)?;
            crate::agent_instructions::check(tx, ctx, m, "project", data, None)?;
            project_taxonomy::fill_status_id(tx, m, data, None)?;
            structure::check_project_extras(tx, m, data)?;
            project_taxonomy::check_project_labels(tx, m, data, None)?;
            if !data.contains_key("sort_order") {
                let max: f64 = tx.query_row("SELECT COALESCE(MAX(sort_order), 0) FROM projects", [], |r| r.get(0)).map_err(db)?;
                data.insert("sort_order".into(), json!(max + 1.0));
            }
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        "views" => {
            check_view(m, data)?;
            crate::project_page::check_view(tx, m, data, None)?;
            crate::project_views::check_view(tx, ctx, m, data, None)?;
            data.insert("owner_id".into(), Json::String(ctx.actor_id.to_string()));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        "issue_subscriptions" => {
            if data.get("user_id").is_none_or(Json::is_null) {
                data.insert("user_id".into(), Json::String(ctx.actor_id.to_string()));
            }
            if is_system_user(tx, str_field(data, "user_id").unwrap_or_default()).map_err(db)? {
                return fail(m, "only workspace members can follow issues");
            }
            crate::comments::check_subscriber(tx, m, data)?;
            data.insert("created_at".into(), ts);
        }
        "project_updates" | "project_subscriptions" | "reactions" => crate::project_updates::before_create(tx, ctx, m, entity, data)?,
        "initiatives" | "initiative_projects" | "initiative_updates" | "initiative_parents" | "initiative_labels" => crate::initiatives::before_create(tx, ctx, m, entity, data)?,
        n if crate::customers::is_customer_entity(n) => crate::customers::before_create(tx, ctx, m, entity, data)?,
        n if crate::asks::is_asks_entity(n) => crate::asks::before_create(tx, ctx, m, entity, data)?,
        "project_statuses" | "project_relations" => project_taxonomy::before_create(tx, ctx, m, entity, data)?,
        "release_pipelines" | "release_stages" | "releases" | "issue_releases" | "release_notes" | "release_status_rules" => crate::releases::before_create(tx, ctx, m, entity, data)?,
        "dashboards" | "dashboard_tiles" => crate::dashboards::before_create(tx, ctx, m, entity, data)?,
        "documents" | "document_shares" | "document_subscriptions" => crate::documents::before_create(tx, ctx, m, entity, data)?,
        "home_sections" | "home_resources" => crate::team_home::before_create(tx, ctx, m, entity, data)?,
        "home_layouts" => crate::home::layout::before_write(tx, ctx, m, None, Some(data))?,
        "custom_emoji" => crate::comments::before_create_emoji(tx, ctx, m, data)?,
        "automations" | "automation_runs" => crate::automations::before_write(tx, ctx, m, entity, None, data)?,
        "attachments" => {
            let kind = str_field(data, "kind").unwrap_or_default().to_string();
            if !schema::ATTACHMENT_KINDS.contains(&kind.as_str()) {
                return fail(m, format!("attachment kind must be one of {}", schema::ATTACHMENT_KINDS.join(", ")));
            }
            if kind == "file" {
                let Some(file_id) = str_field(data, "file_id").map(str::to_string) else { return fail(m, "a file attachment needs file_id") };
                let file: Option<(String, i64)> =
                    tx.query_row("SELECT filename, size FROM files WHERE id = ?1", [&file_id], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db)?;
                let Some((filename, _)) = file else { return fail(m, "file does not exist; upload it to /api/files first") };
                data.entry("url").or_insert_with(|| json!(crate::files::url(&file_id)));
                data.entry("title").or_insert_with(|| json!(filename));
            } else if str_field(data, "url").is_none_or(str::is_empty) {
                return fail(m, "a link attachment needs url");
            }
            if data.get("metadata").is_some_and(Json::is_null) {
                data.insert("metadata".into(), json!({}));
            }
            external_links::before_create(tx, m, &kind, data)?;
            data.insert("creator_id".into(), Json::String(ctx.actor_id.to_string()));
            data.insert("created_at".into(), ts);
        }
        _ => {}
    }
    Ok(())
}

fn before_update(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    m: &Mutation,
    entity: &Entity,
    before: &Json,
    data: &mut Map<String, Json>,
) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) };
    // Pages on an issue or project follow its audience (documents.rs).
    crate::documents::before_host_update(tx, ctx, m, entity, before, data)?;
    match entity.name {
        "issues" => {
            lifecycle::before_issue_move(tx, m, ctx, before, data)?;
            lifecycle::check_trash(m, ctx, Some(before), data)?;
            triage::before_issue_update(tx, ctx, m, before, data)?;
            templates::check_issue_update(m, before, data)?;
            if let Some(p) = data.get("priority").and_then(Json::as_i64)
                && !(0..=4).contains(&p)
            {
                return fail(m, "priority must be 0-4");
            }
            // An estimate is checked against the team the issue ends up in.
            let team = data.get("team_id").and_then(Json::as_str).or(before["team_id"].as_str()).unwrap_or_default().to_string();
            workflow::check_estimate(tx, m, &team, data)?;
            workflow::check_due_date(m, data)?;
            check_issue_refs(tx, ctx, m, &team, data)?;
            projects::check_issue_project(tx, m, data)?;
            structure::check_issue_milestone(tx, m, data, Some(before))?;
            labels::check_issue_labels(tx, ctx, m, &team, data, Some(before))?;
            if let Some(state_id) = str_field(data, "state_id").map(str::to_string) {
                match state_type(tx, &state_id).map_err(db)? {
                    Some((t, _)) if t == team => {}
                    _ => return fail(m, "state does not belong to this team"),
                }
                apply_state_timestamps(tx, ctx, &state_id, data).map_err(db)?;
                // Moving between started statuses (In Progress to In Review) keeps when work
                // started; cycle-time reports read it.
                if data.get("started_at").is_some_and(Json::is_string)
                    && let Some(prev) = before.get("started_at").filter(|v| v.is_string()).cloned()
                    && let Some(prev_state) = before.get("state_id").and_then(Json::as_str)
                    && state_type(tx, prev_state).map_err(db)?.is_some_and(|(_, t)| t == "started")
                {
                    data.insert("started_at".into(), prev);
                }
                crate::account::assign_on_start(tx, ctx, before, data).map_err(db)?;
            }
            crate::cycles::before_issue_write(tx, ctx, m, &team, Some(before), data)?;
            if data.get("description").is_some_and(Json::is_null) {
                data.insert("description".into(), json!(""));
            }
            if !data.is_empty() {
                data.insert("updated_at".into(), Json::String(ctx.ts.clone()));
            }
        }
        // Anyone who sees a thread may resolve or reopen it (comments.rs).
        "comments" if crate::comments::is_resolution(data) => crate::comments::before_resolve(tx, ctx, m, before, data)?,
        "comments" => {
            // Resolving or reopening a discussion thread is anyone's to do (initiatives.rs).
            if crate::initiatives::check_comment(ctx, m, Some(before), data)? {
                return Ok(());
            }
            if before["user_id"].as_str() != Some(ctx.actor_id) {
                return fail(m, "only the author can edit a comment");
            }
            crate::comments::check_author_edit(m, before, data)?;
            if data.contains_key("issue_id") {
                return fail(m, "comments cannot move between issues");
            }
            crate::targets::check_target_fixed(m, data, before, crate::targets::COMMENT_TARGETS, "a comment")?;
            if data.contains_key("parent_id") && data["parent_id"] != before["parent_id"] {
                return fail(m, "comments cannot move between threads");
            }
            // An agent may correct what its person or another of their agents wrote, and the
            // other way round, but the text then says so.
            if data.contains_key("body") && data["body"] != before["body"] {
                let same = before["agent_id"].as_str() == ctx.agent_id();
                data.insert("edited_by".into(), if same { Json::Null } else { json!({ "agent_id": ctx.agent_id() }) });
            }
            data.insert("updated_at".into(), Json::String(ctx.ts.clone()));
        }
        "users" => {
            if m.id != ctx.actor_id {
                return fail(m, "you can only edit your own profile");
            }
        }
        "teams" => {
            if let Some(key) = str_field(data, "key").map(str::to_string) {
                let key = check_team_key(tx, m, &m.id, &key)?;
                let old = before["key"].as_str().unwrap_or_default().to_string();
                if key != old {
                    // Keep the old key resolvable: identifiers like OLD-12 keep working.
                    let mut prev: Vec<String> = serde_json::from_value(before["previous_keys"].clone()).unwrap_or_default();
                    prev.retain(|k| k != &key && k != &old);
                    prev.push(old);
                    data.insert("previous_keys".into(), json!(prev));
                }
                data.insert("key".into(), Json::String(key));
            }
            check_team_settings(ctx, m, data)?;
            crate::cycles::before_team_write(ctx, m, Some(before), data)?;
            check_pr_states(tx, m, &m.id, data)?;
            workflow::check_team(tx, m, &m.id, data)?;
            crate::triage_duty::check_team(tx, m, &m.id, data)?;
            triage::check_team(tx, ctx, m, data, Some(before))?;
            templates::check_team_defaults(tx, m, &m.id, data)?;
            lifecycle::check_team(tx, m, &m.id, data)?;
            project_taxonomy::before_team_update(tx, ctx, m, before, data)?;
        }
        "workflow_states" => {
            triage::check_state_write(tx, ctx, m, data, Some(before))?;
            workflow::before_update_state(tx, m, before, data)?
        }
        "templates" => templates::before_write(tx, ctx, m, data, Some(before))?,
        "project_templates" => project_templates::before_write(tx, ctx, m, data, Some(before))?,
        "document_templates" => project_templates::before_document_template(tx, ctx, m, data, Some(before))?,
        "drafts" => drafts::before_update(ctx, m, before, data)?,
        "recurring_issues" => recurring::before_write(tx, ctx, m, data, Some(before))?,
        "reminders" => reminders::before_update(ctx, m, before, data)?,
        "labels" => labels::before_update(tx, ctx, m, before, data)?,
        "cycles" => crate::cycles::before_cycle_update(tx, ctx, m, before, data)?,
        "projects" => {
            project_templates::check_project_update(m, before, data)?;
            projects::snap_dates(tx, m, data, Some(before))?;
            crate::project_updates::check_schedule(m, data)?;
            project_taxonomy::status_from_id(tx, m, data)?;
            check_project(tx, ctx, m, data, Some(before))?;
            projects::check(tx, ctx, m, data, Some(before))?;
            crate::agent_instructions::check(tx, ctx, m, "project", data, Some(before))?;
            project_taxonomy::fill_status_id(tx, m, data, Some(before))?;
            structure::check_project_extras(tx, m, data)?;
            project_taxonomy::check_project_labels(tx, m, data, Some(before))?;
            if !data.is_empty() {
                data.insert("updated_at".into(), Json::String(ctx.ts.clone()));
            }
        }
        "views" => {
            let owner = before["owner_id"].as_str() == Some(ctx.actor_id);
            if !owner && audience_of("views", before).is_some() {
                return fail(m, format!("views '{}' does not exist", m.id));
            }
            if !owner && data.contains_key("shared") {
                return fail(m, "only the owner can change whether a view is shared");
            }
            check_view(m, data)?;
            crate::saved_views::view_before_update(tx, ctx, m, before, data)?;
            crate::project_page::check_view(tx, m, data, Some(before))?;
            crate::project_views::check_view(tx, ctx, m, data, Some(before))?;
            if crate::saved_views::moves_scope(before, data) {
                // Moving a shared view to another team or project: its old scope drops it first.
                push_op(tx, ctx, entity, &m.id, m.mutation_id.as_deref(), None, None).map_err(|e| MutationError { mutation_id: m.mutation_id.clone(), message: e.to_string() })?;
            }
            data.insert("updated_at".into(), Json::String(ctx.ts.clone()));
        }
        "notifications" => {
            if before["user_id"].as_str() != Some(ctx.actor_id) {
                return fail(m, format!("notifications '{}' does not exist", m.id));
            }
            // One canonical timestamp form, so the tick's wake-up comparison orders correctly.
            if let Some(v) = data.get("snoozed_until").filter(|v| !v.is_null()) {
                let Some(ms) = v.as_str().and_then(crate::time::parse_ts) else { return fail(m, "snoozed_until must be a timestamp") };
                data.insert("snoozed_until".into(), Json::String(crate::time::format_ts(ms)));
            }
        }
        "issue_subscriptions" => {
            return fail(m, "subscriptions cannot be changed; delete one and create another");
        }
        "user_preferences" => relations::preference_before_update(ctx, m, before, data)?,
        "user_settings" => crate::account::settings_before_update(tx, ctx, m, before, data)?,
        "pull_requests" | "review_settings" => crate::reviews::before_update(tx, ctx, m, entity, before, data)?,
        "view_subscriptions" | "view_preferences" => crate::saved_views::before_update(tx, ctx, m, entity.name, before, data)?,
        "issue_relations" | "milestones" | "project_links" | "favorites" | "thread_subscriptions" => {
            structure::before_update(tx, ctx, m, entity, before, data)?;
        }
        "project_updates" | "project_subscriptions" | "reactions" => crate::project_updates::before_update(tx, ctx, m, entity, before, data)?,
        "initiatives" | "initiative_projects" | "initiative_updates" | "initiative_parents" | "initiative_labels" => crate::initiatives::before_update(tx, ctx, m, entity, before, data)?,
        n if crate::customers::is_customer_entity(n) => crate::customers::before_update(tx, ctx, m, entity, before, data)?,
        n if crate::asks::is_asks_entity(n) => crate::asks::before_update(tx, ctx, m, entity, before, data)?,
        "project_statuses" | "project_relations" => project_taxonomy::before_update(tx, ctx, m, entity, before, data)?,
        "release_pipelines" | "release_stages" | "releases" | "issue_releases" | "release_notes" | "release_status_rules" => crate::releases::before_update(tx, ctx, m, entity, before, data)?,
        "dashboards" | "dashboard_tiles" => crate::dashboards::before_update(tx, ctx, m, entity, before, data)?,
        "project_labels" => project_taxonomy::label_before_write(tx, m, data, Some(before))?,
        "documents" | "document_shares" | "document_subscriptions" => crate::documents::before_update(tx, ctx, m, entity, before, data)?,
        "home_sections" | "home_resources" => crate::team_home::before_update(tx, ctx, m, entity, before, data)?,
        "home_layouts" => crate::home::layout::before_write(tx, ctx, m, Some(before), Some(data))?,
        "custom_emoji" => crate::comments::before_update_emoji(tx, ctx, m, data)?,
        "automations" | "automation_runs" => crate::automations::before_write(tx, ctx, m, entity, Some(before), data)?,
        "attachments" => {
            if data.contains_key("issue_id") || data.contains_key("kind") || data.contains_key("file_id") {
                return fail(m, "an attachment's issue, kind and file cannot change");
            }
            external_links::before_update(tx, m, before, data)?;
        }
        _ => {}
    }
    Ok(())
}

/// Who may delete what, beyond "anyone in the workspace".
fn before_delete(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> Result<(), MutationError> {
    match entity.name {
        "home_layouts" => crate::home::layout::before_write(tx, ctx, m, Some(before), None),
        "home_resources" => crate::team_home::check_cycle_edit(tx, m, before["cycle_id"].as_str()),
        "initiatives" if before["deleted_at"].is_null() => fail(m, "Move this initiative to Recently deleted first."),
        "cycles" if before["archived_at"].is_string() => fail(m, "Restore the archived cycle first."),
        // A comment goes away only at its author's hand, or a workspace admin's.
        "comments" if before["user_id"].as_str() != Some(ctx.actor_id) && !ctx.actor_id.is_empty() => {
            let role: Option<String> = tx
                .query_row("SELECT role FROM users WHERE id = ?1", [ctx.actor_id], |r| r.get(0))
                .optional()
                .map_err(|e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) })?
                .flatten();
            if role.as_deref().is_some_and(crate::access::is_admin_role) { Ok(()) } else { fail(m, "only the author or an admin can delete a comment") }
        }
        "notifications" if before["user_id"].as_str() != Some(ctx.actor_id) => fail(m, format!("notifications '{}' does not exist", m.id)),
        "views" if before["owner_id"].as_str() != Some(ctx.actor_id) => fail(m, "only the owner can delete a view"),
        "view_subscriptions" | "view_preferences" => crate::saved_views::before_delete(tx, ctx, m, entity.name, before),
        "workflow_states" => workflow::before_delete_state(tx, m, before),
        "project_updates" | "project_subscriptions" | "reactions" => crate::project_updates::before_delete(tx, ctx, m, entity, before),
        "initiative_updates" => crate::initiatives::before_delete(tx, ctx, m, entity, before),
        n if crate::customers::is_customer_entity(n) => crate::customers::before_delete(tx, ctx, m, entity, before),
        n if crate::asks::is_asks_entity(n) => crate::asks::before_delete(tx, ctx, m, entity, before),
        "custom_emoji" => crate::comments::before_delete_emoji(tx, ctx, m, before),
        "automations" | "automation_runs" => crate::automations::before_delete(ctx, m, entity),
        "release_pipelines" | "release_stages" | "releases" | "issue_releases" | "release_notes" | "release_status_rules" => crate::releases::before_delete(tx, ctx, m, entity, before),
        "dashboards" | "dashboard_tiles" => crate::dashboards::before_delete(tx, ctx, m, entity, before),
        "pull_requests" | "review_settings" => crate::reviews::before_delete(ctx, m, entity, before),
        // A template's own email address goes with it.
        "templates" => crate::intake_addresses::drop_for_template(tx, &m.id).map(|_| ()).map_err(|e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }),
        // Projects go to Recently deleted first (an update setting `deleted_at`); only a project
        // already there can be removed for good. The 30-day purge runs on the server.
        "projects" if before["deleted_at"].is_null() => fail(m, "delete a project by moving it to Recently deleted (set deleted_at) first"),
        "favorites" | "thread_subscriptions" | "user_preferences" | "user_settings" | "drafts" | "reminders" if before["user_id"].as_str() != Some(ctx.actor_id) => {
            fail(m, format!("{} '{}' does not exist", entity.name, m.id))
        }
        _ => Ok(()),
    }
}

#[path = "structure.rs"]
pub(crate) mod structure;
#[path = "relations.rs"]
pub mod relations;

#[path = "workflow.rs"]
pub mod workflow;
#[path = "projects.rs"]
pub(crate) mod projects;
#[path = "labels.rs"]
pub mod labels;
#[path = "project_taxonomy.rs"]
pub mod project_taxonomy;
#[path = "external_links.rs"]
pub mod external_links;
#[path = "templates.rs"]
pub mod templates;
#[path = "project_templates.rs"]
pub mod project_templates;
#[path = "drafts.rs"]
pub mod drafts;
#[path = "triage.rs"]
pub mod triage;
#[path = "reminders.rs"]
pub mod reminders;
#[path = "lifecycle.rs"]
pub mod lifecycle;
#[path = "recurring.rs"]
pub mod recurring;
#[path = "rules.rs"]
pub mod rules;

fn apply_state_timestamps(tx: &Transaction<'_>, ctx: &Ctx<'_>, state_id: &str, data: &mut Map<String, Json>) -> rusqlite::Result<()> {
    let Some((_, t)) = state_type(tx, state_id)? else { return Ok(()) };
    let ts = Json::String(ctx.ts.clone());
    let (started, completed, canceled) = match t.as_str() {
        "started" => (Some(ts), Json::Null, Json::Null),
        "completed" => (None, ts, Json::Null),
        "canceled" => (None, Json::Null, ts),
        _ => (Some(Json::Null), Json::Null, Json::Null),
    };
    if let Some(s) = started {
        data.insert("started_at".into(), s);
    }
    data.insert("completed_at".into(), completed);
    data.insert("canceled_at".into(), canceled);
    Ok(())
}

/// True the first time a named one-time upgrade runs on this database, recording that it ran.
pub(crate) fn first_run_of(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.execute("CREATE TABLE IF NOT EXISTS applied_upgrades (name TEXT PRIMARY KEY, applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)", [])?;
    Ok(conn.execute("INSERT OR IGNORE INTO applied_upgrades (name) VALUES (?1)", [name])? == 1)
}

#[cfg(test)]
mod memory_tests {
    use super::*;

    /// `open_memory` hands out copies: each has to be what opening a new database gives, and its own.
    #[test]
    fn a_copied_database_is_a_new_one() {
        let schema = |s: &Store| -> Vec<(String, String)> {
            s.with_conn(|c| c.prepare("SELECT type || ' ' || name, COALESCE(sql, '') FROM sqlite_master ORDER BY 1").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect())
        };
        let on = |s: &Store| s.with_conn(|c| c.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, i64>(0)).unwrap());
        let (a, b, new) = (Store::open_memory().unwrap(), Store::open_memory().unwrap(), Store::open(":memory:").unwrap());
        assert_eq!(schema(&a), schema(&new));
        assert_eq!((on(&a), on(&new)), (1, 1));
        a.create_user("Ada", None, "#111").unwrap();
        assert_eq!((a.user_count(), b.user_count(), Store::open_memory().unwrap().user_count()), (1, 0, 0));
    }
}
