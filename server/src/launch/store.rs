//! What a launch host keeps: each launch, the people signed in to the wizard and their Google
//! grants, sign-ins in progress, and the codes its relay hands out. Secrets are stored as
//! hashes (launch codes, relay client secrets, session ids, relay codes) or sealed with the
//! server's key (`connections::seal`: a Google refresh token, a Railway token, a launch code
//! the target still needs). Nothing here is synced to the apps.

use crate::store::hash_token;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS launches (
           id TEXT PRIMARY KEY,
           owner_email TEXT NOT NULL,
           owner_name TEXT NOT NULL DEFAULT '',
           team_name TEXT NOT NULL,
           slug TEXT NOT NULL,
           join_domain TEXT,
           target TEXT,
           region TEXT,
           target_account TEXT,
           target_token TEXT,
           target_state TEXT NOT NULL DEFAULT '{}',
           address TEXT NOT NULL DEFAULT '{\"kind\":\"shared\"}',
           sign_in TEXT NOT NULL DEFAULT '{\"google\":true,\"email\":true}',
           invites TEXT NOT NULL DEFAULT 'us',
           status TEXT NOT NULL DEFAULT 'draft',
           steps TEXT NOT NULL DEFAULT '[]',
           code_hash TEXT,
           pending_code TEXT,
           claimed_ms INTEGER,
           tunnel_id TEXT,
           custom_hostname_id TEXT,
           relay_client_id TEXT,
           relay_secret_hash TEXT,
           join_code TEXT,
           notify INTEGER NOT NULL DEFAULT 0,
           error TEXT,
           created_ms INTEGER NOT NULL,
           updated_ms INTEGER NOT NULL,
           ready_ms INTEGER
         );
         CREATE INDEX IF NOT EXISTS launches_owner ON launches(owner_email);
         CREATE INDEX IF NOT EXISTS launches_slug ON launches(slug);
         CREATE UNIQUE INDEX IF NOT EXISTS launches_code ON launches(code_hash) WHERE code_hash IS NOT NULL;
         CREATE UNIQUE INDEX IF NOT EXISTS launches_relay ON launches(relay_client_id) WHERE relay_client_id IS NOT NULL;
         -- The people signed in to the wizard (by Google), and what they granted beyond signing in.
         CREATE TABLE IF NOT EXISTS launch_people (
           email TEXT PRIMARY KEY,
           name TEXT NOT NULL DEFAULT '',
           scopes TEXT NOT NULL DEFAULT '',
           refresh_token TEXT,
           access_token TEXT,
           access_expires_ms INTEGER,
           updated_ms INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS launch_sessions (
           id_hash TEXT PRIMARY KEY,
           email TEXT NOT NULL,
           expires_ms INTEGER NOT NULL
         );
         -- A Google sign-in on its way: the wizard's, a wider grant, or one relayed for a team server.
         CREATE TABLE IF NOT EXISTS launch_logins (
           state_hash TEXT PRIMARY KEY,
           purpose TEXT NOT NULL,
           browser_hash TEXT NOT NULL,
           nonce TEXT NOT NULL,
           verifier TEXT NOT NULL,
           data TEXT NOT NULL DEFAULT '{}',
           expires_ms INTEGER NOT NULL
         );
         -- The relay's authorization codes and access tokens for team servers.
         CREATE TABLE IF NOT EXISTS launch_relay_codes (
           code_hash TEXT PRIMARY KEY,
           kind TEXT NOT NULL,
           client_id TEXT NOT NULL,
           redirect_uri TEXT NOT NULL DEFAULT '',
           challenge TEXT NOT NULL DEFAULT '',
           nonce TEXT NOT NULL DEFAULT '',
           email TEXT NOT NULL,
           name TEXT NOT NULL DEFAULT '',
           subject TEXT NOT NULL,
           expires_ms INTEGER NOT NULL
         );",
    )
}

/// Where a team server runs.
pub const TARGETS: &[&str] = &["computer", "gcp", "aws", "cloudflare", "railway", "server"];
pub const INVITE_MODES: &[&str] = &["us", "google", "link"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Address {
    Shared,
    /// The team's own name, pointed at the shared one with a CNAME.
    Custom { hostname: String },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SignIn {
    pub google: bool,
    /// Email codes for people with no Google account.
    pub email: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    /// waiting, running, done or failed
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// A launch's checklist, by target: only a cloud target has backups of its own to set up.
pub fn steps_for(target: Option<&str>) -> Vec<Step> {
    let cloud = matches!(target, Some("gcp" | "aws" | "railway"));
    let ids: &[&str] = if cloud { &["server", "backups", "address", "signin", "admin"] } else { &["server", "address", "signin", "admin"] };
    ids.iter().map(|id| Step { id: id.to_string(), state: "waiting".into(), detail: None }).collect()
}

pub fn set_step(steps: &[Step], id: &str, state: &str, detail: Option<&str>) -> Vec<Step> {
    steps.iter().map(|s| if s.id == id { Step { id: id.into(), state: state.into(), detail: detail.map(str::to_string) } } else { s.clone() }).collect()
}

#[derive(Clone, Debug)]
pub struct Launch {
    pub id: String,
    pub owner_email: String,
    pub owner_name: String,
    pub team_name: String,
    pub slug: String,
    pub join_domain: Option<String>,
    pub target: Option<String>,
    pub region: Option<String>,
    pub target_account: Option<String>,
    /// Sealed: the person's access to the target (a Railway token).
    pub target_token: Option<String>,
    pub target_state: Json,
    pub address: Address,
    pub sign_in: SignIn,
    pub invites: String,
    pub status: String,
    pub steps: Vec<Step>,
    pub code_hash: Option<String>,
    /// Sealed: the code, kept while the target may need it again (a check, a retry).
    pub pending_code: Option<String>,
    pub claimed_ms: Option<i64>,
    pub tunnel_id: Option<String>,
    pub custom_hostname_id: Option<String>,
    pub relay_client_id: Option<String>,
    pub relay_secret_hash: Option<String>,
    pub join_code: Option<String>,
    pub notify: bool,
    pub error: Option<String>,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub ready_ms: Option<i64>,
}

const COLUMNS: &str = "id, owner_email, owner_name, team_name, slug, join_domain, target, region, target_account, target_token, target_state, address, sign_in, invites, status, steps, code_hash, pending_code, claimed_ms, tunnel_id, custom_hostname_id, relay_client_id, relay_secret_hash, join_code, notify, error, created_ms, updated_ms, ready_ms";

fn from_row(r: &Row<'_>) -> rusqlite::Result<Launch> {
    let parse = |s: String| serde_json::from_str::<Json>(&s).unwrap_or(Json::Null);
    Ok(Launch {
        id: r.get(0)?,
        owner_email: r.get(1)?,
        owner_name: r.get(2)?,
        team_name: r.get(3)?,
        slug: r.get(4)?,
        join_domain: r.get(5)?,
        target: r.get(6)?,
        region: r.get(7)?,
        target_account: r.get(8)?,
        target_token: r.get(9)?,
        target_state: match parse(r.get(10)?) {
            Json::Object(o) => Json::Object(o),
            _ => json!({}),
        },
        address: serde_json::from_value(parse(r.get(11)?)).unwrap_or(Address::Shared),
        sign_in: serde_json::from_value(parse(r.get(12)?)).unwrap_or(SignIn { google: true, email: true }),
        invites: r.get(13)?,
        status: r.get(14)?,
        steps: serde_json::from_value(parse(r.get(15)?)).unwrap_or_default(),
        code_hash: r.get(16)?,
        pending_code: r.get(17)?,
        claimed_ms: r.get(18)?,
        tunnel_id: r.get(19)?,
        custom_hostname_id: r.get(20)?,
        relay_client_id: r.get(21)?,
        relay_secret_hash: r.get(22)?,
        join_code: r.get(23)?,
        notify: r.get::<_, i64>(24)? != 0,
        error: r.get(25)?,
        created_ms: r.get(26)?,
        updated_ms: r.get(27)?,
        ready_ms: r.get(28)?,
    })
}

pub fn read(conn: &Connection, id: &str) -> rusqlite::Result<Option<Launch>> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM launches WHERE id = ?1"), [id], from_row).optional()
}

pub fn by_code(conn: &Connection, code: &str) -> rusqlite::Result<Option<Launch>> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM launches WHERE code_hash = ?1"), [hash_token(code)], from_row).optional()
}

pub fn by_relay_client(conn: &Connection, client_id: &str) -> rusqlite::Result<Option<Launch>> {
    conn.query_row(&format!("SELECT {COLUMNS} FROM launches WHERE relay_client_id = ?1"), [client_id], from_row).optional()
}

pub fn owned_by(conn: &Connection, email: &str) -> rusqlite::Result<Vec<Launch>> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM launches WHERE owner_email = ?1 ORDER BY created_ms DESC LIMIT 20"))?;
    stmt.query_map([email], from_row)?.collect()
}

pub fn in_flight(conn: &Connection) -> rusqlite::Result<Vec<Launch>> {
    let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM launches WHERE status = 'launching'"))?;
    stmt.query_map([], from_row)?.collect()
}

pub fn slug_taken(conn: &Connection, slug: &str, except: Option<&str>) -> rusqlite::Result<bool> {
    conn.query_row("SELECT COUNT(*) > 0 FROM launches WHERE slug = ?1 AND id != ?2", params![slug, except.unwrap_or("")], |r| r.get(0))
}

pub fn insert(conn: &Connection, l: &Launch) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO launches (id, owner_email, owner_name, team_name, slug, join_domain, address, sign_in, invites, status, steps, created_ms, updated_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
        params![
            l.id,
            l.owner_email,
            l.owner_name,
            l.team_name,
            l.slug,
            l.join_domain,
            serde_json::to_string(&l.address).unwrap_or_default(),
            serde_json::to_string(&l.sign_in).unwrap_or_default(),
            l.invites,
            l.status,
            serde_json::to_string(&l.steps).unwrap_or_default(),
            l.created_ms,
        ],
    )?;
    Ok(())
}

/// Writes every column of `l` (but id and created). With `if_status`, only while the launch still
/// has that status, so two ticks never both finish it. True when a row changed.
pub fn save(conn: &Connection, l: &Launch, now_ms: i64, if_status: Option<&str>) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "UPDATE launches SET owner_name = ?2, team_name = ?3, slug = ?4, join_domain = ?5, target = ?6, region = ?7, target_account = ?8, target_token = ?9, \
         target_state = ?10, address = ?11, sign_in = ?12, invites = ?13, status = ?14, steps = ?15, code_hash = ?16, pending_code = ?17, claimed_ms = ?18, \
         tunnel_id = ?19, custom_hostname_id = ?20, relay_client_id = ?21, relay_secret_hash = ?22, join_code = ?23, notify = ?24, error = ?25, updated_ms = ?26, ready_ms = ?27 \
         WHERE id = ?1 AND (?28 IS NULL OR status = ?28)",
        params![
            l.id,
            l.owner_name,
            l.team_name,
            l.slug,
            l.join_domain,
            l.target,
            l.region,
            l.target_account,
            l.target_token,
            l.target_state.to_string(),
            serde_json::to_string(&l.address).unwrap_or_default(),
            serde_json::to_string(&l.sign_in).unwrap_or_default(),
            l.invites,
            l.status,
            serde_json::to_string(&l.steps).unwrap_or_default(),
            l.code_hash,
            l.pending_code,
            l.claimed_ms,
            l.tunnel_id,
            l.custom_hostname_id,
            l.relay_client_id,
            l.relay_secret_hash,
            l.join_code,
            l.notify as i64,
            l.error,
            now_ms,
            l.ready_ms,
            if_status,
        ],
    )?;
    Ok(n > 0)
}

/// Merges `patch` into a launch's target state, read fresh so two writers don't lose keys.
pub fn merge_state(conn: &Connection, id: &str, patch: &Json, now_ms: i64) -> rusqlite::Result<Json> {
    let current: String = conn.query_row("SELECT target_state FROM launches WHERE id = ?1", [id], |r| r.get(0))?;
    let mut state: Json = serde_json::from_str(&current).unwrap_or_else(|_| json!({}));
    if !state.is_object() {
        state = json!({});
    }
    if let (Some(s), Some(p)) = (state.as_object_mut(), patch.as_object()) {
        for (k, v) in p {
            if v.is_null() {
                s.remove(k);
            } else {
                s.insert(k.clone(), v.clone());
            }
        }
    }
    conn.execute("UPDATE launches SET target_state = ?2, updated_ms = ?3 WHERE id = ?1", params![id, state.to_string(), now_ms])?;
    Ok(state)
}

/// Lowercase letters, digits and dashes, one DNS label once the suffix is on.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        let c = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(40).collect();
    out.trim_end_matches('-').to_string()
}

/// Mail domains people use for themselves: anyone there joining by domain would be anyone.
const PERSONAL_MAIL: &[&str] = &[
    "gmail.com", "googlemail.com", "outlook.com", "hotmail.com", "live.com", "msn.com", "yahoo.com", "icloud.com", "me.com", "mac.com", "proton.me", "protonmail.com", "aol.com",
    "gmx.com", "gmx.de", "web.de", "hey.com", "fastmail.com",
];

/// The domain a team can let join on its own: the admin's company domain, never a personal one.
pub fn company_domain(email: &str) -> Option<String> {
    let domain = email.rsplit_once('@')?.1.trim().to_ascii_lowercase();
    (!domain.is_empty() && !PERSONAL_MAIL.contains(&domain.as_str())).then_some(domain)
}

/// A hostname a team may point at its server: two labels or more of letters, digits and dashes.
pub fn valid_hostname(input: &str) -> Option<String> {
    let host = input.trim().to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    if host.len() > 253 {
        return None;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let ok = labels.len() >= 2
        && labels.iter().all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
    ok.then(|| host.to_string())
}

/// A random URL-safe secret of `bytes` random bytes.
pub fn random_code(bytes: usize) -> String {
    use base64::Engine;
    use ring::rand::SecureRandom;
    let mut buf = vec![0u8; bytes];
    let _ = ring::rand::SystemRandom::new().fill(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

// ---- people and their Google grants ------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct Person {
    pub email: String,
    pub name: String,
    pub scopes: Vec<String>,
    /// Sealed with the row's email as associated data.
    pub refresh_token: Option<String>,
    pub access_token: Option<String>,
    pub access_expires_ms: Option<i64>,
}

impl Person {
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }
}

pub fn person(conn: &Connection, email: &str) -> rusqlite::Result<Option<Person>> {
    conn.query_row("SELECT email, name, scopes, refresh_token, access_token, access_expires_ms FROM launch_people WHERE email = ?1", [email], |r| {
        Ok(Person {
            email: r.get(0)?,
            name: r.get(1)?,
            scopes: r.get::<_, String>(2)?.split_whitespace().map(str::to_string).collect(),
            refresh_token: r.get(3)?,
            access_token: r.get(4)?,
            access_expires_ms: r.get(5)?,
        })
    })
    .optional()
}

pub fn save_person(conn: &Connection, p: &Person, now_ms: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO launch_people (email, name, scopes, refresh_token, access_token, access_expires_ms, updated_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
         ON CONFLICT(email) DO UPDATE SET name = excluded.name, scopes = excluded.scopes, refresh_token = excluded.refresh_token, access_token = excluded.access_token, \
         access_expires_ms = excluded.access_expires_ms, updated_ms = excluded.updated_ms",
        params![p.email, p.name, p.scopes.join(" "), p.refresh_token, p.access_token, p.access_expires_ms, now_ms],
    )?;
    Ok(())
}
