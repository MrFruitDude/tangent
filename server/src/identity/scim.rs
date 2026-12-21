//! SCIM 2.0 provisioning (RFC 7643, RFC 7644): SEC-13 to SEC-16.
//!
//! Base URL `<public url>/scim/v2`, authenticated with the bearer token an admin generates under
//! Settings › Identity (stored only as a hash). While SCIM is off every request is refused.
//!
//! **Users** (`/Users`): `userName` is the email address and must be on a claimed domain. The
//! name comes from `name.givenName` + `name.familyName`, else `name.formatted`, else
//! `displayName`; the username from `displayName`; the picture from `avatarUrl` or
//! `photos[].value`. `active: false` suspends (and ends every credential), `active: true`
//! reactivates; `DELETE` also suspends: nothing is deleted. New people are members, join the
//! default teams, and are listed as provisioned. Filters: `userName eq`, `externalId eq`,
//! `emails.value eq`, `id eq`.
//!
//! **Groups** (`/Groups`): every team is a group whose id is the team id, so the identity
//! provider can import Tangent's teams. Pushing a group links a team: the one whose SCIM group
//! mapping matches the group's name, the imported team it was pushed to, or a new team named
//! after it ("Design (2)" when the name is taken). A linked team's members are whatever the
//! identity provider says (people can't join or leave it by hand) and it takes later name
//! changes. Deleting the group empties the team and makes it private.
//!
//! **Role groups**: groups named like the role group names (`tangent-owners`, `tangent-admins`,
//! `tangent-guests` unless renamed) grant that role to their members (highest wins; nobody in
//! any is a member). They don't touch teams. While any is linked, admin, owner and guest roles
//! can't be changed by hand.
//!
//! **Admin overrides**: while SCIM is on, admins can't suspend or reactivate people by hand
//! unless they turn on the manual override (which lets only them do it); guests outside the
//! identity provider stay manageable, and admins can still invite guests. Turning SCIM off
//! unlinks every team and role group.

use super::{AuthState, Settings, base, describe as describe_all, domain_of, domains, now_ts, settings};
use crate::audit::{self, Origin};
use crate::auth::{error, internal, json_body, normalize_email, reply};
use crate::members::{self, Change};
use crate::schema;
use crate::store::{Ctx, Mutation, record};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::collections::{BTreeSet, HashMap};

pub const USER_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
pub const GROUP_SCHEMA: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
pub const LIST_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";
pub const ERROR_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:Error";
pub const PATCH_SCHEMA: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";
const ROLES: &[&str] = &["owner", "admin", "guest"];

pub(crate) fn routes() -> Router<AuthState> {
    Router::new()
        .route("/scim/v2/ServiceProviderConfig", get(service_provider_config))
        .route("/scim/v2/ResourceTypes", get(resource_types))
        .route("/scim/v2/Schemas", get(schemas))
        .route("/scim/v2/Users", get(list_users).post(create_user))
        .route("/scim/v2/Users/{id}", get(get_user).put(put_user).patch(patch_user).delete(delete_user))
        .route("/scim/v2/Groups", get(list_groups).post(create_group))
        .route("/scim/v2/Groups/{id}", get(get_group).put(put_group).patch(patch_group).delete(delete_group))
        .route("/api/identity/scim", put(put_scim))
        .route("/api/identity/scim/token", post(new_token))
        .route("/api/identity/scim/teams/{id}", put(put_team_mapping))
        .route("/api/identity/scim/teams/{id}/unlink", post(unlink_team))
        .route("/api/identity/scim/users/{id}/unlink", post(unlink_guest))
}

// ---- errors and auth --------------------------------------------------------------------------

fn scim_reply(status: StatusCode, body: Json) -> Response {
    let mut res = (status, axum::Json(body)).into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/scim+json"));
    res
}

pub fn scim_error(status: StatusCode, detail: &str, scim_type: Option<&str>) -> Response {
    let mut body = json!({ "schemas": [ERROR_SCHEMA], "status": status.as_u16().to_string(), "detail": detail });
    if let Some(t) = scim_type {
        body["scimType"] = json!(t);
    }
    scim_reply(status, body)
}

type Err = (StatusCode, String, Option<&'static str>);

fn bad(detail: impl Into<String>, t: &'static str) -> Err {
    (StatusCode::BAD_REQUEST, detail.into(), Some(t))
}

fn err_response(e: Err) -> Response {
    scim_error(e.0, &e.1, e.2)
}

/// The SCIM bearer token's check; the settings when it passes.
fn authorize(st: &AuthState, headers: &HeaderMap) -> Result<Settings, Response> {
    let s = st.store.with_conn(settings).map_err(internal)?;
    let token = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer "))).map(str::trim);
    let ok = matches!((token, &s.scim.token_hash), (Some(t), Some(h)) if &crate::store::hash_token(t) == h);
    if !ok {
        return Err(scim_error(StatusCode::UNAUTHORIZED, "send the SCIM token from Settings › Identity as a bearer token", None));
    }
    if !s.scim.enabled {
        return Err(scim_error(StatusCode::FORBIDDEN, "SCIM is turned off for this workspace", None));
    }
    Ok(s)
}

fn body_of(body: &[u8]) -> Result<Map<String, Json>, Response> {
    match serde_json::from_slice(body) {
        Ok(Json::Object(o)) => Ok(o),
        _ => Err(scim_error(StatusCode::BAD_REQUEST, "send a JSON object", Some("invalidSyntax"))),
    }
}

fn scim_base(st: &AuthState) -> String {
    format!("{}/scim/v2", base(st))
}

// ---- discovery --------------------------------------------------------------------------------

async fn service_provider_config(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    scim_reply(
        StatusCode::OK,
        json!({
            "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
            "patch": { "supported": true },
            "bulk": { "supported": false, "maxOperations": 0, "maxPayloadSize": 0 },
            "filter": { "supported": true, "maxResults": 200 },
            "changePassword": { "supported": false },
            "sort": { "supported": false },
            "etag": { "supported": false },
            "authenticationSchemes": [{ "type": "oauthbearertoken", "name": "Bearer token", "description": "The SCIM token from Settings › Identity", "primary": true }],
            "meta": { "resourceType": "ServiceProviderConfig", "location": format!("{}/ServiceProviderConfig", scim_base(&st)) },
        }),
    )
}

async fn resource_types(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    let b = scim_base(&st);
    let types = vec![
        json!({ "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ResourceType"], "id": "User", "name": "User", "endpoint": "/Users", "schema": USER_SCHEMA, "meta": { "resourceType": "ResourceType", "location": format!("{b}/ResourceTypes/User") } }),
        json!({ "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ResourceType"], "id": "Group", "name": "Group", "endpoint": "/Groups", "schema": GROUP_SCHEMA, "meta": { "resourceType": "ResourceType", "location": format!("{b}/ResourceTypes/Group") } }),
    ];
    scim_reply(StatusCode::OK, json!({ "schemas": [LIST_SCHEMA], "totalResults": 2, "startIndex": 1, "itemsPerPage": 2, "Resources": types }))
}

async fn schemas(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    let attr = |name: &str, kind: &str, required: bool| json!({ "name": name, "type": kind, "multiValued": false, "required": required, "mutability": "readWrite", "returned": "default", "uniqueness": if name == "userName" { "server" } else { "none" } });
    let user = json!({ "id": USER_SCHEMA, "name": "User", "attributes": [attr("userName", "string", true), attr("name", "complex", false), attr("displayName", "string", false), attr("active", "boolean", false), attr("emails", "complex", false), attr("photos", "complex", false), attr("externalId", "string", false)] });
    let group = json!({ "id": GROUP_SCHEMA, "name": "Group", "attributes": [attr("displayName", "string", true), attr("members", "complex", false), attr("externalId", "string", false)] });
    scim_reply(StatusCode::OK, json!({ "schemas": [LIST_SCHEMA], "totalResults": 2, "startIndex": 1, "itemsPerPage": 2, "Resources": [user, group] }))
}

// ---- filters and paging -----------------------------------------------------------------------

/// `attr eq "value"`, the only filter identity providers send for matching.
pub fn parse_filter(f: &str) -> Result<(String, String), String> {
    let f = f.trim();
    let mut parts = f.splitn(3, char::is_whitespace);
    let (Some(attr), Some(op), Some(value)) = (parts.next(), parts.next(), parts.next()) else { return Err("use a filter like userName eq \"name@example.com\"".into()) };
    if !op.eq_ignore_ascii_case("eq") {
        return Err("only the eq operator is supported".into());
    }
    let value = value.trim();
    let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).ok_or("put the filter value in double quotes")?;
    Ok((attr.to_ascii_lowercase(), value.replace("\\\"", "\"")))
}

fn paging(q: &HashMap<String, String>) -> (usize, usize) {
    let start = q.get("startIndex").and_then(|s| s.parse::<usize>().ok()).unwrap_or(1).max(1);
    let count = q.get("count").and_then(|s| s.parse::<usize>().ok()).unwrap_or(100).min(200);
    (start, count)
}

fn list_response(all: Vec<Json>, start: usize, count: usize) -> Response {
    let total = all.len();
    let page: Vec<Json> = all.into_iter().skip(start - 1).take(count).collect();
    scim_reply(StatusCode::OK, json!({ "schemas": [LIST_SCHEMA], "totalResults": total, "startIndex": start, "itemsPerPage": page.len(), "Resources": page }))
}

// ---- users ------------------------------------------------------------------------------------

/// The people SCIM may see and change, as a condition on `users u`. The people it
/// provisioned or took over, plus people whose email is on a claimed (verified) domain. Never a
/// guest unlinked from the identity provider, and never an owner unless SCIM's own owners role
/// group made them one, so the token can't read, rename or suspend the workspace owner or
/// anyone on a domain the workspace hasn't proven it controls.
pub const IN_SCOPE: &str = "u.kind = 'person' \
     AND NOT EXISTS (SELECT 1 FROM scim_unlinked x WHERE x.user_id = u.id) \
     AND (u.role != 'owner' OR EXISTS (SELECT 1 FROM scim_role_members o WHERE o.user_id = u.id AND o.role = 'owner')) \
     AND (EXISTS (SELECT 1 FROM scim_users k WHERE k.user_id = u.id) \
          OR EXISTS (SELECT 1 FROM identity_domains d WHERE d.verified_at IS NOT NULL AND u.email IS NOT NULL AND d.domain = lower(substr(u.email, instr(u.email, '@') + 1))))";

/// Whether SCIM may see and change `id` (`IN_SCOPE`).
pub fn visible(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    c.query_row(&format!("SELECT COUNT(*) FROM users u WHERE u.id = ?1 AND {IN_SCOPE}"), [id], |r| r.get::<_, i64>(0)).map(|n| n > 0)
}

pub fn user_json(c: &Connection, id: &str, base: &str) -> rusqlite::Result<Option<Json>> {
    let row: Option<(String, Option<String>, Option<String>, Option<String>, bool, String, Option<String>, Option<String>, Option<String>, Option<String>)> = c
        .query_row(
            "SELECT u.name, u.email, u.handle, u.avatar_url, u.active, u.created_at, s.external_id, s.updated_at, s.given_name, s.family_name \
             FROM users u LEFT JOIN scim_users s ON s.user_id = u.id WHERE u.id = ?1 AND u.kind = 'person'",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?)),
        )
        .optional()?;
    let Some((name, email, handle, avatar, active, created, external, updated, given, family)) = row else { return Ok(None) };
    let email = email.unwrap_or_default();
    let mut groups: Vec<Json> = c
        .prepare("SELECT t.id, t.name FROM team_members m JOIN scim_teams s ON s.team_id = m.team_id JOIN teams t ON t.id = m.team_id WHERE m.user_id = ?1 ORDER BY t.name")?
        .query_map([id], |r| Ok(json!({ "value": r.get::<_, String>(0)?, "display": r.get::<_, String>(1)?, "$ref": format!("{base}/scim/v2/Groups/{}", r.get::<_, String>(0)?) })))?
        .collect::<rusqlite::Result<_>>()?;
    let roles: Vec<Json> = c
        .prepare("SELECT r.role, r.display_name FROM scim_role_members m JOIN scim_roles r ON r.role = m.role WHERE m.user_id = ?1 ORDER BY r.role")?
        .query_map([id], |r| Ok(json!({ "value": format!("role-{}", r.get::<_, String>(0)?), "display": r.get::<_, String>(1)? })))?
        .collect::<rusqlite::Result<_>>()?;
    groups.extend(roles);
    let mut name_obj = json!({ "formatted": name });
    if let Some(g) = given {
        name_obj["givenName"] = json!(g);
    }
    if let Some(f) = family {
        name_obj["familyName"] = json!(f);
    }
    let mut out = json!({
        "schemas": [USER_SCHEMA],
        "id": id,
        "userName": email,
        "name": name_obj,
        "displayName": handle.clone().unwrap_or_default(),
        "emails": [{ "value": email, "type": "work", "primary": true }],
        "active": active,
        "groups": groups,
        "meta": { "resourceType": "User", "created": created, "lastModified": updated.unwrap_or_else(|| created.clone()), "location": format!("{base}/scim/v2/Users/{id}") },
    });
    if let Some(e) = external {
        out["externalId"] = json!(e);
    }
    if let Some(a) = avatar {
        out["photos"] = json!([{ "value": a, "type": "photo", "primary": true }]);
    }
    Ok(Some(out))
}

async fn list_users(State(st): State<AuthState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    let filter = match q.get("filter").map(|f| parse_filter(f)).transpose() {
        Ok(f) => f,
        Err(e) => return scim_error(StatusCode::BAD_REQUEST, &e, Some("invalidFilter")),
    };
    let base = base(&st);
    let (start, count) = paging(&q);
    let out = st.store.with_conn(|c| -> rusqlite::Result<Result<Vec<Json>, String>> {
        let sql = format!("SELECT u.id FROM users u LEFT JOIN scim_users s ON s.user_id = u.id WHERE {IN_SCOPE}");
        let ids: Vec<String> = match &filter {
            None => c.prepare(&format!("{sql} ORDER BY u.created_at, u.id"))?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?,
            Some((attr, v)) => {
                let cond = match attr.as_str() {
                    "username" | "emails.value" | "emails" => "lower(u.email) = lower(?1)",
                    "externalid" => "s.external_id = ?1",
                    "id" => "u.id = ?1",
                    other => return Ok(Err(format!("filtering by {other} is not supported"))),
                };
                c.prepare(&format!("{sql} AND {cond} ORDER BY u.created_at"))?.query_map([v], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
            }
        };
        let mut out = vec![];
        for id in ids {
            if let Some(u) = user_json(c, &id, &base)? {
                out.push(u);
            }
        }
        Ok(Ok(out))
    });
    match out {
        Ok(Ok(all)) => list_response(all, start, count),
        Ok(Err(e)) => scim_error(StatusCode::BAD_REQUEST, &e, Some("invalidFilter")),
        Err(e) => internal(e),
    }
}

async fn get_user(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    let base = base(&st);
    match st.store.with_conn(|c| -> rusqlite::Result<Option<Json>> { if visible(c, &id)? { user_json(c, &id, &base) } else { Ok(None) } }) {
        Ok(Some(u)) => scim_reply(StatusCode::OK, u),
        Ok(None) => scim_error(StatusCode::NOT_FOUND, "no such user", None),
        Err(e) => internal(e),
    }
}

/// The fields a SCIM write sets on a person.
#[derive(Default, Debug)]
pub struct UserFields {
    pub email: Option<String>,
    pub given: Option<Option<String>>,
    pub family: Option<Option<String>>,
    pub formatted: Option<String>,
    pub display: Option<String>,
    pub avatar: Option<Option<String>>,
    pub active: Option<bool>,
    pub external_id: Option<Option<String>>,
}

fn as_bool(v: &Json) -> Option<bool> {
    match v {
        Json::Bool(b) => Some(*b),
        Json::String(s) if s.eq_ignore_ascii_case("true") => Some(true),
        Json::String(s) if s.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

fn opt_str(v: &Json) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn first_value(v: &Json) -> Option<String> {
    match v {
        Json::Array(a) => a.iter().find(|x| x["primary"] == true).or_else(|| a.first()).and_then(|x| opt_str(&x["value"])),
        Json::Object(_) => opt_str(&v["value"]),
        other => opt_str(other),
    }
}

/// Set one attribute (a path relative to the User, lower-cased) from a value.
fn set_user_attr(f: &mut UserFields, path: &str, v: &Json) -> Result<(), Err> {
    match path {
        "username" => f.email = Some(opt_str(v).ok_or_else(|| bad("userName must be the email address", "invalidValue"))?),
        "active" => f.active = Some(as_bool(v).ok_or_else(|| bad("active must be true or false", "invalidValue"))?),
        "displayname" => f.display = opt_str(v),
        "externalid" => f.external_id = Some(opt_str(v)),
        "name" => {
            if let Some(o) = v.as_object() {
                for (k, x) in o {
                    set_user_attr(f, &format!("name.{}", k.to_ascii_lowercase()), x)?;
                }
            }
        }
        "name.givenname" => f.given = Some(opt_str(v)),
        "name.familyname" => f.family = Some(opt_str(v)),
        "name.formatted" => f.formatted = opt_str(v),
        "avatarurl" | "photos" | "photos.value" => f.avatar = Some(first_value(v)),
        p if p.starts_with("photos[") => f.avatar = Some(first_value(v)),
        "emails" => {
            if f.email.is_none()
                && let Some(e) = first_value(v)
            {
                f.email = Some(e);
            }
        }
        p if p.starts_with("emails[") => {
            if let Some(e) = first_value(v) {
                f.email = Some(e);
            }
        }
        // Schemas, ids, meta, groups (read-only here) and attributes Tangent doesn't keep.
        _ => {}
    }
    Ok(())
}

fn fields_from_resource(o: &Map<String, Json>) -> Result<UserFields, Err> {
    let mut f = UserFields::default();
    for (k, v) in o {
        let key = k.to_ascii_lowercase();
        // Enterprise extension and other schema-qualified attributes are ignored.
        if key.starts_with("urn:") {
            continue;
        }
        set_user_attr(&mut f, &key, v)?;
    }
    Ok(f)
}

/// Apply PATCH operations to `UserFields`.
fn fields_from_patch(o: &Map<String, Json>) -> Result<UserFields, Err> {
    let ops = o.get("Operations").or_else(|| o.get("operations")).and_then(Json::as_array).ok_or_else(|| bad("send Operations", "invalidSyntax"))?;
    let mut f = UserFields::default();
    for op in ops {
        let kind = op["op"].as_str().unwrap_or("").to_ascii_lowercase();
        let path = op["path"].as_str().map(|p| p.trim().to_ascii_lowercase());
        let value = &op["value"];
        match (kind.as_str(), path) {
            ("add" | "replace", None) => {
                let obj = value.as_object().ok_or_else(|| bad("an operation without a path needs an object value", "invalidValue"))?;
                for (k, v) in obj {
                    if k.starts_with("urn:") {
                        continue;
                    }
                    set_user_attr(&mut f, &k.to_ascii_lowercase(), v)?;
                }
            }
            ("add" | "replace", Some(p)) => set_user_attr(&mut f, &p, value)?,
            ("remove", Some(p)) => match p.as_str() {
                "externalid" => f.external_id = Some(None),
                "name.givenname" => f.given = Some(None),
                "name.familyname" => f.family = Some(None),
                p if p.starts_with("photos") || p == "avatarurl" => f.avatar = Some(None),
                _ => {}
            },
            ("remove", None) => return Err(bad("remove needs a path", "noTarget")),
            _ => return Err(bad(format!("unknown operation {kind}"), "invalidSyntax")),
        }
    }
    Ok(f)
}

/// The email a write sets, checked: valid, on a claimed domain, not someone else's.
fn checked_email(c: &Connection, email: &str, id: Option<&str>) -> Result<Result<String, Err>, rusqlite::Error> {
    let Some(e) = normalize_email(email) else { return Ok(Err(bad("userName must be a valid email address", "invalidValue"))) };
    if !domains::is_claimed(c, &domain_of(&e))? {
        return Ok(Err(bad(format!("{} is not a claimed domain; claim it under Settings › Identity first", domain_of(&e)), "invalidValue")));
    }
    let taken: i64 = c.query_row("SELECT COUNT(*) FROM users WHERE lower(email) = ?1 AND id != ?2", params![e, id.unwrap_or("")], |r| r.get(0))?;
    if taken > 0 {
        return Ok(Err((StatusCode::CONFLICT, format!("{e} already belongs to someone"), Some("uniqueness"))));
    }
    Ok(Ok(e))
}

/// Link `id` to SCIM and write `f`. Inside the caller's transaction (actor: the server).
fn apply_user(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, id: &str, f: &UserFields, origin: &Origin) -> rusqlite::Result<Result<(), Err>> {
    tx.execute("INSERT OR IGNORE INTO scim_users (user_id, created_at, updated_at) VALUES (?1, ?2, ?2)", params![id, ctx.ts])?;
    let (cur_given, cur_family): (Option<String>, Option<String>) = tx.query_row("SELECT given_name, family_name FROM scim_users WHERE user_id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let given = f.given.clone().unwrap_or(cur_given);
    let family = f.family.clone().unwrap_or(cur_family);
    tx.execute("UPDATE scim_users SET given_name = ?1, family_name = ?2, updated_at = ?3 WHERE user_id = ?4", params![given, family, ctx.ts, id])?;
    if let Some(ext) = &f.external_id {
        tx.execute("UPDATE scim_users SET external_id = ?1 WHERE user_id = ?2", params![ext, id])?;
    }
    let mut touched = false;
    if let Some(email) = &f.email {
        let e = match checked_email(tx, email, Some(id))? {
            Ok(e) => e,
            Err(err) => return Ok(Err(err)),
        };
        let current: Option<String> = tx.query_row("SELECT email FROM users WHERE id = ?1", [id], |r| r.get(0))?;
        let current = current.unwrap_or_default().to_lowercase();
        if current != e {
            // Only an address the workspace already vouches for moves: one SCIM created, or one
            // on a claimed domain. Anything else would let the token hand an account to whoever
            // controls the new address.
            let created: bool = tx.query_row("SELECT created FROM scim_users WHERE user_id = ?1", [id], |r| r.get(0))?;
            if !created && !domains::is_claimed(tx, &domain_of(&current))? {
                return Ok(Err((StatusCode::BAD_REQUEST, format!("{current} isn't on a claimed domain, so its address can't be changed from your identity provider"), Some("mutability"))));
            }
            tx.execute("UPDATE users SET email = ?1 WHERE id = ?2", params![e, id])?;
            tx.execute("UPDATE scim_users SET email_moved_from = ?1 WHERE user_id = ?2", params![current, id])?;
            touched = true;
        }
    }
    let name = match (&given, &family) {
        (Some(g), Some(fam)) if f.given.is_some() || f.family.is_some() => Some(format!("{g} {fam}")),
        (Some(g), None) if f.given.is_some() => Some(g.clone()),
        (None, Some(fam)) if f.family.is_some() => Some(fam.clone()),
        _ => None,
    }
    .or_else(|| f.formatted.clone());
    if let Some(n) = name {
        let n: String = n.trim().chars().take(100).collect();
        touched |= tx.execute("UPDATE users SET name = ?1 WHERE id = ?2 AND name != ?1", params![n, id])? > 0;
    }
    if let Some(d) = &f.display {
        let current: Option<String> = tx.query_row("SELECT handle FROM users WHERE id = ?1", [id], |r| r.get(0))?;
        super::saml::assign_handle_from(tx, id, d)?;
        let after: Option<String> = tx.query_row("SELECT handle FROM users WHERE id = ?1", [id], |r| r.get(0))?;
        touched |= current != after;
    }
    if let Some(a) = &f.avatar {
        let a = a.clone().filter(|u| u.starts_with("https://") || u.starts_with("http://"));
        touched |= tx.execute("UPDATE users SET avatar_url = ?1 WHERE id = ?2 AND coalesce(avatar_url, '') != coalesce(?1, '')", params![a, id])? > 0;
    }
    if touched {
        record(tx, ctx, &schema::USERS, id, None)?;
    }
    if let Some(active) = f.active {
        let now_active: bool = tx.query_row("SELECT active FROM users WHERE id = ?1", [id], |r| r.get(0))?;
        if now_active != active {
            ctx.origin = origin.clone();
            if let Err((status, msg)) = members::apply_change(tx, ctx, "", id, &Change { active: Some(active), ..Default::default() })? {
                return Ok(Err((if status == StatusCode::CONFLICT { StatusCode::CONFLICT } else { StatusCode::BAD_REQUEST }, msg, Some("mutability"))));
            }
            audit::log(tx, origin, ctx.now_ms, if active { "scim.user_reactivated" } else { "scim.user_suspended" }, None, Some(("user", id)), json!({}))?;
        }
    }
    if touched {
        audit::log(tx, origin, ctx.now_ms, "scim.user_updated", None, Some(("user", id)), json!({}))?;
    }
    Ok(Ok(()))
}

async fn create_user(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let s = match authorize(&st, &headers) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let input = match body_of(&body) {
        Ok(i) => i,
        Err(r) => return r,
    };
    let f = match fields_from_resource(&input) {
        Ok(f) => f,
        Err(e) => return err_response(e),
    };
    let Some(email) = f.email.clone() else { return scim_error(StatusCode::BAD_REQUEST, "userName (the email address) is required", Some("invalidValue")) };
    let origin = Origin::from_headers(&headers);
    let id = uuid::Uuid::new_v4().to_string();
    let base = base(&st);
    let out = st.store.write_internal_try("", |tx, ctx| -> rusqlite::Result<Result<Json, Err>> {
        let email = match checked_email(tx, &email, None)? {
            Ok(e) => e,
            Err(e) => return Ok(Err(e)),
        };
        let name = match (&f.given, &f.family) {
            (Some(Some(g)), Some(Some(fam))) => format!("{g} {fam}"),
            (Some(Some(g)), _) => g.clone(),
            (_, Some(Some(fam))) => fam.clone(),
            _ => f.formatted.clone().or_else(|| f.display.clone()).unwrap_or_else(|| email.split('@').next().unwrap_or("member").to_string()),
        };
        let name: String = name.trim().chars().take(100).collect();
        let avatar = f.avatar.clone().flatten().filter(|u| u.starts_with("https://") || u.starts_with("http://"));
        tx.execute(
            "INSERT INTO users (id, name, email, color, created_at, role, avatar_url) VALUES (?1, ?2, ?3, ?4, ?5, 'member', ?6)",
            params![id, name, email, super::saml::color_for(&id), ctx.ts, avatar],
        )?;
        super::saml::assign_handle_from(tx, &id, f.display.as_deref().unwrap_or(&name))?;
        tx.execute(
            "INSERT INTO scim_users (user_id, external_id, given_name, family_name, created, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, 1, ?5, ?5)",
            params![id, f.external_id.clone().flatten(), f.given.clone().flatten(), f.family.clone().flatten(), ctx.ts],
        )?;
        record(tx, ctx, &schema::USERS, &id, None)?;
        // Default teams (public ones only).
        for team in &s.scim.default_teams {
            let mid = uuid::Uuid::new_v4().to_string();
            let added = tx.execute(
                "INSERT OR IGNORE INTO team_members (id, team_id, user_id, created_at) SELECT ?1, id, ?2, ?3 FROM teams WHERE id = ?4 AND coalesce(private, 0) = 0 AND retired_at IS NULL AND deleted_at IS NULL",
                params![mid, id, ctx.ts, team],
            )?;
            if added > 0 {
                record(tx, ctx, &schema::TEAM_MEMBERS, &mid, None)?;
            }
        }
        audit::log(tx, &origin, ctx.now_ms, "scim.user_provisioned", None, Some(("user", &id)), json!({ "email": email }))?;
        if f.active == Some(false) {
            ctx.origin = origin.clone();
            if let Err((status, msg)) = members::apply_change(tx, ctx, "", &id, &Change { active: Some(false), ..Default::default() })? {
                return Ok(Err((status, msg, None)));
            }
        }
        Ok(Ok(user_json(tx, &id, &base)?.unwrap_or(Json::Null)))
    });
    match out {
        Ok(Ok(u)) => {
            let mut res = scim_reply(StatusCode::CREATED, u);
            if let Ok(v) = HeaderValue::from_str(&format!("{}/Users/{id}", scim_base(&st))) {
                res.headers_mut().insert(header::LOCATION, v);
            }
            res
        }
        Ok(Err(e)) => err_response(e),
        Err(e) => internal(e),
    }
}

async fn write_user(st: &AuthState, headers: &HeaderMap, id: &str, f: Result<UserFields, Err>) -> Response {
    let f = match f {
        Ok(f) => f,
        Err(e) => return err_response(e),
    };
    let origin = Origin::from_headers(headers);
    let base = base(st);
    let out = st.store.write_internal_try("", |tx, ctx| -> rusqlite::Result<Result<Json, Err>> {
        if !visible(tx, id)? {
            return Ok(Err((StatusCode::NOT_FOUND, "no such user".into(), None)));
        }
        if let Err(e) = apply_user(tx, ctx, id, &f, &origin)? {
            return Ok(Err(e));
        }
        Ok(Ok(user_json(tx, id, &base)?.unwrap_or(Json::Null)))
    });
    match out {
        Ok(Ok(u)) => scim_reply(StatusCode::OK, u),
        Ok(Err(e)) => err_response(e),
        Err(e) => internal(e),
    }
}

async fn put_user(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    let input = match body_of(&body) {
        Ok(i) => i,
        Err(r) => return r,
    };
    // A replace: what the resource leaves out is cleared where Tangent can clear it.
    let f = fields_from_resource(&input).map(|mut f| {
        f.given.get_or_insert(None);
        f.family.get_or_insert(None);
        f.external_id.get_or_insert(None);
        f
    });
    write_user(&st, &headers, &id, f).await
}

async fn patch_user(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    let input = match body_of(&body) {
        Ok(i) => i,
        Err(r) => return r,
    };
    write_user(&st, &headers, &id, fields_from_patch(&input)).await
}

/// `DELETE /Users/{id}`: suspend. Tangent never deletes people (their work keeps their name).
async fn delete_user(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    let f = UserFields { active: Some(false), ..Default::default() };
    let r = write_user(&st, &headers, &id, Ok(f)).await;
    if r.status() == StatusCode::OK { StatusCode::NO_CONTENT.into_response() } else { r }
}

// ---- groups -----------------------------------------------------------------------------------

/// What a group id names.
enum GroupRef {
    Team(String),
    Role(&'static str),
}

fn group_ref(id: &str) -> GroupRef {
    match id.strip_prefix("role-").and_then(|r| ROLES.iter().find(|x| **x == r)) {
        Some(r) => GroupRef::Role(r),
        None => GroupRef::Team(id.to_string()),
    }
}

fn team_live(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    c.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1 AND deleted_at IS NULL AND retired_at IS NULL", [id], |r| r.get::<_, i64>(0)).map(|n| n > 0)
}

pub fn group_json(c: &Connection, id: &str, base: &str, members: bool) -> rusqlite::Result<Option<Json>> {
    let (display, external, created, ids): (String, Option<String>, String, Vec<(String, String)>) = match group_ref(id) {
        GroupRef::Role(role) => {
            let row: Option<(String, Option<String>, String)> =
                c.query_row("SELECT display_name, external_id, linked_at FROM scim_roles WHERE role = ?1", [role], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
            let Some((d, e, at)) = row else { return Ok(None) };
            let ids = c.prepare("SELECT u.id, u.name FROM scim_role_members m JOIN users u ON u.id = m.user_id WHERE m.role = ?1 ORDER BY u.name")?.query_map([role], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            (d, e, at, ids)
        }
        GroupRef::Team(team) => {
            let row: Option<(String, String, Option<String>)> = c
                .query_row(
                    "SELECT t.name, t.created_at, s.external_id FROM teams t LEFT JOIN scim_teams s ON s.team_id = t.id WHERE t.id = ?1 AND t.deleted_at IS NULL AND t.retired_at IS NULL",
                    [&team],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((name, created, external)) = row else { return Ok(None) };
            let ids = c
                .prepare(&format!("SELECT u.id, u.name FROM team_members m JOIN users u ON u.id = m.user_id WHERE m.team_id = ?1 AND {IN_SCOPE} ORDER BY u.name"))?
                .query_map([&team], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            (name, external, created, ids)
        }
    };
    let mut out = json!({
        "schemas": [GROUP_SCHEMA],
        "id": id,
        "displayName": display,
        "meta": { "resourceType": "Group", "created": created, "lastModified": created, "location": format!("{base}/scim/v2/Groups/{id}") },
    });
    if members {
        out["members"] = json!(ids.iter().map(|(u, n)| json!({ "value": u, "display": n, "$ref": format!("{base}/scim/v2/Users/{u}") })).collect::<Vec<_>>());
    }
    if let Some(e) = external {
        out["externalId"] = json!(e);
    }
    Ok(Some(out))
}

fn all_group_ids(c: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut ids: Vec<String> = c.prepare("SELECT role FROM scim_roles ORDER BY role")?.query_map([], |r| Ok(format!("role-{}", r.get::<_, String>(0)?)))?.collect::<rusqlite::Result<_>>()?;
    let teams: Vec<String> = c.prepare("SELECT id FROM teams WHERE deleted_at IS NULL AND retired_at IS NULL ORDER BY name")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    ids.extend(teams);
    Ok(ids)
}

async fn list_groups(State(st): State<AuthState>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    let filter = match q.get("filter").map(|f| parse_filter(f)).transpose() {
        Ok(f) => f,
        Err(e) => return scim_error(StatusCode::BAD_REQUEST, &e, Some("invalidFilter")),
    };
    let members = !q.get("excludedAttributes").is_some_and(|x| x.to_ascii_lowercase().contains("members"));
    let base = base(&st);
    let (start, count) = paging(&q);
    let out = st.store.with_conn(|c| -> rusqlite::Result<Result<Vec<Json>, String>> {
        let mut all = vec![];
        for id in all_group_ids(c)? {
            if let Some(g) = group_json(c, &id, &base, members)? {
                let keep = match &filter {
                    None => true,
                    Some((a, v)) if a == "displayname" => g["displayName"].as_str().is_some_and(|d| d.eq_ignore_ascii_case(v)),
                    Some((a, v)) if a == "externalid" => g["externalId"].as_str() == Some(v.as_str()),
                    Some((a, v)) if a == "id" => id == *v,
                    Some((a, _)) => return Ok(Err(format!("filtering groups by {a} is not supported"))),
                };
                if keep {
                    all.push(g);
                }
            }
        }
        Ok(Ok(all))
    });
    match out {
        Ok(Ok(all)) => list_response(all, start, count),
        Ok(Err(e)) => scim_error(StatusCode::BAD_REQUEST, &e, Some("invalidFilter")),
        Err(e) => internal(e),
    }
}

async fn get_group(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    let members = !q.get("excludedAttributes").is_some_and(|x| x.to_ascii_lowercase().contains("members"));
    let base = base(&st);
    match st.store.with_conn(|c| group_json(c, &id, &base, members)) {
        Ok(Some(g)) => scim_reply(StatusCode::OK, g),
        Ok(None) => scim_error(StatusCode::NOT_FOUND, "no such group", None),
        Err(e) => internal(e),
    }
}

fn member_ids(v: &Json) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|m| m["value"].as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// A unique team name: `name`, else `name (2)`, `name (3)`…
fn unique_team_name(c: &Connection, name: &str, except: Option<&str>) -> rusqlite::Result<String> {
    let mut candidate = name.to_string();
    let mut n = 2;
    while c.query_row("SELECT COUNT(*) FROM teams WHERE lower(name) = lower(?1) AND id != ?2 AND deleted_at IS NULL", params![candidate, except.unwrap_or("")], |r| r.get::<_, i64>(0))? > 0 {
        candidate = format!("{name} ({n})");
        n += 1;
    }
    Ok(candidate)
}

fn unique_team_key(c: &Connection, name: &str) -> rusqlite::Result<String> {
    let letters: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).take(4).collect();
    let base = if letters.is_empty() { "TEAM".to_string() } else { letters };
    let mut candidate = base.clone();
    let mut n = 2;
    while c.query_row("SELECT COUNT(*) FROM teams WHERE key = ?1", [&candidate], |r| r.get::<_, i64>(0))? > 0 {
        candidate = format!("{}{n}", &base[..base.len().min(5)]);
        n += 1;
    }
    Ok(candidate)
}

fn mutation(entity: &str, id: &str, kind: &str, data: Json) -> Mutation {
    Mutation { mutation_id: None, entity: entity.into(), id: id.into(), kind: kind.into(), data: data.as_object().cloned().unwrap_or_default() }
}

/// Make a linked team's members `want` (only people SCIM sees), as the server.
fn set_team_members(st: &AuthState, team: &str, want: Option<&BTreeSet<String>>, add: &BTreeSet<String>, remove: &BTreeSet<String>) -> Result<(), Err> {
    let current: Vec<(String, String)> = st
        .store
        .with_conn(|c| c.prepare("SELECT id, user_id FROM team_members WHERE team_id = ?1")?.query_map([team], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string(), None))?;
    let have: BTreeSet<String> = current.iter().map(|(_, u)| u.clone()).collect();
    let mut target: BTreeSet<String> = want.cloned().unwrap_or_else(|| have.clone());
    target.extend(add.iter().cloned());
    for r in remove {
        target.remove(r);
    }
    let target: BTreeSet<String> = st
        .store
        .with_conn(|c| -> rusqlite::Result<BTreeSet<String>> {
            let mut out = BTreeSet::new();
            for u in &target {
                if visible(c, u)? {
                    out.insert(u.clone());
                }
            }
            Ok(out)
        })
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string(), None))?;
    // People the identity provider can't see (unlinked guests, owners it didn't make, people on
    // unclaimed domains) stay as they are.
    let unseen: BTreeSet<String> = st
        .store
        .with_conn(|c| -> rusqlite::Result<BTreeSet<String>> {
            let mut out = BTreeSet::new();
            for (_, u) in &current {
                if !visible(c, u)? {
                    out.insert(u.clone());
                }
            }
            Ok(out)
        })
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string(), None))?;
    let mut muts = vec![];
    for (row, user) in &current {
        if !target.contains(user) && !unseen.contains(user) {
            muts.push(mutation("team_members", row, "delete", json!({})));
        }
    }
    for user in target.difference(&have) {
        muts.push(mutation("team_members", &uuid::Uuid::new_v4().to_string(), "create", json!({ "team_id": team, "user_id": user })));
    }
    if muts.is_empty() {
        return Ok(());
    }
    st.store.mutate("", None, &muts).map(|_| ()).map_err(|e| (StatusCode::BAD_REQUEST, e.message, None))
}

/// The role the role groups give `user`: the highest of the groups they are in, else member.
fn role_from_groups(tx: &Transaction<'_>, user: &str) -> rusqlite::Result<String> {
    let roles: Vec<String> = tx.prepare("SELECT m.role FROM scim_role_members m JOIN scim_roles r ON r.role = m.role WHERE m.user_id = ?1")?.query_map([user], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(["owner", "admin", "guest"].iter().find(|r| roles.iter().any(|x| x == *r)).map(|r| r.to_string()).unwrap_or_else(|| "member".into()))
}

/// Set a role group's members and apply the roles that follow, in one transaction.
fn set_role_members(st: &AuthState, origin: &Origin, role: &str, want: Option<&BTreeSet<String>>, add: &BTreeSet<String>, remove: &BTreeSet<String>) -> Result<(), Err> {
    let out = st.store.write_internal_try("", |tx, ctx| -> rusqlite::Result<Result<(), Err>> {
        let have: BTreeSet<String> = tx.prepare("SELECT user_id FROM scim_role_members WHERE role = ?1")?.query_map([role], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let mut target = want.cloned().unwrap_or_else(|| have.clone());
        target.extend(add.iter().cloned());
        for r in remove {
            target.remove(r);
        }
        let mut target_ok = BTreeSet::new();
        for u in &target {
            if visible(tx, u)? {
                target_ok.insert(u.clone());
            }
        }
        tx.execute("DELETE FROM scim_role_members WHERE role = ?1", [role])?;
        for u in &target_ok {
            tx.execute("INSERT OR IGNORE INTO scim_role_members (role, user_id) VALUES (?1, ?2)", params![role, u])?;
        }
        let touched: BTreeSet<String> = have.symmetric_difference(&target_ok).cloned().collect();
        ctx.origin = origin.clone();
        for u in touched {
            let desired = role_from_groups(tx, &u)?;
            let current: String = tx.query_row("SELECT role FROM users WHERE id = ?1", [&u], |r| r.get(0))?;
            if desired != current {
                if let Err((status, msg)) = members::apply_change(tx, ctx, "", &u, &Change { role: Some(desired.clone()), ..Default::default() })? {
                    return Ok(Err((status, msg, Some("mutability"))));
                }
                audit::log(tx, origin, ctx.now_ms, "scim.role_changed", None, Some(("user", &u)), json!({ "from": current, "to": desired }))?;
            }
        }
        Ok(Ok(()))
    });
    match out {
        Ok(r) => r,
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string(), None)),
    }
}

fn internal_err(e: impl std::fmt::Display) -> Err {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string(), None)
}

/// Link a pushed group: a role group, the team mapped to its name, or a new team. Returns the
/// group id.
async fn link_new_group(st: &AuthState, s: &Settings, origin: &Origin, display: &str, external: Option<&str>, members: &BTreeSet<String>) -> Result<String, Err> {
    let (_, ts) = now_ts(st);
    if let Some(role) = ROLES.iter().find(|r| s.scim.role_name(r).eq_ignore_ascii_case(display)) {
        let inserted = st
            .store
            .with_conn(|c| c.execute("INSERT OR IGNORE INTO scim_roles (role, display_name, external_id, linked_at) VALUES (?1, ?2, ?3, ?4)", params![role, display, external, ts]))
            .map_err(internal_err)?;
        if inserted == 0 {
            return Err((StatusCode::CONFLICT, format!("the {role} role group is already linked"), Some("uniqueness")));
        }
        set_role_members(st, origin, role, Some(members), &BTreeSet::new(), &BTreeSet::new())?;
        st.store.with_conn(|c| audit::log(c, origin, st.store.now_ms(), "scim.role_group_linked", None, None, json!({ "role": role, "name": display }))).map_err(internal_err)?;
        return Ok(format!("role-{role}"));
    }
    let mapped: Option<String> = st
        .store
        .with_conn(|c| {
            c.query_row(
                "SELECT n.team_id FROM scim_team_names n JOIN teams t ON t.id = n.team_id WHERE lower(n.group_name) = lower(?1) AND t.deleted_at IS NULL AND t.retired_at IS NULL \
                 AND NOT EXISTS (SELECT 1 FROM scim_teams s WHERE s.team_id = n.team_id)",
                [display],
                |r| r.get(0),
            )
            .optional()
        })
        .map_err(internal_err)?;
    let team = match mapped {
        Some(t) => t,
        None => {
            let (name, key) = st.store.with_conn(|c| -> rusqlite::Result<(String, String)> { Ok((unique_team_name(c, display, None)?, unique_team_key(c, display)?)) }).map_err(internal_err)?;
            let (team, _) = crate::seed::create_team(&st.store, "", &key, &name, super::saml::color_for(display)).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string(), None))?;
            team
        }
    };
    link_team(st, origin, &team, display, external)?;
    set_team_members(st, &team, Some(members), &BTreeSet::new(), &BTreeSet::new())?;
    Ok(team)
}

fn link_team(st: &AuthState, origin: &Origin, team: &str, display: &str, external: Option<&str>) -> Result<(), Err> {
    let (now, ts) = now_ts(st);
    st.store
        .with_conn(|c| -> rusqlite::Result<()> {
            let n = c.execute("INSERT OR IGNORE INTO scim_teams (team_id, display_name, external_id, linked_at) VALUES (?1, ?2, ?3, ?4)", params![team, display, external, ts])?;
            if n > 0 {
                audit::log(c, origin, now, "scim.team_linked", None, Some(("team", team)), json!({ "group": display }))?;
            }
            Ok(())
        })
        .map_err(internal_err)?;
    show_link(&st.store, &[team.to_string()]).map_err(internal_err)
}

/// Copy each team's link onto its synced row (`teams.idp_group`), so every app knows which
/// teams' members come from the identity provider (SEC-14) and hides Join and Leave there.
pub(crate) fn show_link(store: &crate::store::Store, teams: &[String]) -> anyhow::Result<()> {
    store.write_internal("", |tx, ctx| -> rusqlite::Result<()> {
        let on = settings(tx)?.scim.enabled;
        for team in teams {
            let group: Option<String> = if on { tx.query_row("SELECT display_name FROM scim_teams WHERE team_id = ?1", [team], |r| r.get(0)).optional()? } else { None };
            if tx.execute("UPDATE teams SET idp_group = ?1 WHERE id = ?2 AND idp_group IS NOT ?1", params![group, team])? > 0 {
                record(tx, ctx, &schema::TEAMS, team, None)?;
            }
        }
        Ok(())
    })
}

/// Every team whose synced link may be out of date (`show_link`).
fn show_all_links(store: &crate::store::Store) -> anyhow::Result<()> {
    let teams: Vec<String> = store.with_conn(|c| c.prepare("SELECT id FROM teams WHERE idp_group IS NOT NULL OR id IN (SELECT team_id FROM scim_teams)")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>())?;
    show_link(store, &teams)
}

fn is_linked_team(c: &Connection, team: &str) -> rusqlite::Result<bool> {
    c.query_row("SELECT COUNT(*) FROM scim_teams WHERE team_id = ?1", [team], |r| r.get::<_, i64>(0)).map(|n| n > 0)
}

/// Rename a linked team to the group's display name (with a suffix when taken).
fn rename_team(st: &AuthState, team: &str, display: &str) -> Result<(), Err> {
    let (current, unique) = st
        .store
        .with_conn(|c| -> rusqlite::Result<(String, String)> {
            c.execute("UPDATE scim_teams SET display_name = ?1 WHERE team_id = ?2", params![display, team])?;
            Ok((c.query_row("SELECT name FROM teams WHERE id = ?1", [team], |r| r.get(0))?, unique_team_name(c, display, Some(team))?))
        })
        .map_err(internal_err)?;
    show_link(&st.store, &[team.to_string()]).map_err(internal_err)?;
    if current == unique {
        return Ok(());
    }
    st.store.mutate("", None, &[mutation("teams", team, "update", json!({ "name": unique }))]).map(|_| ()).map_err(|e| (StatusCode::BAD_REQUEST, e.message, None))
}

async fn create_group(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let s = match authorize(&st, &headers) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let input = match body_of(&body) {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(display) = input.get("displayName").and_then(opt_str_ref) else { return scim_error(StatusCode::BAD_REQUEST, "displayName is required", Some("invalidValue")) };
    let external = input.get("externalId").and_then(Json::as_str).map(str::to_string);
    let members: BTreeSet<String> = input.get("members").map(member_ids).unwrap_or_default().into_iter().collect();
    let origin = Origin::from_headers(&headers);
    match link_new_group(&st, &s, &origin, &display, external.as_deref(), &members).await {
        Ok(id) => {
            let base = base(&st);
            match st.store.with_conn(|c| group_json(c, &id, &base, true)) {
                Ok(Some(g)) => {
                    let mut res = scim_reply(StatusCode::CREATED, g);
                    if let Ok(v) = HeaderValue::from_str(&format!("{}/Groups/{id}", scim_base(&st))) {
                        res.headers_mut().insert(header::LOCATION, v);
                    }
                    res
                }
                Ok(None) => scim_error(StatusCode::NOT_FOUND, "no such group", None),
                Err(e) => internal(e),
            }
        }
        Err(e) => err_response(e),
    }
}

fn opt_str_ref(v: &Json) -> Option<String> {
    opt_str(v)
}

/// What a PUT or PATCH asks of a group.
#[derive(Default)]
struct GroupChange {
    display: Option<String>,
    replace: Option<BTreeSet<String>>,
    add: BTreeSet<String>,
    remove: BTreeSet<String>,
}

fn parse_group_patch(o: &Map<String, Json>) -> Result<GroupChange, Err> {
    let ops = o.get("Operations").or_else(|| o.get("operations")).and_then(Json::as_array).ok_or_else(|| bad("send Operations", "invalidSyntax"))?;
    let mut ch = GroupChange::default();
    for op in ops {
        let kind = op["op"].as_str().unwrap_or("").to_ascii_lowercase();
        let path = op["path"].as_str().map(str::trim).unwrap_or("");
        let lower = path.to_ascii_lowercase();
        let value = &op["value"];
        match (kind.as_str(), lower.as_str()) {
            ("add", "members") => ch.add.extend(member_ids(value)),
            ("replace", "members") => ch.replace = Some(member_ids(value).into_iter().collect()),
            ("remove", "members") if value.is_array() => ch.remove.extend(member_ids(value)),
            ("remove", "members") => ch.replace = Some(BTreeSet::new()),
            ("remove", p) if p.starts_with("members[") => {
                // members[value eq "id"]
                let inner = &path[path.find('[').unwrap_or(0) + 1..path.rfind(']').unwrap_or(path.len())];
                let (_, v) = parse_filter(inner).map_err(|e| bad(e, "invalidPath"))?;
                ch.remove.insert(v);
            }
            ("replace" | "add", "displayname") => ch.display = opt_str(value),
            ("replace" | "add", "externalid") => {}
            ("replace" | "add", "") => {
                if let Some(d) = value.get("displayName").and_then(opt_str_ref) {
                    ch.display = Some(d);
                }
                if let Some(m) = value.get("members") {
                    if kind == "replace" {
                        ch.replace = Some(member_ids(m).into_iter().collect());
                    } else {
                        ch.add.extend(member_ids(m));
                    }
                }
            }
            _ => return Err(bad(format!("unsupported operation {kind} {path}"), "invalidPath")),
        }
    }
    Ok(ch)
}

async fn change_group(st: &AuthState, headers: &HeaderMap, id: &str, ch: GroupChange) -> Response {
    let origin = Origin::from_headers(headers);
    let base = base(st);
    let result: Result<(), Err> = match group_ref(id) {
        GroupRef::Role(role) => {
            let linked = st.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM scim_roles WHERE role = ?1", [role], |r| r.get::<_, i64>(0))).unwrap_or(0) > 0;
            if !linked {
                return scim_error(StatusCode::NOT_FOUND, "no such group", None);
            }
            // Renaming happens in the identity provider; the role stays.
            if let Some(d) = &ch.display {
                let _ = st.store.with_conn(|c| c.execute("UPDATE scim_roles SET display_name = ?1 WHERE role = ?2", params![d, role]));
            }
            set_role_members(st, &origin, role, ch.replace.as_ref(), &ch.add, &ch.remove)
        }
        GroupRef::Team(team) => {
            let live = st.store.with_conn(|c| team_live(c, &team)).unwrap_or(false);
            if !live {
                return scim_error(StatusCode::NOT_FOUND, "no such group", None);
            }
            let linked = st.store.with_conn(|c| is_linked_team(c, &team)).unwrap_or(false);
            let step = (|| {
                if !linked {
                    // An imported team the identity provider now pushes to.
                    let name = ch.display.clone().unwrap_or_else(|| st.store.with_conn(|c| c.query_row("SELECT name FROM teams WHERE id = ?1", [&team], |r| r.get(0))).unwrap_or_default());
                    link_team(st, &origin, &team, &name, None)?;
                }
                if let Some(d) = &ch.display {
                    rename_team(st, &team, d)?;
                }
                set_team_members(st, &team, ch.replace.as_ref(), &ch.add, &ch.remove)
            })();
            step
        }
    };
    match result {
        Ok(()) => match st.store.with_conn(|c| group_json(c, id, &base, true)) {
            Ok(Some(g)) => scim_reply(StatusCode::OK, g),
            Ok(None) => scim_error(StatusCode::NOT_FOUND, "no such group", None),
            Err(e) => internal(e),
        },
        Err(e) => err_response(e),
    }
}

async fn put_group(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    let input = match body_of(&body) {
        Ok(i) => i,
        Err(r) => return r,
    };
    let ch = GroupChange {
        display: input.get("displayName").and_then(opt_str_ref),
        replace: Some(input.get("members").map(member_ids).unwrap_or_default().into_iter().collect()),
        ..Default::default()
    };
    change_group(&st, &headers, &id, ch).await
}

async fn patch_group(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    let input = match body_of(&body) {
        Ok(i) => i,
        Err(r) => return r,
    };
    match parse_group_patch(&input) {
        Ok(ch) => {
            let res = change_group(&st, &headers, &id, ch).await;
            // Okta and Entra accept 204 or 200 with the group; send the group.
            res
        }
        Err(e) => err_response(e),
    }
}

/// `DELETE /Groups/{id}`: a team loses every member and becomes private; a role group's members
/// lose its role.
async fn delete_group(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if let Err(r) = authorize(&st, &headers) {
        return r;
    }
    let origin = Origin::from_headers(&headers);
    let out: Result<(), Err> = match group_ref(&id) {
        GroupRef::Role(role) => {
            let had = st.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM scim_roles WHERE role = ?1", [role], |r| r.get::<_, i64>(0))).unwrap_or(0) > 0;
            if !had {
                return scim_error(StatusCode::NOT_FOUND, "no such group", None);
            }
            set_role_members(st_ref(&st), &origin, role, Some(&BTreeSet::new()), &BTreeSet::new(), &BTreeSet::new()).and_then(|_| {
                st.store
                    .with_conn(|c| -> rusqlite::Result<()> {
                        c.execute("DELETE FROM scim_roles WHERE role = ?1", [role])?;
                        audit::log(c, &origin, st.store.now_ms(), "scim.role_group_unlinked", None, None, json!({ "role": role }))
                    })
                    .map_err(internal_err)
            })
        }
        GroupRef::Team(team) => {
            let linked = st.store.with_conn(|c| is_linked_team(c, &team)).unwrap_or(false);
            if !linked {
                return scim_error(StatusCode::NOT_FOUND, "no such group", None);
            }
            set_team_members(&st, &team, Some(&BTreeSet::new()), &BTreeSet::new(), &BTreeSet::new())
                .and_then(|_| st.store.mutate("", None, &[mutation("teams", &team, "update", json!({ "private": true }))]).map(|_| ()).map_err(|e| (StatusCode::BAD_REQUEST, e.message, None)))
                .and_then(|_| {
                    st.store
                        .with_conn(|c| -> rusqlite::Result<()> {
                            c.execute("DELETE FROM scim_teams WHERE team_id = ?1", [&team])?;
                            audit::log(c, &origin, st.store.now_ms(), "scim.team_unlinked", None, Some(("team", &team)), json!({ "deleted": true }))
                        })
                        .map_err(internal_err)
                })
                .and_then(|_| show_link(&st.store, &[team.clone()]).map_err(internal_err))
        }
    };
    match out {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => err_response(e),
    }
}

fn st_ref(st: &AuthState) -> &AuthState {
    st
}

// ---- rules for everyone else ------------------------------------------------------------------

/// Whether `team`'s members are managed by the identity provider (a linked team while SCIM is on).
pub fn team_managed(c: &Connection, team: &str) -> rusqlite::Result<bool> {
    Ok(settings(c)?.scim.enabled && is_linked_team(c, team)?)
}

/// Why an admin may not make this change by hand while SCIM is on (`members::apply_change`).
pub fn manual_change_refusal(c: &Connection, actor: &str, id: &str, old_role: &str, new_role: &str, active_change: bool) -> rusqlite::Result<Option<String>> {
    if actor.is_empty() {
        return Ok(None);
    }
    let s = settings(c)?;
    if !s.scim.enabled {
        return Ok(None);
    }
    let linked: i64 = c.query_row("SELECT COUNT(*) FROM scim_users WHERE user_id = ?1", [id], |r| r.get(0))?;
    let unlinked: i64 = c.query_row("SELECT COUNT(*) FROM scim_unlinked WHERE user_id = ?1", [id], |r| r.get(0))?;
    let outside_guest = old_role == "guest" && (unlinked > 0 || linked == 0);
    if old_role != new_role {
        let role_groups: i64 = c.query_row("SELECT COUNT(*) FROM scim_roles", [], |r| r.get(0))?;
        let governed = |r: &str| matches!(r, "owner" | "admin" | "guest");
        if role_groups > 0 && (governed(old_role) || governed(new_role)) && !(outside_guest && new_role == "guest") {
            return Ok(Some("Roles come from your identity provider's role groups while they are linked. Change the person's groups there.".into()));
        }
    }
    if active_change && !outside_guest && s.scim.override_by.as_deref() != Some(actor) {
        return Ok(Some("Your identity provider manages who is active while SCIM is on. Turn on the manual suspension override under Settings › Identity to suspend someone by hand.".into()));
    }
    Ok(None)
}

/// Why `actor` may not add or remove this membership by hand: its team is linked to a
/// directory group. The server (SCIM itself) always may.
pub fn membership_refusal(c: &Connection, actor: &str, m: &Mutation, data: &Map<String, Json>) -> rusqlite::Result<Option<String>> {
    if actor.is_empty() {
        return Ok(None);
    }
    let team: Option<String> = match data.get("team_id").and_then(Json::as_str) {
        Some(t) => Some(t.to_string()),
        None => c.query_row("SELECT team_id FROM team_members WHERE id = ?1", [&m.id], |r| r.get(0)).optional()?,
    };
    let Some(team) = team else { return Ok(None) };
    if !team_managed(c, &team)? {
        return Ok(None);
    }
    // A guest managed outside the identity provider can still be added or removed by hand.
    let user: Option<String> = match data.get("user_id").and_then(Json::as_str) {
        Some(u) => Some(u.to_string()),
        None if m.kind == "create" => Some(actor.to_string()),
        None => c.query_row("SELECT user_id FROM team_members WHERE id = ?1", [&m.id], |r| r.get(0)).optional()?,
    };
    if let Some(u) = user {
        let unlinked: i64 = c.query_row("SELECT COUNT(*) FROM scim_unlinked WHERE user_id = ?1", [&u], |r| r.get(0))?;
        if unlinked > 0 {
            return Ok(None);
        }
    }
    if m.kind == "update" && !data.contains_key("team_id") && !data.contains_key("user_id") {
        return Ok(None); // owner changes stay in Tangent
    }
    Ok(Some("This team's members come from your identity provider. Change the directory group there.".into()))
}

/// Why an invite can't be sent while SCIM is on (members come from the identity provider).
pub fn invite_refusal(c: &Connection, role: &str) -> rusqlite::Result<Option<String>> {
    if role != "guest" && settings(c)?.scim.enabled {
        return Ok(Some("While SCIM is on, members join through your identity provider. You can still invite guests.".into()));
    }
    Ok(None)
}

// ---- admin settings ---------------------------------------------------------------------------

pub fn describe(c: &Connection, s: &Settings, base: &str) -> rusqlite::Result<Json> {
    let teams: Vec<Json> = c
        .prepare(
            "SELECT t.id, t.key, t.name, coalesce(t.private, 0), n.group_name, s.display_name, s.linked_at FROM teams t \
             LEFT JOIN scim_team_names n ON n.team_id = t.id LEFT JOIN scim_teams s ON s.team_id = t.id \
             WHERE t.deleted_at IS NULL AND t.retired_at IS NULL ORDER BY t.name",
        )?
        .query_map([], |r| {
            Ok(json!({
                "team_id": r.get::<_, String>(0)?, "key": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?, "private": r.get::<_, bool>(3)?,
                "group_mapping": r.get::<_, Option<String>>(4)?, "linked": r.get::<_, Option<String>>(6)?.is_some(), "linked_group": r.get::<_, Option<String>>(5)?,
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut roles = vec![];
    for role in ROLES {
        let linked: Option<String> = c.query_row("SELECT display_name FROM scim_roles WHERE role = ?1", [role], |r| r.get(0)).optional()?;
        let members: i64 = c.query_row("SELECT COUNT(*) FROM scim_role_members WHERE role = ?1", [role], |r| r.get(0))?;
        roles.push(json!({ "role": role, "group_name": s.scim.role_name(role), "linked": linked.is_some(), "linked_name": linked, "members": members }));
    }
    let guests: Vec<Json> = c
        .prepare(
            "SELECT u.id, u.name, u.email, EXISTS (SELECT 1 FROM scim_users s WHERE s.user_id = u.id), EXISTS (SELECT 1 FROM scim_unlinked x WHERE x.user_id = u.id) \
             FROM users u WHERE u.kind = 'person' AND u.role = 'guest' AND u.departed_at IS NULL ORDER BY u.name",
        )?
        .query_map([], |r| Ok(json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "email": r.get::<_, Option<String>>(2)?, "provisioned": r.get::<_, bool>(3)?, "unlinked": r.get::<_, bool>(4)? })))?
        .collect::<rusqlite::Result<_>>()?;
    let provisioned: i64 = c.query_row("SELECT COUNT(*) FROM scim_users s JOIN users u ON u.id = s.user_id WHERE u.departed_at IS NULL", [], |r| r.get(0))?;
    let override_name: Option<String> = match &s.scim.override_by {
        Some(id) => c.query_row("SELECT name FROM users WHERE id = ?1", [id], |r| r.get(0)).optional()?,
        None => None,
    };
    Ok(json!({
        "enabled": s.scim.enabled,
        "base_url": format!("{base}/scim/v2"),
        "token_set": s.scim.token_hash.is_some(),
        "role_groups": roles,
        "default_teams": s.scim.default_teams,
        "override_by": s.scim.override_by,
        "override_by_name": override_name,
        "teams": teams,
        "guests": guests,
        "provisioned": provisioned,
    }))
}

fn scim_changed(st: &AuthState, headers: &HeaderMap, actor: &str, kind: &str, target: Option<(&str, &str)>, data: Json, extra: Option<(&str, Json)>) -> Response {
    let origin = Origin::from_headers(headers);
    let (now, _) = now_ts(st);
    let base = base(st);
    match st.store.with_conn(|c| -> rusqlite::Result<Json> {
        audit::log(c, &origin, now, kind, Some(actor), target, data)?;
        describe_all(c, &base)
    }) {
        Ok(mut v) => {
            if let Some((k, x)) = extra {
                v[k] = x;
            }
            reply(StatusCode::OK, v)
        }
        Err(e) => internal(e),
    }
}

/// `PUT /api/identity/scim` `{enabled?, role_names?, default_teams?, override?}` (owners).
async fn put_scim(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `enabled`, `role_names`, `default_teams` or `override`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let actor2 = actor.clone();
    let out = st.store.with_conn(|c| -> rusqlite::Result<Result<(String, Json), String>> {
        let tx = c.unchecked_transaction()?;
        let mut s = settings(&tx)?;
        let mut kind = "scim.settings_changed";
        if let Some(on) = input.get("enabled").and_then(Json::as_bool) {
            if on && !s.scim.enabled {
                kind = "scim.enabled";
            }
            if !on && s.scim.enabled {
                // Turning SCIM off unlinks every team and role group.
                tx.execute("DELETE FROM scim_teams", [])?;
                tx.execute("DELETE FROM scim_role_members", [])?;
                tx.execute("DELETE FROM scim_roles", [])?;
                s.scim.override_by = None;
                kind = "scim.disabled";
            }
            s.scim.enabled = on;
        }
        if let Some(names) = input.get("role_names").and_then(Json::as_object) {
            for (role, name) in names {
                if !ROLES.contains(&role.as_str()) {
                    return Ok(Err(format!("role groups are owner, admin and guest, not {role}")));
                }
                let linked: i64 = tx.query_row("SELECT COUNT(*) FROM scim_roles WHERE role = ?1", [role], |r| r.get(0))?;
                if linked > 0 {
                    return Ok(Err(format!("the {role} role group is already linked; rename it in your identity provider")));
                }
                match name.as_str().map(str::trim).filter(|n| !n.is_empty()) {
                    Some(n) => {
                        s.scim.role_names.insert(role.clone(), n.chars().take(120).collect());
                    }
                    None => {
                        s.scim.role_names.remove(role);
                    }
                }
            }
        }
        if let Some(teams) = input.get("default_teams").and_then(Json::as_array) {
            let mut ids = vec![];
            for t in teams.iter().filter_map(Json::as_str) {
                let ok: i64 = tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1 AND coalesce(private, 0) = 0 AND deleted_at IS NULL AND retired_at IS NULL", [t], |r| r.get(0))?;
                if ok == 0 {
                    return Ok(Err("default teams must be public teams".into()));
                }
                if !ids.contains(&t.to_string()) {
                    ids.push(t.to_string());
                }
            }
            s.scim.default_teams = ids;
        }
        if let Some(on) = input.get("override").and_then(Json::as_bool) {
            if on && !s.scim.enabled {
                return Ok(Err("turn on SCIM first".into()));
            }
            s.scim.override_by = on.then(|| actor2.clone());
            kind = if on { "scim.override_on" } else { "scim.override_off" };
        }
        super::save(&tx, &s)?;
        tx.commit()?;
        Ok(Ok((kind.to_string(), json!({ "enabled": s.scim.enabled, "role_names": s.scim.role_names, "default_teams": s.scim.default_teams, "override": s.scim.override_by.is_some() }))))
    });
    match out {
        Ok(Ok((kind, data))) => {
            if let Err(e) = show_all_links(&st.store) {
                return internal(e);
            }
            scim_changed(&st, &headers, &actor, &kind, None, data, None)
        }
        Ok(Err(m)) => error(StatusCode::BAD_REQUEST, m),
        Err(e) => internal(e),
    }
}

/// `POST /api/identity/scim/token` (owners): a new SCIM token, shown once; the old one stops.
async fn new_token(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    let actor = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let token = crate::auth::secret("tangent_scim_");
    let saved = st.store.with_conn(|c| -> rusqlite::Result<()> {
        let mut s = settings(c)?;
        s.scim.token_hash = Some(crate::store::hash_token(&token));
        super::save(c, &s)
    });
    if let Err(e) = saved {
        return internal(e);
    }
    scim_changed(&st, &headers, &actor, "scim.token_generated", None, json!({}), Some(("token", json!(token))))
}

/// `PUT /api/identity/scim/teams/{id}` `{group_name}`: the team's SCIM group mapping.
async fn put_team_mapping(State(st): State<AuthState>, headers: HeaderMap, Path(team): Path<String>, body: Bytes) -> Response {
    let actor = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `group_name`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let name = input.get("group_name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).map(|s| s.chars().take(120).collect::<String>());
    let out = st.store.with_conn(|c| -> rusqlite::Result<Result<(), (StatusCode, String)>> {
        if !team_live(c, &team)? {
            return Ok(Err((StatusCode::NOT_FOUND, "no such team".into())));
        }
        if let Some(n) = &name {
            let dup: i64 = c.query_row("SELECT COUNT(*) FROM scim_team_names WHERE lower(group_name) = lower(?1) AND team_id != ?2", params![n, team], |r| r.get(0))?;
            if dup > 0 {
                return Ok(Err((StatusCode::CONFLICT, format!("another team already maps the group {n}"))));
            }
            c.execute("INSERT INTO scim_team_names (team_id, group_name) VALUES (?1, ?2) ON CONFLICT(team_id) DO UPDATE SET group_name = excluded.group_name", params![team, n])?;
        } else {
            c.execute("DELETE FROM scim_team_names WHERE team_id = ?1", [&team])?;
        }
        Ok(Ok(()))
    });
    match out {
        Ok(Ok(())) => scim_changed(&st, &headers, &actor, "scim.team_mapping_changed", Some(("team", &team)), json!({ "group_name": name }), None),
        Ok(Err((s, m))) => error(s, m),
        Err(e) => internal(e),
    }
}

/// `POST /api/identity/scim/teams/{id}/unlink`: stop syncing a team the identity provider
/// disconnected without deleting the group. The team keeps its members.
async fn unlink_team(State(st): State<AuthState>, headers: HeaderMap, Path(team): Path<String>) -> Response {
    let actor = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(a) => a,
        Err(r) => return r,
    };
    match st.store.with_conn(|c| c.execute("DELETE FROM scim_teams WHERE team_id = ?1", [&team])) {
        Ok(0) => error(StatusCode::NOT_FOUND, "that team isn't linked to a directory group"),
        Ok(_) if show_link(&st.store, &[team.clone()]).is_err() => error(StatusCode::INTERNAL_SERVER_ERROR, "couldn't update the team"),
        Ok(_) => scim_changed(&st, &headers, &actor, "scim.team_unlinked", Some(("team", &team)), json!({ "deleted": false }), None),
        Err(e) => internal(e),
    }
}

/// `POST /api/identity/scim/users/{id}/unlink`: take a guest out of the identity provider's
/// hands; admins manage them in Tangent from then on and SCIM no longer sees them.
async fn unlink_guest(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let actor = match crate::members::owner(&st.store, &headers, "change sign-in security") {
        Ok(a) => a,
        Err(r) => return r,
    };
    let (_, ts) = now_ts(&st);
    let out = st.store.with_conn(|c| -> rusqlite::Result<Result<(), String>> {
        let role: Option<String> = c.query_row("SELECT role FROM users WHERE id = ?1 AND kind = 'person'", [&id], |r| r.get(0)).optional()?;
        if role.as_deref() != Some("guest") {
            return Ok(Err("only guests can be managed outside the identity provider".into()));
        }
        let tx = c.unchecked_transaction()?;
        tx.execute("DELETE FROM scim_users WHERE user_id = ?1", [&id])?;
        tx.execute("DELETE FROM scim_role_members WHERE user_id = ?1", [&id])?;
        tx.execute("INSERT OR IGNORE INTO scim_unlinked (user_id, at) VALUES (?1, ?2)", params![id, ts])?;
        tx.commit()?;
        Ok(Ok(()))
    });
    match out {
        Ok(Ok(())) => scim_changed(&st, &headers, &actor, "scim.guest_unlinked", Some(("user", &id)), json!({}), None),
        Ok(Err(m)) => error(StatusCode::BAD_REQUEST, m),
        Err(e) => internal(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_eq_filters() {
        assert_eq!(parse_filter(r#"userName eq "bjensen@example.com""#).unwrap(), ("username".into(), "bjensen@example.com".into()));
        assert_eq!(parse_filter(r#"displayName Eq "Tour Guides""#).unwrap(), ("displayname".into(), "Tour Guides".into()));
        assert!(parse_filter(r#"userName sw "j""#).is_err());
        assert!(parse_filter("userName eq bjensen").is_err());
    }
}
