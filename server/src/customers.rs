//! Customers and customer requests (CUST area).
//!
//! - **Switch** (`customer_settings`, one synced row with id `customers`): admins turn customer
//!   tracking on (off by default), pick the revenue unit (`annual` or `monthly`), the team that
//!   receives issues made from a customer page (`default_team_id`), and the domains and email
//!   addresses that never create or match customers (`excluded_domains`, common free-mail
//!   providers by default; `excluded_emails`). While off, nobody creates customers or requests;
//!   existing ones stay readable. Turning it on the first time adds default tiers and statuses.
//! - **Customers** (`customers`): a name, a logo (an uploaded file's URL, files.rs), domains
//!   (unique across customers, normalized, never an excluded one), external IDs (unique too),
//!   and attributes: revenue, size, a tier and a status (`customer_tiers`, `customer_statuses`,
//!   which admins configure) and an owner.
//! - **Requests** (`customer_requests`): a piece of feedback from a customer, linked to exactly
//!   one issue or project: the quoted text (Markdown, files embed through `/api/files`), a source
//!   URL, the requester's name and email, and an `important` flag. Sent without a customer, the
//!   requester's email domain picks it (unless excluded).
//! - **Merge** (`{"merge_into": <customer id>}` on a customer): its requests and followers move to
//!   the target, its domains and external IDs join the target's, and it is deleted.
//! - **Following** (`customer_subscriptions`): anyone who sees customers follows a customer page
//!   to hear when requests are added, marked important, or completed or canceled (their issue or
//!   project closes). A new request on an issue or project also tells the people who follow it.
//! - **Guests** never see customers, requests, the settings row, or saved views that filter on
//!   customers (access.rs), and cannot write any of them (auth/mod.rs).

use crate::inbox::notify_about;
use crate::schema::{self, Entity, Kind::*, OnDelete, ro, w};
use crate::store::{Ctx, Mutation, MutationError, delete_cascading, fail, read_row, record};
use crate::targets::Target;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

pub static CUSTOMER_SETTINGS: Entity = Entity {
    name: "customer_settings",
    fields: &[
        w("enabled", Bool),
        w("revenue_unit", Text),
        w("default_team_id", Text),
        w("excluded_domains", Json),
        w("excluded_emails", Json),
        w("disabled_sources", Json),
        w("attribute_sync", Json),
        ro("updated_at", Text),
    ],
};

pub static CUSTOMER_TIERS: Entity = Entity {
    name: "customer_tiers",
    fields: &[schema::req("name", Text), w("color", Text), w("description", Text), w("position", Real), ro("created_at", Text)],
};

pub static CUSTOMER_STATUSES: Entity = Entity {
    name: "customer_statuses",
    fields: &[schema::req("name", Text), w("color", Text), w("description", Text), w("position", Real), ro("created_at", Text)],
};

pub static CUSTOMERS: Entity = Entity {
    name: "customers",
    fields: &[
        schema::req("name", Text),
        w("logo_url", Text),
        w("domains", Json),
        w("external_ids", Json),
        w("revenue", Int),
        w("size", Int),
        w("tier_id", Text),
        w("status_id", Text),
        w("owner_id", Text),
        ro("creator_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
        // A command, not a column: `{"merge_into": <customer id>}` merges this customer into that one.
        w("merge_into", Text),
    ],
};

pub static CUSTOMER_REQUESTS: Entity = Entity {
    name: "customer_requests",
    fields: &[
        w("customer_id", Text),
        w("issue_id", Text),
        w("project_id", Text),
        w("body", Text),
        w("source_url", Text),
        w("requester_name", Text),
        w("requester_email", Text),
        w("important", Bool),
        ro("creator_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

pub static CUSTOMER_SUBSCRIPTIONS: Entity = Entity {
    name: "customer_subscriptions",
    fields: &[schema::req("customer_id", Text), w("user_id", Text), ro("created_at", Text)],
};

pub static CUSTOMER_DEPS: [(&Entity, &str, OnDelete); 2] =
    [(&CUSTOMER_REQUESTS, "customer_id", OnDelete::Cascade), (&CUSTOMER_SUBSCRIPTIONS, "customer_id", OnDelete::Cascade)];
pub static TIER_DEPS: [(&Entity, &str, OnDelete); 1] = [(&CUSTOMERS, "tier_id", OnDelete::SetNull)];
pub static STATUS_DEPS: [(&Entity, &str, OnDelete); 1] = [(&CUSTOMERS, "status_id", OnDelete::SetNull)];

/// The id of the one settings row.
pub const SETTINGS_ID: &str = "customers";
pub const REVENUE_UNITS: &[&str] = &["annual", "monthly"];
/// Free-mail providers excluded until an admin changes the list (CUST-21).
pub const DEFAULT_EXCLUDED_DOMAINS: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "yahoo.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "msn.com",
    "icloud.com",
    "me.com",
    "mac.com",
    "aol.com",
    "proton.me",
    "protonmail.com",
    "gmx.com",
    "gmx.net",
    "mail.com",
    "yandex.com",
    "zoho.com",
    "fastmail.com",
    "hey.com",
];
/// Statuses and tiers added the first time the switch goes on.
const DEFAULT_STATUSES: &[(&str, &str)] = &[("Active", "#4cb782"), ("Prospect", "#6e79d6"), ("Churned", "#95a2b3")];
const DEFAULT_TIERS: &[(&str, &str)] = &[("Tier 1", "#f2994a"), ("Tier 2", "#6e79d6"), ("Tier 3", "#95a2b3")];

/// Notification kinds this module creates.
pub const KINDS: &[&str] =
    &["customer_request", "customer_request_added", "customer_request_important", "customer_request_completed", "customer_request_canceled"];

/// The entities of this module (every write is refused to guests, auth/mod.rs).
pub const ENTITY_NAMES: &[&str] = &["customer_settings", "customer_tiers", "customer_statuses", "customers", "customer_requests", "customer_subscriptions"];

pub fn is_customer_entity(name: &str) -> bool {
    ENTITY_NAMES.contains(&name)
}

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS customer_settings (
  id TEXT PRIMARY KEY,
  enabled INTEGER NOT NULL DEFAULT 0,
  revenue_unit TEXT NOT NULL DEFAULT 'annual',
  default_team_id TEXT REFERENCES teams(id) ON DELETE SET NULL,
  excluded_domains TEXT NOT NULL DEFAULT '[]',
  excluded_emails TEXT NOT NULL DEFAULT '[]',
  disabled_sources TEXT NOT NULL DEFAULT '[]',
  attribute_sync TEXT NOT NULL DEFAULT '{}',
  updated_at TEXT
);
CREATE TABLE IF NOT EXISTS customer_attribute_runs (
  id INTEGER PRIMARY KEY CHECK (id=1), config TEXT NOT NULL, started INTEGER NOT NULL, result TEXT
);
CREATE TABLE IF NOT EXISTS customer_tiers (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  color TEXT,
  description TEXT,
  position REAL NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS customer_statuses (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  color TEXT,
  description TEXT,
  position REAL NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS customers (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  logo_url TEXT,
  domains TEXT NOT NULL DEFAULT '[]',
  external_ids TEXT NOT NULL DEFAULT '[]',
  revenue INTEGER,
  size INTEGER,
  tier_id TEXT REFERENCES customer_tiers(id) ON DELETE SET NULL,
  status_id TEXT REFERENCES customer_statuses(id) ON DELETE SET NULL,
  owner_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS customer_synced_domains (
  customer_id TEXT NOT NULL REFERENCES customers(id) ON DELETE CASCADE,
  external_id TEXT NOT NULL,
  domains TEXT NOT NULL,
  PRIMARY KEY(customer_id, external_id)
);
CREATE TABLE IF NOT EXISTS customer_requests (
  id TEXT PRIMARY KEY,
  customer_id TEXT NOT NULL REFERENCES customers(id) ON DELETE CASCADE,
  issue_id TEXT REFERENCES issues(id) ON DELETE CASCADE,
  project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
  body TEXT NOT NULL DEFAULT '',
  source_url TEXT,
  requester_name TEXT,
  requester_email TEXT,
  important INTEGER NOT NULL DEFAULT 0,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS customer_subscriptions (
  id TEXT PRIMARY KEY,
  customer_id TEXT NOT NULL REFERENCES customers(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL,
  UNIQUE (customer_id, user_id)
);
CREATE INDEX IF NOT EXISTS customer_requests_customer ON customer_requests(customer_id);
CREATE INDEX IF NOT EXISTS customer_requests_issue ON customer_requests(issue_id);
CREATE INDEX IF NOT EXISTS customer_requests_project ON customer_requests(project_id);
CREATE INDEX IF NOT EXISTS customer_subscriptions_customer ON customer_subscriptions(customer_id);
"#;

/// Tables, and the settings row (off, free-mail providers excluded).
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)?;
    if !conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('customer_settings') WHERE name='disabled_sources')", [], |r| r.get::<_, bool>(0))? {
        conn.execute_batch("ALTER TABLE customer_settings ADD COLUMN disabled_sources TEXT NOT NULL DEFAULT '[]'")?;
    }
    if !conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('customer_settings') WHERE name='attribute_sync')", [], |r| r.get::<_, bool>(0))? {
        conn.execute_batch("ALTER TABLE customer_settings ADD COLUMN attribute_sync TEXT NOT NULL DEFAULT '{}'")?;
    }
    conn.execute(
        "INSERT OR IGNORE INTO customer_settings (id, enabled, revenue_unit, excluded_domains, excluded_emails) VALUES (?1, 0, 'annual', ?2, '[]')",
        params![SETTINGS_ID, json!(DEFAULT_EXCLUDED_DOMAINS).to_string()],
    )?;
    Ok(())
}

// ---- settings -------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct Settings {
    pub enabled: bool,
    pub revenue_unit: String,
    pub default_team_id: Option<String>,
    pub excluded_domains: Vec<String>,
    pub excluded_emails: Vec<String>,
    pub disabled_sources: Vec<String>,
    pub attribute_sync: Json,
}

/// Native integrations only. Explicit requests through the API and manual
/// customer picks are independent of automatic matching.
const SOURCES: &[&str] = &["zendesk","intercom","front","salesforce","slack","slack_asks","email","asks","canny","featurebase","gong"];

impl Settings {
    pub fn automatic(&self, source: &str) -> bool {
        self.enabled && SOURCES.contains(&source) && !self.disabled_sources.iter().any(|s| s == source)
    }
}

pub(crate) fn strings(v: &Json) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect()
}

pub fn settings(conn: &Connection) -> rusqlite::Result<Settings> {
    let row = read_row(conn, &CUSTOMER_SETTINGS, SETTINGS_ID)?.unwrap_or(Json::Null);
    Ok(Settings {
        enabled: row["enabled"].as_bool().unwrap_or(false),
        revenue_unit: row["revenue_unit"].as_str().unwrap_or("annual").to_string(),
        default_team_id: row["default_team_id"].as_str().map(str::to_string),
        excluded_domains: strings(&row["excluded_domains"]),
        excluded_emails: strings(&row["excluded_emails"]),
        disabled_sources: strings(&row["disabled_sources"]),
        attribute_sync: row["attribute_sync"].clone(),
    })
}

/// Whether `email` (or its domain) is excluded from creating or matching customers.
pub fn is_excluded_email(s: &Settings, email: &str) -> bool {
    let email = email.trim().to_lowercase();
    if s.excluded_emails.iter().any(|e| e.eq_ignore_ascii_case(&email)) {
        return true;
    }
    email.rsplit_once('@').is_some_and(|(_, d)| is_excluded_domain(s, d))
}

pub fn is_excluded_domain(s: &Settings, domain: &str) -> bool {
    let d = domain.trim().to_lowercase();
    s.excluded_domains.iter().any(|x| d == *x || d.ends_with(&format!(".{x}")))
}

/// A domain as stored: lower case, without scheme, `www.`, port, path or trailing dot. `None`
/// when it is not a domain name.
pub fn normalize_domain(raw: &str) -> Option<String> {
    let mut d = raw.trim().to_lowercase();
    for p in ["https://", "http://"] {
        if let Some(rest) = d.strip_prefix(p) {
            d = rest.to_string();
        }
    }
    if let Some(at) = d.rfind('@') {
        d = d[at + 1..].to_string();
    }
    let d = d.split(['/', '?', '#', ':']).next().unwrap_or_default().trim_end_matches('.');
    let d = d.strip_prefix("www.").unwrap_or(d);
    let ok = d.contains('.')
        && d.len() <= 253
        && d.split('.').all(|l| !l.is_empty() && l.len() <= 63 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    ok.then(|| d.to_string())
}

/// The customer whose domains include `email`'s domain (or a parent of it), unless the address
/// or domain is excluded.
pub fn customer_for_email(conn: &Connection, email: &str) -> rusqlite::Result<Option<String>> {
    let s = settings(conn)?;
    if is_excluded_email(&s, email) {
        return Ok(None);
    }
    let Some(domain) = normalize_domain(email) else { return Ok(None) };
    let mut stmt = conn.prepare_cached("SELECT id, domains FROM customers ORDER BY created_at")?;
    let rows: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    for (id, domains) in rows {
        let list: Vec<String> = serde_json::from_str(&domains).unwrap_or_default();
        if list.iter().any(|d| domain == *d || domain.ends_with(&format!(".{d}"))) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// Used inside a computed mutation. A domain and its first request are
/// created atomically. The caller already checked its source and channel.
pub(crate) fn plan_domain(conn: &Connection, config: &Settings, email: &str, batch: &mut Vec<Mutation>) -> rusqlite::Result<Option<String>> {
    let Some(email) = crate::auth::normalize_email(email) else { return Ok(None) };
    let Some((_, host)) = email.split_once('@') else { return Ok(None) };
    // normalize_domain accepts URLs too. A requester must have a plain email host.
    let Some(domain) = normalize_domain(host).filter(|d| host.strip_prefix("www.").unwrap_or(host) == d) else { return Ok(None) };
    if !config.enabled || is_excluded_email(config, &email) || is_excluded_domain(config, &domain) {
        return Ok(None);
    }
    if let Some(id) = customer_for_email(conn, &email)? {
        return Ok(Some(id));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let data = Map::from_iter([("name".into(), json!(domain)), ("domains".into(), json!([domain]))]);
    batch.push(Mutation { mutation_id: None, entity: "customers".into(), id: id.clone(), kind: "create".into(), data });
    Ok(Some(id))
}

pub(crate) fn issue_request(customer: &str, issue: &str, body: &str, name: Option<&str>, email: Option<&str>, url: Option<&str>) -> Mutation {
    let mut data = Map::from_iter([("customer_id".into(), json!(customer)), ("issue_id".into(), json!(issue)), ("body".into(), json!(body))]);
    for (key, value) in [("requester_name", name), ("requester_email", email), ("source_url", url)] {
        if let Some(v) = value {
            data.insert(key.into(), json!(v));
        }
    }
    Mutation { mutation_id: None, entity: "customer_requests".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data }
}

// ---- writes ---------------------------------------------------------------------------------

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

fn s<'a>(data: &'a Map<String, Json>, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Json::as_str)
}

fn is_admin(tx: &Connection, user: &str) -> rusqlite::Result<bool> {
    Ok(user.is_empty() || crate::auth::role_of(tx, user)?.as_deref().is_some_and(crate::access::is_admin_role))
}

/// A user that is not a person: the system users (Inbound, connectors) and installed apps acting
/// as themselves (`compat/apps.rs`). They write customer data on the workspace's behalf; the
/// compatible API checks an app's scopes (`write`, `customer:write`) before it gets here.
pub fn is_service_actor(conn: &Connection, user: &str) -> rusqlite::Result<bool> {
    let kind: Option<String> = conn.query_row("SELECT kind FROM users WHERE id = ?1 AND active = 1", [user], |r| r.get(0)).optional()?;
    Ok(kind.is_some_and(|k| k != "person"))
}

pub fn is_guest(conn: &Connection, user: &str) -> rusqlite::Result<bool> {
    Ok(!user.is_empty() && crate::auth::role_of(conn, user)?.as_deref().is_none_or(|r| r == "guest"))
}

fn require_enabled(tx: &Connection, m: &Mutation, actor: &str) -> Result<(), MutationError> {
    if actor.is_empty() || settings(tx).map_err(db(m))?.enabled {
        return Ok(());
    }
    fail(m, "customer requests are turned off in this workspace; an admin can turn them on in settings")
}

pub(crate) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let ts = json!(ctx.ts);
    match entity.name {
        "customer_settings" => return fail(m, "the customer settings row is made by the server; update it instead"),
        "customer_tiers" | "customer_statuses" => {
            if !is_admin(tx, ctx.actor_id).map_err(db(m))? {
                return fail(m, "only admins configure customer tiers and statuses");
            }
            check_named(m, data)?;
            if data.get("position").is_none_or(Json::is_null) {
                let max: f64 = tx.query_row(&format!("SELECT COALESCE(MAX(position), 0) FROM {}", entity.name), [], |r| r.get(0)).map_err(db(m))?;
                data.insert("position".into(), json!(max + 1.0));
            }
            data.insert("created_at".into(), ts);
        }
        "customers" => {
            require_enabled(tx, m, ctx.actor_id)?;
            if data.contains_key("merge_into") {
                return fail(m, "merge_into merges an existing customer; it cannot be used on create");
            }
            check_customer(tx, m, data, None)?;
            for k in ["domains", "external_ids"] {
                if data.get(k).is_none_or(Json::is_null) {
                    data.insert(k.into(), json!([]));
                }
            }
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        "customer_requests" => {
            require_enabled(tx, m, ctx.actor_id)?;
            check_request(tx, m, data, None)?;
            if data.get("body").is_none_or(Json::is_null) {
                data.insert("body".into(), json!(""));
            }
            if data.get("important").is_none_or(Json::is_null) {
                data.insert("important".into(), json!(false));
            }
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        "customer_subscriptions" => {
            if data.get("user_id").is_none_or(Json::is_null) {
                data.insert("user_id".into(), json!(ctx.actor_id));
            }
            let user = s(data, "user_id").unwrap_or_default().to_string();
            if user != ctx.actor_id && !ctx.actor_id.is_empty() {
                return fail(m, "you can only follow a customer yourself");
            }
            if is_guest(tx, &user).map_err(db(m))? {
                return fail(m, "guests cannot see customers");
            }
            let customer = s(data, "customer_id").unwrap_or_default().to_string();
            if read_row(tx, &CUSTOMERS, &customer).map_err(db(m))?.is_none() {
                return fail(m, "customer does not exist");
            }
            let dup: i64 = tx
                .query_row("SELECT COUNT(*) FROM customer_subscriptions WHERE customer_id = ?1 AND user_id = ?2", params![customer, user], |r| r.get(0))
                .map_err(db(m))?;
            if dup > 0 {
                return fail(m, "you already follow this customer");
            }
            data.insert("created_at".into(), ts);
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn before_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match entity.name {
        "customer_settings" => {
            if !is_admin(tx, ctx.actor_id).map_err(db(m))? {
                return fail(m, "only admins change customer settings");
            }
            check_settings(tx, m, data)?;
            if !data.is_empty() {
                data.insert("updated_at".into(), json!(ctx.ts));
            }
        }
        "customer_tiers" | "customer_statuses" => {
            if !is_admin(tx, ctx.actor_id).map_err(db(m))? {
                return fail(m, "only admins configure customer tiers and statuses");
            }
            check_named(m, data)?;
        }
        "customers" => {
            if data.contains_key("merge_into") {
                return merge(tx, ctx, m, before, data);
            }
            check_customer(tx, m, data, Some(before))?;
            if !data.is_empty() {
                data.insert("updated_at".into(), json!(ctx.ts));
            }
        }
        "customer_requests" => {
            check_request(tx, m, data, Some(before))?;
            if !data.is_empty() {
                data.insert("updated_at".into(), json!(ctx.ts));
            }
        }
        "customer_subscriptions" => return fail(m, "a follow cannot change; delete it and follow again"),
        _ => {}
    }
    Ok(())
}

pub(crate) fn before_delete(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> Result<(), MutationError> {
    match entity.name {
        "customer_settings" => fail(m, "the customer settings row cannot be deleted"),
        "customer_tiers" | "customer_statuses" if !is_admin(tx, ctx.actor_id).map_err(db(m))? => fail(m, "only admins configure customer tiers and statuses"),
        "customer_subscriptions" if !ctx.actor_id.is_empty() && before["user_id"].as_str() != Some(ctx.actor_id) => fail(m, "you can only stop following yourself"),
        _ => Ok(()),
    }
}

fn check_named(m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if let Some(name) = data.get("name") {
        match name.as_str().map(str::trim) {
            Some(n) if !n.is_empty() => {
                let n = n.to_string();
                data.insert("name".into(), json!(n));
            }
            _ => return fail(m, "a name is required"),
        }
    }
    Ok(())
}

fn check_settings(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if let Some(v) = data.get("revenue_unit")
        && !v.as_str().is_some_and(|u| REVENUE_UNITS.contains(&u))
    {
        return fail(m, format!("revenue_unit must be one of {}", REVENUE_UNITS.join(", ")));
    }
    if let Some(team) = s(data, "default_team_id") {
        let ok: i64 = tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1 AND deleted_at IS NULL", [team], |r| r.get(0)).map_err(db(m))?;
        if ok == 0 {
            return fail(m, format!("team '{team}' does not exist"));
        }
    }
    if let Some(v) = data.get("attribute_sync") {
        if let Err(reason) = crate::support::attributes::validate(v) {
            return fail(m, reason);
        }
    }
    if let Some(v) = data.get("disabled_sources") {
        let Some(list) = v.as_array() else { return fail(m, "disabled_sources must be a list of integrations") };
        let mut sources = vec![];
        for entry in list {
            let Some(key) = entry.as_str().filter(|key| SOURCES.contains(key)) else { return fail(m, "unknown customer request source") };
            if !sources.contains(&key) {
                sources.push(key);
            }
        }
        data.insert("disabled_sources".into(), json!(sources));
    }
    if let Some(v) = data.get("excluded_domains").cloned() {
        let mut out: Vec<String> = vec![];
        for d in v.as_array().ok_or(()).or_else(|_| fail(m, "excluded_domains must be a list of domains"))? {
            let Some(n) = d.as_str().and_then(normalize_domain) else { return fail(m, format!("'{}' is not a domain", d.as_str().unwrap_or("?"))) };
            if !out.contains(&n) {
                out.push(n);
            }
        }
        data.insert("excluded_domains".into(), json!(out));
    }
    if let Some(v) = data.get("excluded_emails").cloned() {
        let mut out: Vec<String> = vec![];
        for e in v.as_array().ok_or(()).or_else(|_| fail(m, "excluded_emails must be a list of addresses"))? {
            let Some(n) = e.as_str().and_then(crate::auth::normalize_email) else { return fail(m, format!("'{}' is not an email address", e.as_str().unwrap_or("?"))) };
            if !out.contains(&n) {
                out.push(n);
            }
        }
        data.insert("excluded_emails".into(), json!(out));
    }
    Ok(())
}

/// Name, domains (normalized, unique, never excluded), external IDs (unique), revenue and size
/// (whole numbers, not negative), tier, status and owner.
fn check_customer(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    check_named(m, data)?;
    let settings = settings(tx).map_err(db(m))?;
    if let Some(v) = data.get("domains").cloned().filter(|v| !v.is_null()) {
        let Some(list) = v.as_array() else { return fail(m, "domains must be a list") };
        let mut out: Vec<String> = vec![];
        for d in list {
            let Some(n) = d.as_str().and_then(normalize_domain) else { return fail(m, format!("'{}' is not a domain", d.as_str().unwrap_or("?"))) };
            if is_excluded_domain(&settings, &n) {
                return fail(m, format!("{n} is excluded from customers (workspace settings)"));
            }
            if !out.contains(&n) {
                out.push(n);
            }
        }
        for d in &out {
            if let Some(other) = owner_of(tx, "domains", d, &m.id).map_err(db(m))? {
                return fail(m, format!("{d} already belongs to {other}"));
            }
        }
        data.insert("domains".into(), json!(out));
    }
    if let Some(v) = data.get("external_ids").cloned().filter(|v| !v.is_null()) {
        let Some(list) = v.as_array() else { return fail(m, "external_ids must be a list") };
        let mut out: Vec<String> = vec![];
        for e in list {
            let Some(e) = e.as_str().map(str::trim).filter(|e| !e.is_empty()) else { return fail(m, "external IDs must be text") };
            if !out.iter().any(|o| o == e) {
                out.push(e.to_string());
            }
        }
        for e in &out {
            if let Some(other) = owner_of(tx, "external_ids", e, &m.id).map_err(db(m))? {
                return fail(m, format!("the external ID {e} already belongs to {other}"));
            }
        }
        data.insert("external_ids".into(), json!(out));
    }
    for k in ["revenue", "size"] {
        if let Some(v) = data.get(k)
            && !v.is_null()
            && !v.as_i64().is_some_and(|n| n >= 0)
        {
            return fail(m, format!("{k} must be a whole number, 0 or more"));
        }
    }
    for (k, table) in [("tier_id", "customer_tiers"), ("status_id", "customer_statuses")] {
        if let Some(id) = s(data, k) {
            let ok: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE id = ?1"), [id], |r| r.get(0)).map_err(db(m))?;
            if ok == 0 {
                return fail(m, format!("{k} '{id}' does not exist"));
            }
        }
    }
    if let Some(owner) = s(data, "owner_id") {
        let row: Option<(String, Option<String>)> =
            tx.query_row("SELECT kind, role FROM users WHERE id = ?1", [owner], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db(m))?;
        match row {
            None => return fail(m, format!("user '{owner}' does not exist")),
            Some((kind, _)) if kind != "person" => return fail(m, "only workspace members can own a customer"),
            Some((_, Some(r))) if r == "guest" => return fail(m, "guests cannot own a customer"),
            _ => {}
        }
    }
    let _ = before;
    Ok(())
}

/// The name of another customer (not `except`) whose `column` list holds `value`.
fn owner_of(tx: &Connection, column: &str, value: &str, except: &str) -> rusqlite::Result<Option<String>> {
    let sql = format!("SELECT c.name FROM customers c, json_each(c.{column}) j WHERE c.id != ?1 AND lower(j.value) = lower(?2) LIMIT 1");
    tx.query_row(&sql, params![except, value], |r| r.get(0)).optional()
}

/// Exactly one of issue or project; a customer (or a requester whose email picks one); a
/// source URL that is a web address; an important flag.
fn check_request(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    let pick = |k: &str| -> Option<String> {
        match data.get(k) {
            Some(v) => v.as_str().filter(|v| !v.is_empty()).map(str::to_string),
            None => before.and_then(|b| b[k].as_str()).map(str::to_string),
        }
    };
    let (issue, project) = (pick("issue_id"), pick("project_id"));
    match (&issue, &project) {
        (Some(_), Some(_)) | (None, None) => return fail(m, "a request belongs to exactly one issue or project"),
        _ => {}
    }
    if data.contains_key("issue_id") || data.contains_key("project_id") {
        // Normalize: the side not chosen is cleared.
        data.insert("issue_id".into(), issue.clone().map_or(Json::Null, Json::String));
        data.insert("project_id".into(), project.clone().map_or(Json::Null, Json::String));
    }
    if let Some(i) = &issue {
        let ok: i64 = tx.query_row("SELECT COUNT(*) FROM issues WHERE id = ?1", [i], |r| r.get(0)).map_err(db(m))?;
        if ok == 0 {
            return fail(m, "issue does not exist");
        }
    }
    if let Some(p) = &project {
        let deleted: Option<Option<String>> = tx.query_row("SELECT deleted_at FROM projects WHERE id = ?1", [p], |r| r.get(0)).optional().map_err(db(m))?;
        match deleted {
            None => return fail(m, "project does not exist"),
            Some(Some(_)) => return fail(m, "that project was deleted; restore it first"),
            Some(None) => {}
        }
    }
    if let Some(e) = data.get("requester_email").cloned().filter(|v| !v.is_null()) {
        let Some(n) = e.as_str().and_then(crate::auth::normalize_email) else { return fail(m, "requester_email is not an email address") };
        data.insert("requester_email".into(), json!(n));
    }
    let customer = match data.get("customer_id") {
        Some(v) => v.as_str().filter(|v| !v.is_empty()).map(str::to_string),
        None => before.and_then(|b| b["customer_id"].as_str()).map(str::to_string),
    };
    let customer = match customer {
        Some(c) => c,
        None => {
            let email = s(data, "requester_email").map(str::to_string);
            match email.as_deref().map(|e| customer_for_email(tx, e)).transpose().map_err(db(m))?.flatten() {
                Some(c) => {
                    data.insert("customer_id".into(), json!(c));
                    c
                }
                None => return fail(m, "pick a customer: no customer matches the requester's email"),
            }
        }
    };
    if read_row(tx, &CUSTOMERS, &customer).map_err(db(m))?.is_none() {
        return fail(m, "customer does not exist");
    }
    if let Some(u) = data.get("source_url").cloned().filter(|v| !v.is_null()) {
        let ok = u.as_str().map(str::trim).is_some_and(|u| u.starts_with("https://") || u.starts_with("http://"));
        if !ok {
            return fail(m, "source_url must be a web address (http or https)");
        }
    }
    for k in ["requester_name", "body"] {
        if let Some(v) = data.get(k)
            && !v.is_null()
            && !v.is_string()
        {
            return fail(m, format!("{k} must be text"));
        }
    }
    Ok(())
}

/// `{"merge_into": target}`: the source's requests and followers move to the target, its domains
/// and external IDs join the target's, and the source is deleted. Nothing else may change in the
/// same write. Clears `data`, so the store writes nothing more.
fn merge(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if data.len() != 1 {
        return fail(m, "merge_into must be sent on its own");
    }
    let Some(target) = s(data, "merge_into").map(str::to_string) else { return fail(m, "merge_into needs the id of the customer to merge into") };
    let source = m.id.clone();
    if target == source {
        return fail(m, "a customer cannot be merged into itself");
    }
    let Some(t) = read_row(tx, &CUSTOMERS, &target).map_err(db(m))? else { return fail(m, "the customer to merge into does not exist") };
    let mid = m.mutation_id.as_deref();
    // Requests follow the customer.
    let reqs: Vec<String> =
        tx.prepare("SELECT id FROM customer_requests WHERE customer_id = ?1").and_then(|mut st| st.query_map([&source], |r| r.get(0))?.collect()).map_err(db(m))?;
    for id in reqs {
        tx.execute("UPDATE customer_requests SET customer_id = ?2, updated_at = ?3 WHERE id = ?1", params![id, target, ctx.ts]).map_err(db(m))?;
        record(tx, ctx, &CUSTOMER_REQUESTS, &id, mid).map_err(db(m))?;
    }
    // Followers too, once each.
    let subs: Vec<(String, String)> = tx
        .prepare("SELECT id, user_id FROM customer_subscriptions WHERE customer_id = ?1")
        .and_then(|mut st| st.query_map([&source], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .map_err(db(m))?;
    for (id, user) in subs {
        let dup: i64 = tx
            .query_row("SELECT COUNT(*) FROM customer_subscriptions WHERE customer_id = ?1 AND user_id = ?2", params![target, user], |r| r.get(0))
            .map_err(db(m))?;
        if dup == 0 {
            tx.execute("UPDATE customer_subscriptions SET customer_id = ?2 WHERE id = ?1", params![id, target]).map_err(db(m))?;
            record(tx, ctx, &CUSTOMER_SUBSCRIPTIONS, &id, mid).map_err(db(m))?;
        }
    }
    // Domains and external IDs join the target's; attributes the target lacks are kept.
    let union = |k: &str| -> Json {
        let mut list = strings(&t[k]);
        for v in strings(&before[k]) {
            if !list.iter().any(|x| x.eq_ignore_ascii_case(&v)) {
                list.push(v);
            }
        }
        json!(list)
    };
    let (domains, external) = (union("domains"), union("external_ids"));
    let keep = |k: &str| if t[k].is_null() { before[k].clone() } else { t[k].clone() };
    let as_sql = |v: &Json| -> Option<String> { v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string())) };
    tx.execute(
        "UPDATE customers SET domains = ?2, external_ids = ?3, logo_url = ?4, revenue = ?5, size = ?6, tier_id = ?7, status_id = ?8, owner_id = ?9, updated_at = ?10 WHERE id = ?1",
        params![
            target,
            domains.to_string(),
            external.to_string(),
            as_sql(&keep("logo_url")),
            keep("revenue").as_i64(),
            keep("size").as_i64(),
            as_sql(&keep("tier_id")),
            as_sql(&keep("status_id")),
            as_sql(&keep("owner_id")),
            ctx.ts
        ],
    )
    .map_err(db(m))?;
    record(tx, ctx, &CUSTOMERS, &target, mid).map_err(db(m))?;
    // Favorites of the source point at the target (or go, when the person has both).
    let favs: Vec<(String, String)> = tx
        .prepare("SELECT id, user_id FROM favorites WHERE kind = 'customer' AND target_id = ?1")
        .and_then(|mut st| st.query_map([&source], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .map_err(db(m))?;
    for (id, user) in favs {
        let dup: i64 = tx
            .query_row("SELECT COUNT(*) FROM favorites WHERE kind = 'customer' AND target_id = ?1 AND user_id = ?2", params![target, user], |r| r.get(0))
            .map_err(db(m))?;
        if dup == 0 {
            tx.execute("UPDATE favorites SET target_id = ?2 WHERE id = ?1", params![id, target]).map_err(db(m))?;
            record(tx, ctx, &schema::FAVORITES, &id, mid).map_err(db(m))?;
        }
    }
    delete_cascading(tx, ctx, &CUSTOMERS, &source, mid).map_err(db(m))?;
    data.clear();
    Ok(())
}

// ---- derived alerts ---------------------------------------------------------------------------

/// The people who follow `customer`.
pub fn followers(conn: &Connection, customer: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare_cached("SELECT user_id FROM customer_subscriptions WHERE customer_id = ?1 ORDER BY created_at")?;
    stmt.query_map([customer], |r| r.get(0))?.collect()
}

fn issue_followers(conn: &Connection, issue: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare_cached("SELECT user_id FROM issue_subscriptions WHERE issue_id = ?1 ORDER BY created_at")?;
    stmt.query_map([issue], |r| r.get(0))?.collect()
}

fn request_target(row: &Json) -> Option<Target> {
    match (row["issue_id"].as_str(), row["project_id"].as_str()) {
        (Some(i), _) => Some(Target::Issue(i.to_string())),
        (_, Some(p)) => Some(Target::Project(p.to_string())),
        _ => None,
    }
}

/// One alert about a request to `user`, never to guests (they never see customer data).
#[allow(clippy::too_many_arguments)]
fn alert(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, user: &str, kind: &str, request: &Json, mid: Option<&str>) -> rusqlite::Result<bool> {
    if is_guest(tx, user)? || !settings(tx)?.enabled {
        return Ok(false);
    }
    let Some(target) = request_target(request) else { return Ok(false) };
    let customer = request["customer_id"].as_str().unwrap_or_default();
    let name: Option<String> = tx.query_row("SELECT name FROM customers WHERE id = ?1", [customer], |r| r.get(0)).optional()?;
    let data = json!({ "customer_id": customer, "customer_name": name, "request_id": request["id"], "important": request["important"] });
    notify_about(tx, ctx, user, kind, &[target], None, data, mid)
}

pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> rusqlite::Result<()> {
    let mid = m.mutation_id.as_deref();
    match entity.name {
        "customer_settings" => {
            let on = settings(tx)?.enabled;
            let was = before.and_then(|b| b["enabled"].as_bool()).unwrap_or(false);
            if on && !was {
                add_defaults(tx, ctx, mid)?;
            }
        }
        "customer_requests" => {
            if ctx.actor_id.is_empty() {
                return Ok(());
            }
            let Some(after) = read_row(tx, entity, &m.id)? else { return Ok(()) };
            let customer = after["customer_id"].as_str().unwrap_or_default().to_string();
            let mut told: Vec<String> = vec![];
            if before.is_none() {
                // Who follows the issue (or project) hears of a new request on it.
                let audience = match (after["issue_id"].as_str(), after["project_id"].as_str()) {
                    (Some(i), _) => issue_followers(tx, i)?,
                    (_, Some(p)) => crate::project_updates::subscribers(tx, p)?,
                    _ => vec![],
                };
                for u in audience {
                    if alert(tx, ctx, &u, "customer_request", &after, mid)? {
                        told.push(u);
                    }
                }
                for u in followers(tx, &customer)? {
                    if told.contains(&u) {
                        continue;
                    }
                    let kind = if after["important"].as_bool() == Some(true) { "customer_request_important" } else { "customer_request_added" };
                    if alert(tx, ctx, &u, kind, &after, mid)? {
                        told.push(u);
                    }
                }
            } else if after["important"].as_bool() == Some(true) && before.and_then(|b| b["important"].as_bool()) != Some(true) {
                for u in followers(tx, &customer)? {
                    alert(tx, ctx, &u, "customer_request_important", &after, mid)?;
                }
            }
        }
        "issues" => {
            let (Some(b), Some(after)) = (before, read_row(tx, entity, &m.id)?) else { return Ok(()) };
            if b["state_id"] == after["state_id"] {
                return Ok(());
            }
            let ty = |state: &Json| -> rusqlite::Result<Option<String>> {
                match state.as_str() {
                    Some(id) => tx.query_row("SELECT type FROM workflow_states WHERE id = ?1", [id], |r| r.get(0)).optional(),
                    None => Ok(None),
                }
            };
            let (old, new) = (ty(&b["state_id"])?, ty(&after["state_id"])?);
            if old == new {
                return Ok(());
            }
            closed(tx, ctx, "issue_id", &m.id, new.as_deref(), mid)?;
        }
        "projects" => {
            let (Some(b), Some(after)) = (before, read_row(tx, entity, &m.id)?) else { return Ok(()) };
            if b["status"] != after["status"] {
                closed(tx, ctx, "project_id", &m.id, after["status"].as_str(), mid)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The issue or project (`column`, `id`) moved into a state of type `new`: when that is completed
/// or canceled, each of its requests' customers' followers hear of it.
fn closed(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, column: &str, id: &str, new: Option<&str>, mid: Option<&str>) -> rusqlite::Result<()> {
    let kind = match new {
        Some("completed") => "customer_request_completed",
        Some("canceled") => "customer_request_canceled",
        _ => return Ok(()),
    };
    let rows = crate::compat::db::rows(tx, &CUSTOMER_REQUESTS, &format!("WHERE {column} = ?1 ORDER BY created_at"), [id])?;
    let mut told: Vec<String> = vec![];
    for r in rows {
        for u in followers(tx, r["customer_id"].as_str().unwrap_or_default())? {
            if told.contains(&u) {
                continue;
            }
            if alert(tx, ctx, &u, kind, &r, mid)? {
                told.push(u);
            }
        }
    }
    Ok(())
}

/// Default statuses and tiers, when there are none yet.
fn add_defaults(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, mid: Option<&str>) -> rusqlite::Result<()> {
    for (table, entity, list) in [("customer_statuses", &CUSTOMER_STATUSES, DEFAULT_STATUSES), ("customer_tiers", &CUSTOMER_TIERS, DEFAULT_TIERS)] {
        let n: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?;
        if n > 0 {
            continue;
        }
        for (i, (name, color)) in list.iter().enumerate() {
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                &format!("INSERT INTO {table} (id, name, color, position, created_at) VALUES (?1, ?2, ?3, ?4, ?5)"),
                params![id, name, color, (i + 1) as f64, ctx.ts],
            )?;
            record(tx, ctx, entity, &id, mid)?;
        }
    }
    Ok(())
}

// ---- access -----------------------------------------------------------------------------------

/// Whether a saved view's filters mention a customer field (`customer`, `customerCount`,
/// `customerTier`…): such views are kept from guests (CUST-22).
pub fn view_mentions_customers(row: &Json) -> bool {
    fn walk(v: &Json) -> bool {
        match v {
            Json::Object(o) => {
                o.get("field").and_then(Json::as_str).is_some_and(|f| f.starts_with("customer"))
                    || o.get("grouping").and_then(Json::as_str).is_some_and(|f| f.starts_with("customer"))
                    || o.get("ordering").and_then(Json::as_str).is_some_and(|f| f.starts_with("customer"))
                    || o.values().any(walk)
            }
            Json::Array(a) => a.iter().any(walk),
            Json::String(s) if s.starts_with('{') || s.starts_with('[') => serde_json::from_str::<Json>(s).is_ok_and(|v| walk(&v)),
            _ => false,
        }
    }
    walk(&row["filters"]) || walk(&row["display"])
}

// ---- requests as text: CSV export and the agent ----------------------------------------------

/// What a request list is about: one issue, one project or one customer.
#[derive(Clone, Debug)]
pub enum Scope {
    Issue(String),
    Project(String),
    Customer(String),
}

/// The requests `access` may see for `scope`, newest first, each with its customer's name and
/// its issue's or project's label (identifier and title, or name) and status.
pub fn requests_for(conn: &Connection, access: &crate::access::Access, scope: &Scope) -> rusqlite::Result<Vec<Json>> {
    let (clause, id) = match scope {
        Scope::Issue(i) => ("WHERE issue_id = ?1", i),
        Scope::Project(p) => ("WHERE project_id = ?1", p),
        Scope::Customer(c) => ("WHERE customer_id = ?1", c),
    };
    let rows = crate::access::rows_for(conn, access, &CUSTOMER_REQUESTS, &format!("{clause} ORDER BY created_at DESC"), [id])?;
    let mut out = vec![];
    for r in rows {
        let customer: Option<(String, Option<String>, Option<String>)> = conn
            .query_row(
                "SELECT c.name, t.name, s.name FROM customers c LEFT JOIN customer_tiers t ON t.id = c.tier_id LEFT JOIN customer_statuses s ON s.id = c.status_id WHERE c.id = ?1",
                [r["customer_id"].as_str().unwrap_or_default()],
                |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?)),
            )
            .optional()?;
        let (on, status): (String, Option<String>) = if let Some(i) = r["issue_id"].as_str() {
            conn.query_row(
                "SELECT t.key || '-' || i.number || ' ' || i.title, s.name FROM issues i JOIN teams t ON t.id = i.team_id LEFT JOIN workflow_states s ON s.id = i.state_id WHERE i.id = ?1",
                [i],
                |x| Ok((x.get(0)?, x.get(1)?)),
            )
            .optional()?
            .unwrap_or_default()
        } else if let Some(p) = r["project_id"].as_str() {
            conn.query_row("SELECT name, status FROM projects WHERE id = ?1", [p], |x| Ok((x.get(0)?, x.get(1)?))).optional()?.unwrap_or_default()
        } else {
            Default::default()
        };
        let (cname, tier, cstatus) = customer.unwrap_or_default();
        let mut row = r.clone();
        if let Some(o) = row.as_object_mut() {
            o.insert("customer_name".into(), json!(cname));
            o.insert("customer_tier".into(), json!(tier));
            o.insert("customer_status".into(), json!(cstatus));
            o.insert("target".into(), json!(on));
            o.insert("target_status".into(), json!(status));
        }
        out.push(row);
    }
    Ok(out)
}

/// The CSV of `requests_for`: one line per request.
pub fn requests_csv(rows: &[Json]) -> String {
    use crate::exports::line;
    let mut out = line(&["Customer", "Tier", "Customer status", "Request", "Important", "Requester", "Requester email", "Source", "Issue or project", "Status", "Created"]);
    let t = |r: &Json, k: &str| r[k].as_str().unwrap_or_default().to_string();
    for r in rows {
        out.push_str(&line(&[
            t(r, "customer_name"),
            t(r, "customer_tier"),
            t(r, "customer_status"),
            t(r, "body"),
            if r["important"].as_bool() == Some(true) { "Yes".into() } else { "No".into() },
            t(r, "requester_name"),
            t(r, "requester_email"),
            t(r, "source_url"),
            t(r, "target"),
            t(r, "target_status"),
            t(r, "created_at"),
        ]));
    }
    out
}

/// The agent's `get_customer_requests` tool: requests for a customer (by name, domain or id), an
/// issue (identifier or id) or a project (name or id), with a short tally the agent summarizes.
pub fn agent_requests(conn: &Connection, access: &crate::access::Access, args: &Map<String, Json>) -> Result<Json, String> {
    if access.guest {
        return Err("customer data is not available to guests".into());
    }
    if !settings(conn).map_err(|e| e.to_string())?.enabled {
        return Err("customer requests are turned off in this workspace".into());
    }
    let arg = |k: &str| args.get(k).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty());
    let scope = if let Some(c) = arg("customer") {
        let found: Option<String> = conn
            .query_row(
                "SELECT c.id FROM customers c WHERE c.id = ?1 OR lower(c.name) = lower(?1) OR EXISTS (SELECT 1 FROM json_each(c.domains) j WHERE j.value = lower(?1)) LIMIT 1",
                [c],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Scope::Customer(found.ok_or("no customer matches that")?)
    } else if let Some(i) = arg("issue") {
        let issue = crate::lookup::issue(conn, i)?;
        if !access.sees_row(conn, "issues", &issue).map_err(|e| e.to_string())? {
            return Err("no issue matches that".into());
        }
        Scope::Issue(issue["id"].as_str().unwrap_or_default().to_string())
    } else if let Some(p) = arg("project") {
        let project = crate::lookup::project(conn, p)?;
        if !access.sees_row(conn, "projects", &project).map_err(|e| e.to_string())? {
            return Err("no project matches that".into());
        }
        Scope::Project(project["id"].as_str().unwrap_or_default().to_string())
    } else {
        return Err("name a customer, an issue or a project".into());
    };
    let rows = requests_for(conn, access, &scope).map_err(|e| e.to_string())?;
    let important = rows.iter().filter(|r| r["important"].as_bool() == Some(true)).count();
    let mut customers: Vec<String> = vec![];
    for r in &rows {
        let n = r["customer_name"].as_str().unwrap_or_default().to_string();
        if !customers.contains(&n) {
            customers.push(n);
        }
    }
    let requests: Vec<Json> = rows
        .iter()
        .map(|r| {
            json!({
                "customer": r["customer_name"], "tier": r["customer_tier"], "quote": r["body"], "important": r["important"],
                "requester": r["requester_name"], "source_url": r["source_url"], "on": r["target"], "status": r["target_status"], "created_at": r["created_at"],
            })
        })
        .collect();
    Ok(json!({ "count": rows.len(), "important": important, "customers": customers, "requests": requests }))
}

// ---- HTTP: CSV export -------------------------------------------------------------------------

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use std::collections::HashMap;
use std::sync::Arc;

pub fn router(store: Arc<crate::Store>) -> Router {
    Router::new().route("/api/customer-requests.csv", get(export_csv)).with_state(store)
}

/// `GET /api/customer-requests.csv?issue=<id>|project=<id>|customer=<id>`: the requests on one
/// issue, project or customer as CSV (IMP-05). Guests get 403.
async fn export_csv(State(store): State<Arc<crate::Store>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let viewer = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let scope = match (q.get("issue"), q.get("project"), q.get("customer")) {
        (Some(i), None, None) => Scope::Issue(i.clone()),
        (None, Some(p), None) => Scope::Project(p.clone()),
        (None, None, Some(c)) => Scope::Customer(c.clone()),
        _ => return crate::auth::error(StatusCode::BAD_REQUEST, "pass one of issue, project or customer"),
    };
    let result = store.with_conn(|c| -> rusqlite::Result<Result<(String, usize), (StatusCode, &'static str)>> {
        let access = crate::access::Access::for_user(c, &viewer)?;
        if access.guest {
            return Ok(Err((StatusCode::FORBIDDEN, "guests cannot see customer data")));
        }
        let visible = match &scope {
            Scope::Issue(i) => match read_row(c, &schema::ISSUES, i)? {
                Some(r) => access.sees_row(c, "issues", &r)?,
                None => false,
            },
            Scope::Project(p) => match read_row(c, &schema::PROJECTS, p)? {
                Some(r) => access.sees_row(c, "projects", &r)?,
                None => false,
            },
            Scope::Customer(id) => read_row(c, &CUSTOMERS, id)?.is_some(),
        };
        if !visible {
            return Ok(Err((StatusCode::NOT_FOUND, "nothing to export there")));
        }
        let rows = requests_for(c, &access, &scope)?;
        Ok(Ok((requests_csv(&rows), rows.len())))
    });
    match result {
        Ok(Ok((csv, n))) => {
            let mut res = (StatusCode::OK, csv).into_response();
            let h = res.headers_mut();
            h.insert(header::CONTENT_TYPE, "text/csv; charset=utf-8".parse().expect("header"));
            h.insert(header::CONTENT_DISPOSITION, "attachment; filename=\"customer-requests.csv\"".parse().expect("header"));
            if let Ok(v) = n.to_string().parse() {
                h.insert("x-row-count", v);
            }
            res
        }
        Ok(Err((status, msg))) => crate::auth::error(status, msg),
        Err(e) => crate::auth::internal(e),
    }
}

// ---- demo data --------------------------------------------------------------------------------

/// Turns customers on and adds three customers with requests to the demo workspace (`seed::demo`).
pub fn demo(store: &crate::Store, admin: &str, issues: &[String], projects: &[String]) -> anyhow::Result<()> {
    let mm = |entity: &str, id: &str, kind: &str, data: Json| -> Mutation {
        serde_json::from_value(json!({ "entity": entity, "id": id, "kind": kind, "data": data })).expect("mutation")
    };
    // The server itself switches it on (the demo's first user need not be an admin).
    store.mutate("", None, &[mm("customer_settings", SETTINGS_ID, "update", json!({ "enabled": true }))]).map_err(|e| anyhow::anyhow!(e.message))?;
    let (tiers, statuses) = store.with_conn(|c| -> rusqlite::Result<(Vec<String>, Vec<String>)> {
        let ids = |t: &str| -> rusqlite::Result<Vec<String>> { c.prepare(&format!("SELECT id FROM {t} ORDER BY position"))?.query_map([], |r| r.get(0))?.collect() };
        Ok((ids("customer_tiers")?, ids("customer_statuses")?))
    })?;
    let id = || uuid::Uuid::new_v4().to_string();
    let (acme, globex, initech) = (id(), id(), id());
    let mut muts = vec![
        mm("customers", &acme, "create", json!({ "name": "Acme Corp", "domains": ["acme.com"], "external_ids": ["crm-1001"], "revenue": 240000, "size": 1200, "tier_id": tiers.first(), "status_id": statuses.first(), "owner_id": admin })),
        mm("customers", &globex, "create", json!({ "name": "Globex", "domains": ["globex.io"], "revenue": 86000, "size": 300, "tier_id": tiers.get(1), "status_id": statuses.first() })),
        mm("customers", &initech, "create", json!({ "name": "Initech", "domains": ["initech.com"], "revenue": 12000, "size": 45, "tier_id": tiers.get(2), "status_id": statuses.get(1) })),
    ];
    let quotes = [
        (&acme, "We need SSO before rolling this out to the whole company.", true, "Dana Ruiz", "dana@acme.com"),
        (&globex, "Exports should keep our custom fields.", false, "Lee Park", "lee@globex.io"),
        (&acme, "Offline mode on the train would help our field team.", false, "Sam Okafor", "sam@acme.com"),
        (&initech, "A weekly email digest would save us a meeting.", false, "Bill Lumbergh", "bill@initech.com"),
    ];
    for (i, (customer, body, important, name, email)) in quotes.iter().enumerate() {
        let Some(issue) = issues.get(i) else { break };
        muts.push(mm("customer_requests", &id(), "create", json!({ "customer_id": customer, "issue_id": issue, "body": body, "important": important, "requester_name": name, "requester_email": email, "source_url": format!("https://support.example.com/tickets/{}", 4800 + i) })));
    }
    if let Some(p) = projects.first() {
        muts.push(mm("customer_requests", &id(), "create", json!({ "customer_id": globex, "project_id": p, "body": "This project is the main reason we renewed.", "requester_name": "Lee Park" })));
    }
    store.mutate(admin, None, &muts).map_err(|e| anyhow::anyhow!(e.message))?;
    Ok(())
}
