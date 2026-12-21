//! Invites: an admin invites several addresses at once, choosing their role and the teams they
//! join. Each invite has a random code (stored as a SHA-256 hash) that expires after 7 days;
//! the accept link `<server>/invite/<code>` is returned once, when the invite is created, and
//! emailed when email is configured.

use super::{AuthState, Email, ROLES, admin, connect_url, error, insert_token, internal, json_body, normalize_email, reply, secret};
use crate::schema;
use crate::store::{hash_token, read_row, record};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};

pub const INVITE_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
pub const MAX_ADDRESSES: usize = 100;

/// A pending invite found by its code: (id, email, role, team ids, inviter name).
pub(crate) struct Pending {
    pub id: String,
    pub email: String,
    pub role: String,
    pub team_ids: Vec<String>,
    pub inviter: Option<String>,
}

/// The pending (unused, unrevoked, unexpired) invite with this code.
pub(crate) fn pending_by_code(conn: &Connection, code: &str, now_ms: i64) -> rusqlite::Result<Option<Pending>> {
    conn.query_row(
        "SELECT i.id, i.email, i.role, i.team_ids, u.name FROM invites i LEFT JOIN users u ON u.id = i.inviter_id \
         WHERE i.code_hash = ?1 AND i.accepted_at IS NULL AND i.revoked_at IS NULL AND i.expires_ms > ?2",
        params![hash_token(code), now_ms],
        |r| {
            let teams: String = r.get(3)?;
            Ok(Pending { id: r.get(0)?, email: r.get(1)?, role: r.get(2)?, team_ids: serde_json::from_str(&teams).unwrap_or_default(), inviter: r.get(4)? })
        },
    )
    .optional()
}

const PENDING: &str = "accepted_at IS NULL AND revoked_at IS NULL AND expires_ms > ?";

fn invite_json(row: &rusqlite::Row<'_>) -> rusqlite::Result<Json> {
    let teams: String = row.get("team_ids")?;
    let expires: i64 = row.get("expires_ms")?;
    Ok(json!({
        "id": row.get::<_, String>("id")?,
        "email": row.get::<_, String>("email")?,
        "role": row.get::<_, String>("role")?,
        "team_ids": serde_json::from_str::<Json>(&teams).unwrap_or(json!([])),
        "inviter_id": row.get::<_, Option<String>>("inviter_id")?,
        "created_at": row.get::<_, String>("created_at")?,
        "expires_at": crate::time::format_ts(expires),
    }))
}

pub(crate) fn invite_email(server_name: &str, inviter: &str, role: &str, link: &str, to: &str) -> Email {
    Email {
        to: to.to_string(),
        subject: format!("{inviter} invited you to {server_name}"),
        body: format!(
            "{inviter} invited you to join {server_name} on Tangent as {article} {role}.\n\n\
             Accept the invite here:\n{link}\n\n\
             The link works once and expires in 7 days. If you weren't expecting this, you can ignore this email.\n",
            article = if role == "admin" { "an" } else { "a" },
        ),
    }
}

/// `POST /api/invites` `{emails: [..], role?, team_ids?}` (admins). Creates one invite per new
/// address and skips the rest, saying why. Each created invite's `link` is in this response
/// only; `email_sent` says whether it was also emailed.
pub async fn create(State(st): State<AuthState>, headers: HeaderMap, body: Bytes) -> Response {
    // MEM-18: admins invite; members too when the workspace permission `invite` allows it.
    let inviter = match super::signed_in(&st.store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let (inviter_role, may_invite) = match st.store.with_conn(|c| Ok::<_, rusqlite::Error>((super::role_of(c, &inviter)?.unwrap_or_default(), crate::members::allowed(c, "invite", &inviter)?))) {
        Ok(v) => v,
        Err(e) => return internal(e),
    };
    if !may_invite {
        return error(StatusCode::FORBIDDEN, "only workspace admins can invite people");
    }
    let input = match json_body(&body, "send a JSON object with `emails` (a list of addresses), `role` and `team_ids`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(emails) = input.get("emails").and_then(Json::as_array) else { return error(StatusCode::BAD_REQUEST, "emails must be a list of addresses") };
    if emails.is_empty() || emails.len() > MAX_ADDRESSES {
        return error(StatusCode::BAD_REQUEST, format!("send 1-{MAX_ADDRESSES} addresses"));
    }
    let role = match input.get("role") {
        None | Some(Json::Null) => "member".to_string(),
        Some(Json::String(r)) if ROLES.contains(&r.as_str()) => r.clone(),
        Some(_) => return error(StatusCode::BAD_REQUEST, format!("role must be one of {}", ROLES.join(", "))),
    };
    // Admins invite up to their own role; members invite members and guests.
    let ceiling = if crate::access::is_admin_role(&inviter_role) { crate::members::rank(&inviter_role) } else { crate::members::rank("member") };
    if crate::members::rank(&role) > ceiling {
        return error(StatusCode::FORBIDDEN, format!("you cannot invite someone as {role}"));
    }
    // SEC-16: while SCIM is on, members come from the identity provider; guests can still be invited.
    match st.store.with_conn(|c| crate::identity::scim::invite_refusal(c, &role)) {
        Ok(Some(m)) => return error(StatusCode::FORBIDDEN, m),
        Ok(None) => {}
        Err(e) => return internal(e),
    }
    let mut team_ids: Vec<String> = vec![];
    match input.get("team_ids") {
        None | Some(Json::Null) => {}
        Some(Json::Array(ids)) => {
            for id in ids {
                let Some(id) = id.as_str() else { return error(StatusCode::BAD_REQUEST, "team_ids must be a list of team ids") };
                // Only teams the inviter can see (private teams stay hidden from outsiders).
                let exists = st.store.with_conn(|c| -> rusqlite::Result<i64> {
                    let n: i64 = c.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1", [id], |r| r.get(0))?;
                    let access = crate::access::Access::for_user(c, &inviter)?;
                    Ok(if access.admin || access.sees_team(id) { n } else { 0 })
                });
                match exists {
                    Ok(0) => return error(StatusCode::BAD_REQUEST, format!("team '{id}' does not exist")),
                    Ok(_) => {}
                    Err(e) => return internal(e),
                }
                if !team_ids.iter().any(|t| t == id) {
                    team_ids.push(id.to_string());
                }
            }
        }
        Some(_) => return error(StatusCode::BAD_REQUEST, "team_ids must be a list of team ids"),
    }

    let now = st.store.now_ms();
    let ts = crate::time::format_ts(now);
    let base = st.config.base_for(&headers);
    let teams_json = json!(team_ids).to_string();
    let origin = crate::audit::Origin::from_headers(&headers);
    // Decide and insert in one transaction; collect (invite json, code) for the created ones.
    let outcome = st.store.with_conn(|c| -> rusqlite::Result<(Vec<(Json, String)>, Vec<Json>, String)> {
        let tx = c.unchecked_transaction()?;
        let inviter_name: String = tx.query_row("SELECT name FROM users WHERE id = ?1", [&inviter], |r| r.get(0))?;
        let (mut created, mut skipped, mut seen) = (vec![], vec![], Vec::<String>::new());
        for raw in emails {
            let shown = raw.as_str().unwrap_or_default().trim().to_string();
            let Some(email) = raw.as_str().and_then(normalize_email) else {
                skipped.push(json!({ "email": shown, "reason": "invalid_email" }));
                continue;
            };
            if seen.contains(&email) {
                skipped.push(json!({ "email": email, "reason": "duplicate" }));
                continue;
            }
            seen.push(email.clone());
            let user: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE lower(email) = ?1", [&email], |r| r.get(0))?;
            if user > 0 {
                skipped.push(json!({ "email": email, "reason": "already_a_user" }));
                continue;
            }
            let invited: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM invites WHERE email = ? AND {PENDING}"), params![email, now], |r| r.get(0))?;
            if invited > 0 {
                skipped.push(json!({ "email": email, "reason": "already_invited" }));
                continue;
            }
            let id = uuid::Uuid::new_v4().to_string();
            let code = secret("tangent_inv_");
            tx.execute(
                "INSERT INTO invites (id, email, role, team_ids, code_hash, inviter_id, created_at, expires_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![id, email, role, teams_json, hash_token(&code), inviter, ts, now + INVITE_TTL_MS],
            )?;
            let row = tx.query_row("SELECT * FROM invites WHERE id = ?1", [&id], invite_json)?;
            crate::audit::log(&tx, &origin, now, "member.invited", Some(&inviter), Some(("invite", &id)), json!({ "email": email, "role": role, "team_ids": team_ids }))?;
            created.push((row, code));
        }
        tx.commit()?;
        Ok((created, skipped, inviter_name))
    });
    let (created, skipped, inviter_name) = match outcome {
        Ok(o) => o,
        Err(e) => return internal(e),
    };

    let mailer = &st.config.mailer;
    let mut invites = vec![];
    for (mut invite, code) in created {
        let link = format!("{base}/invite/{code}");
        let email = invite["email"].as_str().unwrap_or_default().to_string();
        let (sent, problem) = if mailer.is_configured() {
            match mailer.send(&invite_email(&st.config.server_name, &inviter_name, &role, &link, &email)).await {
                Ok(()) => (true, None),
                Err(e) => (false, Some(e)),
            }
        } else {
            (false, None)
        };
        invite["link"] = json!(link);
        invite["email_sent"] = json!(sent);
        if let Some(p) = problem {
            invite["email_error"] = json!(p);
        }
        invites.push(invite);
    }
    reply(StatusCode::CREATED, json!({ "invites": invites, "skipped": skipped, "email": mailer.kind() }))
}

/// `GET /api/invites` (admins): pending invites, without codes or links.
pub async fn list(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    if let Err(r) = admin(&st.store, &headers) {
        return r;
    }
    let now = st.store.now_ms();
    let rows = st.store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
        let mut stmt = c.prepare(&format!("SELECT * FROM invites WHERE {PENDING} ORDER BY created_at, email"))?;
        let rows = stmt.query_map([now], invite_json)?;
        rows.collect()
    });
    match rows {
        Ok(invites) => reply(StatusCode::OK, json!({ "invites": invites })),
        Err(e) => internal(e),
    }
}

/// `DELETE /api/invites/{id}` (admins): revoke a pending invite.
pub async fn revoke(State(st): State<AuthState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let actor = match admin(&st.store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let now = st.store.now_ms();
    let ts = crate::time::format_ts(now);
    let origin = crate::audit::Origin::from_headers(&headers);
    let done = st.store.with_conn(|c| -> rusqlite::Result<usize> {
        let n = c.execute("UPDATE invites SET revoked_at = ?1 WHERE id = ?2 AND accepted_at IS NULL AND revoked_at IS NULL", params![ts, id])?;
        if n > 0 {
            crate::audit::log(c, &origin, now, "member.invite_revoked", Some(&actor), Some(("invite", &id)), json!({}))?;
        }
        Ok(n)
    });
    match done {
        Ok(0) => error(StatusCode::NOT_FOUND, "no pending invite with that id"),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => internal(e),
    }
}

const COLORS: &[&str] = &["#E5484D", "#30A46C", "#8E4EC6", "#0091FF", "#F76B15", "#12A594", "#D6409F", "#6E79D6"];

enum Refused {
    Gone,
    EmailTaken,
}

/// `POST /api/invites/{code}/accept` `{name}` (no token: the code is the credential). Creates
/// the user with the invite's email and role, adds the memberships, uses up the invite and
/// returns `{user, token, server, connect_url}`. The token is shown only here.
pub async fn accept(State(st): State<AuthState>, headers: HeaderMap, Path(code): Path<String>, body: Bytes) -> Response {
    let input = match json_body(&body, "send a JSON object with your `name`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let name = input.get("name").and_then(Json::as_str).map(str::trim).unwrap_or_default().to_string();
    if name.is_empty() || name.chars().count() > 100 {
        return error(StatusCode::BAD_REQUEST, "enter your name (up to 100 characters)");
    }
    let user_id = uuid::Uuid::new_v4().to_string();
    let color = COLORS[user_id.bytes().map(usize::from).sum::<usize>() % COLORS.len()];
    let result = st.store.write_internal(&user_id, |tx, ctx| {
        let Some(invite) = pending_by_code(tx, &code, ctx.now_ms)? else { return Ok(Err(Refused::Gone)) };
        let taken: i64 = tx.query_row("SELECT COUNT(*) FROM users WHERE lower(email) = ?1", [&invite.email], |r| r.get(0))?;
        if taken > 0 {
            return Ok(Err(Refused::EmailTaken));
        }
        // SEC-04, SEC-11: an invite is an email sign-in; directly invited guests are exempt.
        crate::identity::policy::check_new(tx, &invite.email, &invite.role, "email")?;
        tx.execute(
            "INSERT INTO users (id, name, email, color, created_at, role) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![user_id, name, invite.email, color, ctx.ts, invite.role],
        )?;
        crate::account::assign_handle(tx, &user_id)?;
        record(tx, ctx, &schema::USERS, &user_id, None)?;
        // The connection lock makes check-then-claim atomic here; the condition guards anyway.
        let claimed = tx.execute(
            "UPDATE invites SET accepted_at = ?1, user_id = ?2 WHERE id = ?3 AND accepted_at IS NULL AND revoked_at IS NULL",
            params![ctx.ts, user_id, invite.id],
        )?;
        if claimed != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows); // rolls the user back
        }
        for team in &invite.team_ids {
            let id = uuid::Uuid::new_v4().to_string();
            // A team deleted, retired or moved to Recently deleted since the invite was sent
            // is skipped (teams.rs).
            let added = tx.execute(
                "INSERT OR IGNORE INTO team_members (id, team_id, user_id, created_at) SELECT ?1, id, ?2, ?3 FROM teams \
                 WHERE id = ?4 AND retired_at IS NULL AND deleted_at IS NULL",
                params![id, user_id, ctx.ts, team],
            )?;
            if added > 0 {
                record(tx, ctx, &schema::TEAM_MEMBERS, &id, None)?;
            }
        }
        // Work assigned to them while they were invited (MEM-21).
        crate::invite_assign::on_accept(tx, ctx, &invite.id, &invite.email, &user_id)?;
        // Issues and comments an import attributed to them become theirs.
        crate::imports::on_invite_accepted(tx, ctx, &invite.id, &user_id)?;
        let token = insert_token(tx, &user_id, "invite", &ctx.ts)?;
        let origin = crate::audit::Origin::from_headers(&headers);
        crate::audit::log(tx, &origin, ctx.now_ms, "member.joined", Some(&user_id), Some(("invite", &invite.id)), json!({ "email": invite.email, "role": invite.role }))?;
        crate::audit::log(tx, &origin, ctx.now_ms, "auth.signin", Some(&user_id), Some(("user", &user_id)), json!({ "method": "invite" }))?;
        Ok(Ok((read_row(tx, &schema::USERS, &user_id)?.unwrap_or(Json::Null), token)))
    });
    match result {
        Ok(Ok((user, token))) => {
            let server = st.config.base_for(&headers);
            reply(StatusCode::OK, json!({ "user": user, "token": token, "connect_url": connect_url(&server, &token), "server": server }))
        }
        Ok(Err(Refused::EmailTaken)) => error(StatusCode::CONFLICT, "a user with this email address already exists; sign in instead"),
        Ok(Err(Refused::Gone)) => gone(),
        Err(e) if is_no_rows(&e) => gone(),
        Err(e) => crate::identity::policy::as_refusal_any(&e).unwrap_or_else(|| internal(e)),
    }
}

fn gone() -> Response {
    error(StatusCode::GONE, "this invite link is invalid, expired, revoked or already used")
}

fn is_no_rows(e: &anyhow::Error) -> bool {
    matches!(e.downcast_ref::<rusqlite::Error>(), Some(rusqlite::Error::QueryReturnedNoRows))
}
