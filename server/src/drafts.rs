//! Drafts (ISS-10): issues saved for later and unsent comments, private to their owner and synced
//! to each of their devices. A store child module.
//!
//! - Private: `store::audience_of` gives every draft op to its owner only, and bootstrap reads
//!   only the caller's rows. Their scope also follows the team or issue, so a draft about an issue
//!   its owner can no longer see goes away (`access::Resolver::scope`).
//! - Only the owner edits or deletes one (`store::before_delete`).
//! - The server deletes drafts `DRAFT_EXPIRY_DAYS` after their last edit (`purge`, from
//!   `Store::tick`), on the store clock.

use super::{Ctx, Mutation, MutationError, delete_cascading, fail, friendly_db_error, str_field};
use crate::schema::{self, DRAFT_EXPIRY_DAYS};
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value as Json, json};

pub const DRAFT_KINDS: &[&str] = &["issue", "comment"];

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

fn normalize(data: &mut Map<String, Json>) {
    for k in ["title", "body"] {
        if data.get(k).is_some_and(Json::is_null) {
            data.insert(k.into(), json!(""));
        }
    }
    if data.get("fields").is_some_and(Json::is_null) {
        data.insert("fields".into(), json!({}));
    }
}

pub(super) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if ctx.actor_id.is_empty() {
        return fail(m, "drafts belong to a person");
    }
    let kind = str_field(data, "kind").unwrap_or_default().to_string();
    if !DRAFT_KINDS.contains(&kind.as_str()) {
        return fail(m, format!("draft kind must be one of {}", DRAFT_KINDS.join(", ")));
    }
    if data.get("fields").is_some_and(|f| !f.is_object() && !f.is_null()) {
        return fail(m, "draft fields must be an object");
    }
    match kind.as_str() {
        "comment" => {
            let Some(issue) = str_field(data, "issue_id").map(str::to_string) else { return fail(m, "a comment draft needs issue_id") };
            let team: Option<String> = tx.query_row("SELECT team_id FROM issues WHERE id = ?1", [&issue], |r| r.get(0)).optional().map_err(db(m))?;
            let Some(team) = team else { return fail(m, "issue does not exist") };
            data.insert("team_id".into(), json!(team));
            if let Some(parent) = str_field(data, "parent_id") {
                let on: Option<String> = tx.query_row("SELECT issue_id FROM comments WHERE id = ?1", [parent], |r| r.get(0)).optional().map_err(db(m))?;
                if on.as_deref() != Some(issue.as_str()) {
                    return fail(m, "a reply draft's thread must be a comment on the same issue");
                }
            }
        }
        _ => {
            if data.get("issue_id").is_some_and(|v| !v.is_null()) || data.get("parent_id").is_some_and(|v| !v.is_null()) {
                return fail(m, "an issue draft has no issue_id or parent_id");
            }
        }
    }
    normalize(data);
    data.insert("user_id".into(), json!(ctx.actor_id));
    data.insert("created_at".into(), json!(ctx.ts));
    data.insert("updated_at".into(), json!(ctx.ts));
    Ok(())
}

pub(super) fn before_update(ctx: &Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if before["user_id"].as_str() != Some(ctx.actor_id) {
        return fail(m, format!("drafts '{}' does not exist", m.id));
    }
    for k in ["kind", "issue_id", "parent_id"] {
        if data.get(k).is_some_and(|v| *v != before[k]) {
            return fail(m, format!("a draft's {k} cannot change; save a new draft"));
        }
    }
    if before["kind"] == "comment" && data.get("team_id").is_some_and(|v| *v != before["team_id"]) {
        return fail(m, "a comment draft stays with its issue");
    }
    if data.get("fields").is_some_and(|f| !f.is_object() && !f.is_null()) {
        return fail(m, "draft fields must be an object");
    }
    normalize(data);
    data.insert("updated_at".into(), json!(ctx.ts));
    Ok(())
}

/// Delete drafts untouched for `DRAFT_EXPIRY_DAYS` (store clock). Each delete is an op for its
/// owner only, so their devices drop it too.
pub(super) fn purge(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let cutoff = crate::time::format_ts(ctx.now_ms - DRAFT_EXPIRY_DAYS * crate::time::DAY_MS);
    let ids: Vec<String> = tx.prepare("SELECT id FROM drafts WHERE updated_at < ?1")?.query_map([cutoff], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in ids {
        delete_cascading(tx, ctx, &schema::DRAFTS, &id, None)?;
    }
    Ok(())
}
