//! Invite and assign (MEM-21): an issue's assignee or a project's lead can be someone who was
//! invited but has not joined yet.
//!
//! - `issues.pending_assignee_email` and `projects.pending_lead_email` name a pending invite
//!   (`auth/invites.rs`). They are ordinary, opt-in fields written through `/api/mutate`, so
//!   inbox, webhooks and access scope run as for any write. Setting one clears the real
//!   assignee or lead; setting the real one (or clearing it) clears it. Only people who may
//!   invite set them.
//! - The invite must let its person see the work: the issue's team is in the invite's teams,
//!   or the team is public and the invitee is not a guest. A project lead needs one of the
//!   project's teams that way, or a project without teams and a non-guest invitee.
//! - When the invite is accepted, [`on_accept`] assigns the new person through the normal
//!   mutation path, in the same transaction that creates them. A revoked or expired invite
//!   leaves nothing behind: [`sweep`] (server tick) clears what still names it.

use crate::schema::{self, Entity};
use crate::store::{Ctx, Mutation, MutationError, fail, read_row};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

pub const ISSUE_FIELD: &str = "pending_assignee_email";
pub const PROJECT_FIELD: &str = "pending_lead_email";

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

/// A pending invite for `email`: (role, team ids).
fn pending_invite(conn: &Connection, email: &str, now_ms: i64) -> rusqlite::Result<Option<(String, Vec<String>)>> {
    conn.query_row(
        "SELECT role, team_ids FROM invites WHERE email = ?1 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_ms > ?2 \
         ORDER BY created_at DESC LIMIT 1",
        params![email, now_ms],
        |r| Ok((r.get::<_, String>(0)?, serde_json::from_str::<Vec<String>>(&r.get::<_, String>(1)?).unwrap_or_default())),
    )
    .optional()
}

/// Whether someone invited as `role` into `invited` teams will see `team`.
fn covers(conn: &Connection, role: &str, invited: &[String], team: &str) -> rusqlite::Result<bool> {
    if invited.iter().any(|t| t == team) {
        return Ok(true);
    }
    Ok(role != "guest" && !crate::access::team_is_private(conn, team)?)
}

/// Run from `store::apply` before the write (issues and projects).
pub(crate) fn before_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let (field, real) = match entity.name {
        "issues" => (ISSUE_FIELD, "assignee_id"),
        "projects" => (PROJECT_FIELD, "lead_id"),
        _ => return Ok(()),
    };
    if m.kind == "delete" {
        return Ok(());
    }
    // Picking a real person, or nobody, replaces a pending one.
    if data.contains_key(real) && !data.contains_key(field) {
        let before = read_row(tx, entity, &m.id).map_err(db(m))?;
        if before.as_ref().is_some_and(|b| b[field].is_string()) {
            data.insert(field.into(), Json::Null);
        }
        return Ok(());
    }
    let email = match data.get(field) {
        None | Some(Json::Null) => return Ok(()),
        Some(Json::String(e)) => e.trim().to_lowercase(),
        Some(_) => return fail(m, format!("{field} must be an email address or null")),
    };
    let db = db(m);
    if !ctx.actor_id.is_empty() && !crate::members::allowed(tx, "invite", ctx.actor_id).map_err(&db)? {
        return fail(m, "only people who may invite can assign work to someone who has not joined yet");
    }
    let Some((role, invited)) = pending_invite(tx, &email, ctx.now_ms).map_err(&db)? else {
        return fail(m, format!("{email} has no pending invite: invite them first"));
    };
    let before = read_row(tx, entity, &m.id).map_err(&db)?;
    let get = |k: &str| data.get(k).cloned().or_else(|| before.as_ref().map(|b| b[k].clone())).unwrap_or(Json::Null);
    let ok = if entity.name == "issues" {
        let team = get("team_id");
        covers(tx, &role, &invited, team.as_str().unwrap_or_default()).map_err(&db)?
    } else {
        let teams: Vec<String> = get("team_ids").as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect();
        if teams.is_empty() {
            role != "guest"
        } else {
            let mut any = false;
            for t in &teams {
                any |= covers(tx, &role, &invited, t).map_err(&db)?;
            }
            any
        }
    };
    if !ok {
        return fail(m, format!("{email} is not invited to a team that sees this {}: add its team to the invite", if entity.name == "issues" { "issue" } else { "project" }));
    }
    data.insert(field.into(), json!(email));
    data.insert(real.into(), Json::Null);
    Ok(())
}

/// After invite `invite` for `email` is accepted by `user` (inside the accepting transaction):
/// the work waiting for them is assigned to them through the normal mutation path, as the
/// person who invited them when they still can (history and inbox read "<inviter> assigned"),
/// else as the new person.
pub(crate) fn on_accept(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, invite: &str, email: &str, user: &str) -> rusqlite::Result<()> {
    let inviter: Option<String> = tx.query_row("SELECT inviter_id FROM invites WHERE id = ?1", [invite], |r| r.get(0)).optional()?.flatten();
    for (entity, field, real) in [(&schema::ISSUES, ISSUE_FIELD, "assignee_id"), (&schema::PROJECTS, PROJECT_FIELD, "lead_id")] {
        let ids: Vec<String> = tx.prepare(&format!("SELECT id FROM {} WHERE {field} = ?1", entity.name))?.query_map([email], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for id in ids {
            let m: Mutation = serde_json::from_value(json!({"entity": entity.name, "id": id, "kind": "update", "data": {real: user}})).expect("mutation");
            if let Some(by) = inviter.as_deref() {
                let mut as_inviter = Ctx::new(by, ctx.client_id, ctx.now_ms);
                if crate::store::apply_internal(tx, &mut as_inviter, &m).is_ok() {
                    ctx.ops.append(&mut as_inviter.ops);
                    continue;
                }
            }
            if crate::store::apply_internal(tx, ctx, &m).is_err() {
                // Nobody can take it over (the issue moved to a team they do not see): drop it.
                clear(tx, ctx, entity, field, &id)?;
            }
        }
    }
    Ok(())
}

/// Clear a pending assignee or lead (server-driven; recorded like any write, so replicas and
/// webhooks follow).
fn clear(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, entity: &Entity, field: &str, id: &str) -> rusqlite::Result<()> {
    tx.execute(&format!("UPDATE {} SET {field} = NULL WHERE id = ?1", entity.name), [id])?;
    crate::store::record(tx, ctx, entity, id, None)
}

/// Server tick: pending assignees and leads whose invite was revoked, expired or accepted by
/// someone who no longer matches are cleared. Cheap: it reads only rows that name someone.
pub(crate) fn sweep(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    for (entity, field) in [(&schema::ISSUES, ISSUE_FIELD), (&schema::PROJECTS, PROJECT_FIELD)] {
        let rows: Vec<(String, String)> = tx
            .prepare(&format!("SELECT id, {field} FROM {} WHERE {field} IS NOT NULL", entity.name))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (id, email) in rows {
            if pending_invite(tx, &email, ctx.now_ms)?.is_none() {
                clear(tx, ctx, entity, field, &id)?;
            }
        }
    }
    Ok(())
}
