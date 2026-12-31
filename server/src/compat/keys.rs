//! Personal API keys (API-03), scoped keys (API-04) and the admin view of every key (API-05).
//!
//! - A key is a `tokens` row labelled `api-key: <label>` (so suspension and demotion to guest
//!   delete it with every other API credential, `members::revoke_credentials`) plus an
//!   `api_keys` row with its id and limits. Deleting the token deletes the `api_keys` row.
//! - A scoped key carries permission levels (`read`, `write`, `admin`, `issues:create`,
//!   `comments:create`) and/or a list of teams. Scoped keys work only on `/graphql`:
//!   `Store::authenticate` refuses them, so `/api/*`, sync and `/mcp` never see one with a
//!   person's full rights. A team-limited key reads only inside its teams (`Caller::access`) and
//!   every write it makes must stay inside them ([`writes_within`]).
//! - Members list and revoke their own keys; admins list every key in the workspace and revoke
//!   any of them, or all at once. Whether non-admins may mint keys is the workspace permission
//!   `create_api_keys`, which admins set (`members::PERMISSIONS`).
//! - Only someone signed in makes keys and revokes them ([`in_person`]). A key can list its
//!   person's keys and revoke itself, and no other.

use super::{Caller, CompatState, Credential, authenticate};
use crate::access::{Access, Resolver};
use crate::store::{Mutation, Store, hash_token, read_row};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS api_keys (
  id TEXT PRIMARY KEY,
  token_hash TEXT NOT NULL UNIQUE REFERENCES tokens(token_hash) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  label TEXT NOT NULL,
  scopes TEXT,
  team_ids TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS api_keys_user ON api_keys(user_id);
"#;

/// Give every API key made before `api_keys` existed an id (full access, no limits). Runs on
/// every open; once every key has a row it inserts nothing.
pub fn backfill(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO api_keys (id, token_hash, user_id, label, created_at) \
         SELECT lower(hex(randomblob(16))), t.token_hash, t.user_id, trim(substr(t.label, 9)), t.created_at FROM tokens t \
         WHERE t.label LIKE 'api-key:%' AND NOT EXISTS (SELECT 1 FROM api_keys k WHERE k.token_hash = t.token_hash)",
        [],
    )
}

/// What a key may do. The default is a full-access key.
#[derive(Clone, Debug, Default)]
pub struct Limits {
    /// Permission levels; `None` for every permission.
    pub scopes: Option<Vec<String>>,
    /// Team ids; `None` for every team the person sees.
    pub teams: Option<Vec<String>>,
}

impl Limits {
    /// Check a mint request: known levels, teams the person can see (by id or key).
    pub fn parse(store: &Store, user: &str, scopes: Option<&[String]>, teams: Option<&[String]>) -> Result<Limits, String> {
        let scopes = match scopes {
            None => None,
            Some(list) => Some(super::oauth::parse_scopes(&list.join(" "))?),
        };
        let teams = match teams {
            None => None,
            Some([]) => return Err("teamIds must list at least one team; leave it out for every team".into()),
            Some(list) => {
                let access = store.access_for(user).map_err(|e| e.to_string())?;
                let mut ids = vec![];
                for t in list {
                    let id: Option<String> = store
                        .with_conn(|c| c.query_row("SELECT id FROM teams WHERE id = ?1 OR upper(key) = upper(?1)", [t], |r| r.get(0)).optional())
                        .map_err(|e| e.to_string())?;
                    match id {
                        Some(id) if access.sees_team(&id) => {
                            if !ids.contains(&id) {
                                ids.push(id)
                            }
                        }
                        _ => return Err(format!("no team `{t}` that you can see")),
                    }
                }
                Some(ids)
            }
        };
        if teams.is_some() && scopes.as_ref().is_none_or(|s| s.iter().any(|x| x == "admin")) {
            return Err("a key limited to teams cannot carry the `admin` level: send `scopes` without `admin`".into());
        }
        Ok(Limits { scopes, teams })
    }
}

/// Mint a key for `user`. Returns the key (shown once) and its listing row.
pub fn create(store: &Store, user: &str, label: &str, limits: &Limits) -> anyhow::Result<(String, Value)> {
    let key = format!("tangent_api_{}", uuid::Uuid::new_v4().simple());
    let id = uuid::Uuid::new_v4().to_string();
    let ts = crate::time::format_ts(store.now_ms());
    let scopes = limits.scopes.as_ref().map(|s| s.join(" "));
    let teams = limits.teams.as_ref().map(|t| serde_json::to_string(t).unwrap_or_default());
    store.with_conn(|c| -> rusqlite::Result<()> {
        let tx = c.unchecked_transaction()?;
        tx.execute("INSERT INTO tokens (token_hash, user_id, label, created_at) VALUES (?1, ?2, ?3, ?4)", params![hash_token(&key), user, format!("api-key: {label}"), ts])?;
        tx.execute(
            "INSERT INTO api_keys (id, token_hash, user_id, label, scopes, team_ids, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, hash_token(&key), user, label, scopes, teams, ts],
        )?;
        tx.commit()
    })?;
    let row = store.with_conn(|c| one(c, &id))?.unwrap_or(Value::Null);
    Ok((key, row))
}

/// Whether the token with this hash is a personal API key, limited or not.
pub(crate) fn is_key(c: &Connection, hash: &str) -> rusqlite::Result<bool> {
    c.query_row("SELECT EXISTS (SELECT 1 FROM tokens WHERE token_hash = ?1 AND label LIKE 'api-key:%')", [hash], |r| r.get(0))
}

/// The caller behind a personal API key or native token (`None` if unknown or inactive).
/// A sign-in session counts as used here as everywhere else: one idle for 30 days is refused
/// and deleted, and a live one's last use and address are brought up to date
/// (`security::sessions::check_and_touch`).
pub fn caller(store: &Store, token: &str) -> Option<Caller> {
    let hash = hash_token(token);
    let now = store.now_ms();
    let row: Option<(String, Option<String>, Option<String>)> = store.with_conn(|c| {
        let row = c
            .query_row(
                "SELECT t.user_id, k.scopes, k.team_ids FROM tokens t JOIN users u ON u.id = t.user_id \
                 LEFT JOIN api_keys k ON k.token_hash = t.token_hash \
                 WHERE t.token_hash = ?1 AND u.kind = 'person' AND u.active = 1",
                [&hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .ok()
            .flatten();
        row.filter(|_| crate::security::sessions::check_and_touch(c, &hash, now).unwrap_or(false))
    });
    let (user_id, scopes, teams) = row?;
    if scopes.is_none() && teams.is_none() {
        return Some(Caller::full(user_id));
    }
    Some(Caller {
        user_id,
        scopes: scopes.map(|s| s.split_whitespace().map(str::to_string).collect()),
        credential: Credential::ScopedKey,
        teams: teams.map(|t| serde_json::from_str::<Vec<String>>(&t).unwrap_or_default().into_iter().collect()),
    })
}

/// Whether every mutation stays inside the teams a team-limited caller may reach: the row as
/// it is and as it will be must both be visible through `access` (the narrowed one), and a
/// project must belong only to those teams, before and after (never to none).
pub fn writes_within(conn: &Connection, access: &Access, muts: &[Mutation]) -> rusqlite::Result<bool> {
    let mut r = Resolver::new(conn);
    for m in muts {
        let Some(entity) = crate::schema::entity(&m.entity) else { return Ok(false) };
        let before = read_row(conn, entity, &m.id)?;
        if let Some(b) = &before
            && !access.sees(&r.scope(entity.name, b)?)
        {
            return Ok(false);
        }
        // A project belongs to every team it is linked to: it is inside the limit only when all
        // of them are (a project with no team belongs to the whole workspace).
        let project_inside = |row: &Value| {
            let teams: Vec<&str> = row["team_ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            !teams.is_empty() && teams.iter().all(|t| access.teams.contains(*t))
        };
        if entity.name == "projects"
            && let Some(b) = &before
            && !project_inside(b)
        {
            return Ok(false);
        }
        if m.kind != "delete" {
            let mut after = before.clone().unwrap_or_else(|| json!({}));
            if let Some(o) = after.as_object_mut() {
                o.insert("id".into(), json!(m.id));
                for (k, v) in &m.data {
                    o.insert(k.clone(), v.clone());
                }
            }
            if !access.sees(&r.scope(entity.name, &after)?) || (entity.name == "projects" && !project_inside(&after)) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

// ---- listing and revoking ------------------------------------------------------------------

const SELECT: &str = "SELECT k.id, k.label, k.scopes, k.team_ids, k.created_at, k.user_id, u.name, u.email FROM api_keys k JOIN users u ON u.id = k.user_id";

fn to_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let scopes: Option<String> = r.get(2)?;
    let teams: Option<String> = r.get(3)?;
    Ok(json!({
        "id": r.get::<_, String>(0)?,
        "label": r.get::<_, String>(1)?,
        "scopes": scopes.map(|s| s.split_whitespace().map(str::to_string).collect::<Vec<_>>()),
        "teamIds": teams.and_then(|t| serde_json::from_str::<Value>(&t).ok()),
        "createdAt": r.get::<_, String>(4)?,
        "userId": r.get::<_, String>(5)?,
        "userName": r.get::<_, String>(6)?,
        "userEmail": r.get::<_, Option<String>>(7)?,
    }))
}

fn one(c: &Connection, id: &str) -> rusqlite::Result<Option<Value>> {
    c.query_row(&format!("{SELECT} WHERE k.id = ?1"), [id], to_json).optional()
}

fn list(c: &Connection, user: Option<&str>) -> rusqlite::Result<Vec<Value>> {
    let sql = format!("{SELECT} WHERE (?1 IS NULL OR k.user_id = ?1) ORDER BY k.created_at DESC, k.id");
    c.prepare(&sql)?.query_map([user], to_json)?.collect()
}

fn reply(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn error(status: StatusCode, message: &str) -> Response {
    reply(status, json!({ "error": { "message": message } }))
}

/// The signed-in person, with a native token or a full-access key.
fn full_caller(st: &CompatState, headers: &HeaderMap) -> Result<Caller, Response> {
    authenticate(&st.store, headers).filter(Caller::is_full).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "sign in with a Tangent token or API key"))
}

/// The hash of the token this request carries, sent bare or as `Bearer`, as `authenticate` reads it.
fn asking(headers: &HeaderMap) -> String {
    let raw = headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or_default().trim();
    hash_token(raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")).unwrap_or(raw).trim())
}

/// `full_caller`, but no API key (`auth::in_person`, for these routes that also take a bare token).
pub(super) fn in_person(st: &CompatState, headers: &HeaderMap) -> Result<Caller, Response> {
    let c = full_caller(st, headers)?;
    crate::auth::no_key(&st.store, &asking(headers))?;
    Ok(c)
}

fn admin_caller(st: &CompatState, headers: &HeaderMap) -> Result<Caller, Response> {
    let c = full_caller(st, headers)?;
    let role = st.store.with_conn(|conn| crate::auth::role_of(conn, &c.user_id)).ok().flatten().unwrap_or_default();
    if crate::access::is_admin_role(&role) { Ok(c) } else { Err(error(StatusCode::FORBIDDEN, "only workspace admins can do this")) }
}

/// Delete keys by id (and their tokens). Returns how many went.
fn delete(st: &CompatState, ids: &[String]) -> rusqlite::Result<usize> {
    st.store.with_conn(|c| {
        let tx = c.unchecked_transaction()?;
        let mut n = 0;
        for id in ids {
            let hash: Option<String> = tx.query_row("SELECT token_hash FROM api_keys WHERE id = ?1", [id], |r| r.get(0)).optional()?;
            if let Some(h) = hash {
                tx.execute("DELETE FROM api_keys WHERE id = ?1", [id])?;
                n += tx.execute("DELETE FROM tokens WHERE token_hash = ?1", [h])?;
            }
        }
        // REST hooks the deleted keys made go with them.
        super::rest_hooks::prune(&tx)?;
        tx.commit()?;
        Ok(n)
    })
}

fn audit(st: &CompatState, headers: &HeaderMap, actor: &str, action: &str, target_user: Option<&str>, data: Value) {
    let origin = crate::audit::Origin::from_headers(headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, action, Some(actor), target_user.map(|u| ("user", u)), data));
}

/// `GET /api/api-keys`: the caller's own keys (never the secret).
pub async fn list_mine(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let c = match full_caller(&st, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    match st.store.with_conn(|conn| list(conn, Some(&c.user_id))) {
        Ok(keys) => reply(StatusCode::OK, json!({ "keys": keys })),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// `DELETE /api/api-keys/{id}`: revoke one of the caller's own keys. A key may revoke itself only.
pub async fn revoke_mine(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let c = match full_caller(&st, &headers) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let key: Option<(String, String)> = st.store.with_conn(|conn| conn.query_row("SELECT user_id, token_hash FROM api_keys WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?))).optional()).ok().flatten();
    let Some((_, hash)) = key.filter(|(owner, _)| *owner == c.user_id) else { return error(StatusCode::NOT_FOUND, "no key with that id") };
    if hash != asking(&headers)
        && let Err(r) = in_person(&st, &headers)
    {
        return r;
    }
    match delete(&st, std::slice::from_ref(&id)) {
        Ok(_) => {
            audit(&st, &headers, &c.user_id, "api_key.revoked", Some(&c.user_id), json!({ "key_id": id }));
            reply(StatusCode::OK, json!({ "revoked": 1 }))
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// `GET /api/admin/api-keys`: every key in the workspace, with its owner (admins).
pub async fn list_all(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = admin_caller(&st, &headers) {
        return r;
    }
    match st.store.with_conn(|conn| list(conn, None)) {
        Ok(keys) => reply(StatusCode::OK, json!({ "keys": keys })),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// `DELETE /api/admin/api-keys/{id}`: revoke anyone's key (admins).
pub async fn revoke_any(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let c = match in_person(&st, &headers).and_then(|_| admin_caller(&st, &headers)) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let owner: Option<String> = st.store.with_conn(|conn| conn.query_row("SELECT user_id FROM api_keys WHERE id = ?1", [&id], |r| r.get(0)).optional()).ok().flatten();
    let Some(owner) = owner else { return error(StatusCode::NOT_FOUND, "no key with that id") };
    match delete(&st, std::slice::from_ref(&id)) {
        Ok(_) => {
            audit(&st, &headers, &c.user_id, "api_key.revoked", Some(&owner), json!({ "key_id": id }));
            reply(StatusCode::OK, json!({ "revoked": 1 }))
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// `POST /api/admin/api-keys/revoke-all` `{userId?}`: revoke every key in the workspace, or
/// every key of one person (admins).
pub async fn revoke_all(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let c = match in_person(&st, &headers).and_then(|_| admin_caller(&st, &headers)) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let body: Value = if body.is_empty() { json!({}) } else { serde_json::from_slice(&body).unwrap_or(json!({})) };
    let user = body.get("userId").and_then(Value::as_str).map(str::to_string);
    let ids: Vec<String> = match st.store.with_conn(|conn| list(conn, user.as_deref())) {
        Ok(keys) => keys.iter().filter_map(|k| k["id"].as_str().map(str::to_string)).collect(),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    match delete(&st, &ids) {
        Ok(n) => {
            audit(&st, &headers, &c.user_id, "api_key.revoked_all", user.as_deref(), json!({ "count": n }));
            reply(StatusCode::OK, json!({ "revoked": n }))
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}
