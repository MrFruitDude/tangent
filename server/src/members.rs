//! Member administration: role changes, suspension, removal, bulk actions, credential
//! revocation and workspace permissions.
//!
//! - Roles, highest first: `owner`, `admin`, `member`, `guest`. Owners and admins run the
//!   workspace; only owners make or change owners, and the workspace always keeps one active
//!   owner (once it has one) and one active admin or owner.
//! - States: active; suspended (`active = 0`); departed (`active = 0`, `departed_at` set, team
//!   memberships dropped). Pending people are open invites (`/api/invites`). Suspended and
//!   departed people keep their name on past work: their `users` row stays and syncs.
//! - Suspending or removing someone deletes every credential they hold (session tokens, API
//!   keys, OAuth grants and codes, inbound tokens they made, pending email sign-ins). Turning
//!   someone into a guest deletes their API keys, OAuth grants and inbound tokens; their app
//!   session stays, now limited to their teams (`access.rs`).
//! - Workspace permissions (`workspace_settings.workspace_permissions`) say the lowest role that
//!   may do a workspace-level action. Admins set `invite`, `create_teams` and
//!   `create_api_keys`; only owners set the rest.

use crate::audit::{self, Origin};
use crate::auth::{error, internal, json_body, reply, role_of};
use crate::schema;
use crate::store::{Ctx, Store, read_row, record};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;

/// Workspace permissions: (key, default lowest role, who may change it, what it covers).
pub const PERMISSIONS: &[(&str, &str, &str, &str)] = &[
    ("invite", "admin", "admin", "Invite people to the workspace"),
    ("create_teams", "member", "admin", "Create teams"),
    ("manage_integrations", "member", "owner", "Manage webhooks, inbound tokens and other automations"),
    ("create_api_keys", "member", "admin", "Create personal API keys"),
    ("install_apps", "member", "admin", "Authorize outside OAuth apps without an owner's approval"),
    ("edit_agent_guidance", "admin", "admin", "Modify agent guidance"),
    ("manage_automations", "member", "owner", "Manage workspace automations"),
    // AUTO-10: who creates, edits and deletes shared automation templates (automations/authoring.rs).
    ("manage_automation_templates", "member", "owner", "Manage workspace automation templates"),
    // RLS-04: admins manage release pipelines (releases.rs).
    ("manage_release_pipelines", "admin", "admin", "Create, edit and delete release pipelines and their stages"),
    // ASK-03: admins decide whether only admins or every member manage Asks channels, teams and templates (asks.rs).
    ("manage_asks", "admin", "admin", "Manage Asks channels, teams and templates"),
];

/// Values a permission takes: the lowest role allowed.
pub const LEVELS: &[&str] = &["owner", "admin", "member"];

pub fn rank(role: &str) -> u8 {
    match role {
        "owner" => 3,
        "admin" => 2,
        "member" => 1,
        _ => 0,
    }
}

/// Every permission with its current value (defaults filled in).
pub fn permissions(conn: &Connection) -> rusqlite::Result<Map<String, Json>> {
    let saved: Map<String, Json> = audit::setting(conn, "workspace_permissions")?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    Ok(PERMISSIONS
        .iter()
        .map(|(k, default, _, _)| {
            let v = saved.get(*k).and_then(Json::as_str).filter(|v| LEVELS.contains(v)).unwrap_or(default);
            (k.to_string(), Json::String(v.to_string()))
        })
        .collect())
}

/// Whether `user` (an active person) may do the action `key`. Guests never may.
pub fn allowed(conn: &Connection, key: &str, user: &str) -> rusqlite::Result<bool> {
    let Some(role) = role_of(conn, user)? else { return Ok(false) };
    if role == "guest" {
        return Ok(false);
    }
    let perms = permissions(conn)?;
    let need = perms.get(key).and_then(Json::as_str).unwrap_or("owner");
    Ok(rank(&role) >= rank(need))
}

/// The signed-in person if they are a workspace owner; 401 or 403 (naming `what`) otherwise.
/// Owners alone hold billing (AI usage and spend limits), workspace exports, the audit log and
/// app approvals (MEM-07); admins run the rest.
pub(crate) fn owner(store: &Store, headers: &HeaderMap, what: &str) -> Result<String, Response> {
    let user = crate::auth::signed_in(store, headers)?;
    match store.with_conn(|c| role_of(c, &user)) {
        Ok(Some(r)) if r == "owner" => Ok(user),
        Ok(_) => Err(error(StatusCode::FORBIDDEN, format!("only workspace owners can {what}"))),
        Err(e) => Err(internal(e)),
    }
}

pub fn router(store: Arc<Store>) -> Router {
    Router::new()
        .route("/api/workspace/permissions", get(get_permissions).put(put_permissions))
        .route("/api/users/bulk", post(bulk))
        .route("/api/users/{id}/remove", post(remove))
        .route("/api/me/leave", post(leave))
        .with_state(store)
}

// ---- changing one person -------------------------------------------------------------------

/// What to change about one person.
#[derive(Clone, Debug, Default)]
pub struct Change {
    pub role: Option<String>,
    pub active: Option<bool>,
    /// Remove them from the workspace (departed).
    pub depart: bool,
}

/// A refusal: status and message. Nothing in the batch is written.
pub type Refusal = (StatusCode, String);

fn refuse<T>(status: StatusCode, msg: impl Into<String>) -> rusqlite::Result<Result<T, Refusal>> {
    Ok(Err((status, msg.into())))
}

fn count(tx: &Transaction<'_>, sql: &str, id: &str) -> rusqlite::Result<i64> {
    tx.query_row(sql, [id], |r| r.get(0))
}

/// Delete `user`'s credentials. `everything`: also app sessions and pending sign-ins (suspension
/// and removal); otherwise only what reaches the API (demotion to guest). Returns the counts.
pub(crate) fn revoke_credentials(tx: &Transaction<'_>, user: &str, everything: bool) -> rusqlite::Result<Json> {
    let api_keys = tx.execute("DELETE FROM tokens WHERE user_id = ?1 AND label LIKE 'api-key:%'", [user])?;
    let sessions = if everything { tx.execute("DELETE FROM tokens WHERE user_id = ?1", [user])? } else { 0 };
    let oauth = tx.execute("DELETE FROM oauth_tokens WHERE user_id = ?1", [user])?
        + tx.execute("DELETE FROM oauth_codes WHERE user_id = ?1", [user])?
        + tx.execute("DELETE FROM oauth_grants WHERE user_id = ?1", [user])?;
    tx.execute("DELETE FROM app_requests WHERE requester_id = ?1 AND status = 'pending'", [user])?;
    let inbound = tx.execute("DELETE FROM inbound_tokens WHERE creator_id = ?1", [user])?;
    let sign_ins = if everything { tx.execute("DELETE FROM email_logins WHERE user_id = ?1 AND used_at IS NULL", [user])? } else { 0 };
    // REST hooks those credentials made go with them (`compat/rest_hooks.rs`).
    crate::compat::rest_hooks::prune(tx)?;
    Ok(json!({ "sessions": sessions, "api_keys": api_keys, "oauth": oauth, "inbound_tokens": inbound, "pending_sign_ins": sign_ins }))
}

/// Apply one change for `actor` inside a transaction, with every guard. `Ok(Err)` refuses.
pub(crate) fn apply_change(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, actor: &str, id: &str, ch: &Change) -> rusqlite::Result<Result<Json, Refusal>> {
    // The server itself (SCIM provisioning, identity/scim.rs) acts with an empty actor and the
    // owner's reach; the guards on owners and admins still hold.
    let actor_role = if actor.is_empty() { "owner".to_string() } else { role_of(tx, actor)?.unwrap_or_default() };
    let row: Option<(String, bool, Option<String>)> = tx
        .query_row("SELECT role, active, departed_at FROM users WHERE id = ?1 AND kind = 'person'", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let Some((old_role, old_active, old_departed)) = row else { return refuse(StatusCode::NOT_FOUND, format!("no user with id {id}")) };
    let self_leave = ch.depart && actor == id;
    if !self_leave && !crate::access::is_admin_role(&actor_role) {
        return refuse(StatusCode::FORBIDDEN, "only workspace admins can do this");
    }
    let new_role = ch.role.clone().unwrap_or_else(|| old_role.clone());
    let new_active = if ch.depart { false } else { ch.active.unwrap_or(old_active) };
    if !crate::auth::ROLES.contains(&new_role.as_str()) {
        return refuse(StatusCode::BAD_REQUEST, format!("role must be one of {}", crate::auth::ROLES.join(", ")));
    }
    // SEC-15, SEC-16: while SCIM is on, the identity provider owns roles and who is active.
    if !self_leave
        && let Some(m) = crate::identity::scim::manual_change_refusal(tx, actor, id, &old_role, &new_role, new_active != old_active)?
    {
        return refuse(StatusCode::FORBIDDEN, m);
    }
    let touches_owner = old_role == "owner" || new_role == "owner";
    if touches_owner && actor_role != "owner" && !self_leave {
        return refuse(StatusCode::FORBIDDEN, "only workspace owners can make someone an owner or change an owner");
    }
    if old_role == "owner" && old_active && !(new_role == "owner" && new_active) {
        let others = count(tx, "SELECT COUNT(*) FROM users WHERE role = 'owner' AND active = 1 AND kind = 'person' AND id != ?1", id)?;
        if others == 0 {
            return refuse(StatusCode::CONFLICT, "the workspace needs at least one active owner");
        }
    }
    let was_admin = crate::access::is_admin_role(&old_role) && old_active;
    let stays_admin = crate::access::is_admin_role(&new_role) && new_active;
    if was_admin && !stays_admin {
        let others = count(tx, "SELECT COUNT(*) FROM users WHERE role IN ('owner', 'admin') AND active = 1 AND kind = 'person' AND id != ?1", id)?;
        if others == 0 {
            return refuse(StatusCode::CONFLICT, "the workspace needs at least one active admin");
        }
    }

    let before = crate::access::snapshot(tx, id)?;
    let departed_at: Option<String> = if ch.depart { Some(ctx.ts.clone()) } else if new_active { None } else { old_departed.clone() };
    tx.execute("UPDATE users SET role = ?1, active = ?2, departed_at = ?3 WHERE id = ?4", params![new_role, new_active, departed_at, id])?;
    let mut revoked = None;
    if old_active && !new_active {
        revoked = Some(revoke_credentials(tx, id, true)?);
    } else if new_role == "guest" && old_role != "guest" {
        revoked = Some(revoke_credentials(tx, id, false)?);
    }
    if ch.depart {
        let memberships: Vec<String> = tx.prepare("SELECT id FROM team_members WHERE user_id = ?1")?.query_map([id], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for m in memberships {
            crate::store::delete_cascading(tx, ctx, &schema::TEAM_MEMBERS, &m, None)?;
        }
    }
    record(tx, ctx, &schema::USERS, id, None)?;
    if ch.depart || new_role == "guest" && old_role != "guest" {
        crate::agent_delegate::person_left(tx, ctx, id)?;
    }
    // Someone still active whose role changed: their replica gains or drops teams now.
    if old_active && new_active && old_role != new_role {
        let after = crate::access::snapshot(tx, id)?;
        crate::access::resync_users(tx, ctx, vec![(id.to_string(), before, after)])?;
    }

    let origin = ctx.origin.clone();
    let now = ctx.now_ms;
    let target = Some(("user", id));
    let actor_opt = Some(actor);
    if old_role != new_role {
        audit::log(tx, &origin, now, "member.role_changed", actor_opt, target, json!({ "from": old_role, "to": new_role }))?;
    }
    if ch.depart && old_departed.is_none() {
        let kind = if self_leave { "member.left" } else { "member.removed" };
        audit::log(tx, &origin, now, kind, actor_opt, target, json!({}))?;
    } else if old_active && !new_active {
        audit::log(tx, &origin, now, "member.suspended", actor_opt, target, json!({}))?;
    } else if !old_active && new_active {
        audit::log(tx, &origin, now, "member.reactivated", actor_opt, target, json!({ "was_departed": old_departed.is_some() }))?;
    }
    if let Some(r) = &revoked {
        audit::log(tx, &origin, now, "auth.credentials_revoked", actor_opt, target, r.clone())?;
    }
    let mut user = read_row(tx, &schema::USERS, id)?.unwrap_or(Json::Null);
    if let (Some(r), Some(obj)) = (revoked, user.as_object_mut()) {
        obj.insert("revoked".into(), r);
    }
    Ok(Ok(user))
}

/// Apply `changes` in one transaction, all or nothing.
pub fn change_many(store: &Store, actor: &str, origin: Origin, changes: &[(String, Change)]) -> anyhow::Result<Result<Vec<Json>, Refusal>> {
    store.write_internal_try(actor, |tx, ctx| {
        ctx.origin = origin;
        let mut out = vec![];
        for (id, ch) in changes {
            match apply_change(tx, ctx, actor, id, ch)? {
                Ok(u) => out.push(u),
                Err(r) => return Ok(Err(r)),
            }
        }
        Ok(Ok(out))
    })
}

/// Answer a change result: `{users}` or the refusal.
fn answer(result: anyhow::Result<Result<Vec<Json>, Refusal>>, one: bool) -> Response {
    match result {
        Ok(Ok(mut users)) if one => reply(StatusCode::OK, json!({ "user": users.pop().unwrap_or(Json::Null) })),
        Ok(Ok(users)) => reply(StatusCode::OK, json!({ "users": users })),
        Ok(Err((status, msg))) => error(status, msg),
        Err(e) => internal(e),
    }
}

/// Parse `role` and `active` from a body.
fn parse_change(input: &Map<String, Json>) -> Result<Change, Response> {
    let role = match input.get("role") {
        None | Some(Json::Null) => None,
        Some(Json::String(r)) if crate::auth::ROLES.contains(&r.as_str()) => Some(r.clone()),
        Some(_) => return Err(error(StatusCode::BAD_REQUEST, format!("role must be one of {}", crate::auth::ROLES.join(", ")))),
    };
    let active = match input.get("active") {
        None | Some(Json::Null) => None,
        Some(Json::Bool(b)) => Some(*b),
        Some(_) => return Err(error(StatusCode::BAD_REQUEST, "active must be true or false")),
    };
    if role.is_none() && active.is_none() {
        return Err(error(StatusCode::BAD_REQUEST, "send `role` and/or `active`"));
    }
    Ok(Change { role, active, depart: false })
}

/// `PATCH /api/users/{id}` `{role?, active?}` (admins; owners for anything touching an owner).
pub async fn update_one(store: &Store, headers: &HeaderMap, id: &str, body: &[u8]) -> Response {
    let actor = match crate::auth::admin(store, headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(body, "send a JSON object with `role` and/or `active`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let ch = match parse_change(&input) {
        Ok(c) => c,
        Err(r) => return r,
    };
    answer(change_many(store, &actor, Origin::from_headers(headers), &[(id.to_string(), ch)]), true)
}

/// `POST /api/users/bulk` `{user_ids: [..], role?, active?}` (admins): the same change for
/// everyone listed, all or nothing.
async fn bulk(State(store): State<Arc<Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match crate::auth::admin(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `user_ids`, and `role` and/or `active`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(ids) = input.get("user_ids").and_then(Json::as_array) else { return error(StatusCode::BAD_REQUEST, "user_ids must be a list of user ids") };
    let mut list: Vec<String> = vec![];
    for id in ids {
        let Some(id) = id.as_str() else { return error(StatusCode::BAD_REQUEST, "user_ids must be a list of user ids") };
        if !list.iter().any(|x| x == id) {
            list.push(id.to_string());
        }
    }
    if list.is_empty() || list.len() > 500 {
        return error(StatusCode::BAD_REQUEST, "send 1-500 user ids");
    }
    let ch = match parse_change(&input) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let changes: Vec<(String, Change)> = list.into_iter().map(|id| (id, ch.clone())).collect();
    answer(change_many(&store, &actor, Origin::from_headers(&headers), &changes), false)
}

/// `POST /api/users/{id}/remove` (admins): remove someone from the workspace (departed).
async fn remove(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let actor = match crate::auth::admin(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    answer(change_many(&store, &actor, Origin::from_headers(&headers), &[(id, Change { depart: true, ..Default::default() })]), true)
}

/// `POST /api/me/leave`: leave the workspace yourself.
async fn leave(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    let me = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    answer(change_many(&store, &me, Origin::from_headers(&headers), &[(me.clone(), Change { depart: true, ..Default::default() })]), true)
}

// ---- workspace permissions -----------------------------------------------------------------

fn permissions_json(conn: &Connection, user: &str) -> rusqlite::Result<Json> {
    let role = role_of(conn, user)?.unwrap_or_default();
    let perms = permissions(conn)?;
    let editable: Vec<&str> = PERMISSIONS.iter().filter(|(_, _, by, _)| rank(&role) >= rank(by)).map(|(k, ..)| *k).collect();
    let allowed: Map<String, Json> = PERMISSIONS.iter().map(|(k, ..)| Ok((k.to_string(), json!(allowed(conn, k, user)?)))).collect::<rusqlite::Result<_>>()?;
    let described: Vec<Json> =
        PERMISSIONS.iter().map(|(k, default, by, what)| json!({ "key": k, "default": default, "set_by": by, "description": what })).collect();
    Ok(json!({ "permissions": perms, "editable": editable, "allowed": allowed, "role": role, "keys": described }))
}

/// `GET /api/workspace/permissions`: the settings, which ones the caller may change and what
/// the caller may do. Any signed-in person.
async fn get_permissions(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match store.with_conn(|c| permissions_json(c, &user)) {
        Ok(j) => reply(StatusCode::OK, j),
        Err(e) => internal(e),
    }
}

/// `PUT /api/workspace/permissions` `{key: "owner" | "admin" | "member", ..}`: admins change
/// `invite` and `create_teams`, owners change everything.
async fn put_permissions(State(store): State<Arc<Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object of permission keys and roles") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let origin = Origin::from_headers(&headers);
    let now = store.now_ms();
    let result = store.with_conn(|c| -> rusqlite::Result<Result<Json, Refusal>> {
        let role = role_of(c, &user)?.unwrap_or_default();
        let mut perms = permissions(c)?;
        let mut changed = Map::new();
        for (k, v) in &input {
            let Some((_, _, by, _)) = PERMISSIONS.iter().find(|(key, ..)| key == k) else {
                return Ok(Err((StatusCode::BAD_REQUEST, format!("unknown permission '{k}'"))));
            };
            let Some(v) = v.as_str().filter(|v| LEVELS.contains(v)) else {
                return Ok(Err((StatusCode::BAD_REQUEST, format!("{k} must be one of {}", LEVELS.join(", ")))));
            };
            if rank(&role) < rank(by) {
                return Ok(Err((StatusCode::FORBIDDEN, format!("only workspace owners can change {k}"))));
            }
            if perms.get(k).and_then(Json::as_str) != Some(v) {
                changed.insert(k.clone(), json!({ "from": perms.get(k), "to": v }));
                perms.insert(k.clone(), json!(v));
            }
        }
        let tx = c.unchecked_transaction()?;
        audit::set_setting(&tx, "workspace_permissions", Some(&Json::Object(perms).to_string()))?;
        if !changed.is_empty() {
            audit::log(&tx, &origin, now, "workspace.permissions_changed", Some(&user), None, Json::Object(changed))?;
        }
        tx.commit()?;
        Ok(Ok(permissions_json(c, &user)?))
    });
    match result {
        Ok(Ok(j)) => reply(StatusCode::OK, j),
        Ok(Err((s, m))) => error(s, m),
        Err(e) => internal(e),
    }
}

/// One-time step for workspaces from before owners existed: the longest-standing active admin
/// becomes the owner. Runs on every open; does nothing once anyone is an owner.
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let owners: i64 = conn.query_row("SELECT COUNT(*) FROM users WHERE role = 'owner' AND kind = 'person'", [], |r| r.get(0))?;
    if owners > 0 {
        return Ok(());
    }
    let first: Option<String> = conn
        .query_row("SELECT id FROM users WHERE role = 'admin' AND active = 1 AND kind = 'person' ORDER BY created_at LIMIT 1", [], |r| r.get(0))
        .optional()?;
    let Some(id) = first else { return Ok(()) };
    let tx = conn.unchecked_transaction()?;
    tx.execute("UPDATE users SET role = 'owner' WHERE id = ?1", [&id])?;
    let mut ctx = Ctx::new("", Some("server"), crate::time::system_ms());
    record(&tx, &mut ctx, &schema::USERS, &id, None)?;
    tx.commit()
}
