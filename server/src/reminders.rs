//! Personal reminders (INBOX-10): "remind me about this" on an issue, project, document (page)
//! or initiative. A store child module.
//!
//! - Private: `store::audience_of` gives every reminder op to its owner only; bootstrap reads only
//!   the caller's rows. Their scope follows the target, so a reminder about something
//!   its owner can no longer see goes away with it (`access::Resolver::scope`).
//! - One per person and target. Reschedule by updating `remind_at`; cancel by deleting the row.
//! - The server tick (`fire`, from `Store::tick`) turns each reminder whose `remind_at` has passed
//!   into a `reminder` notification for its owner, then deletes the reminder. Store clock.

use super::{Ctx, Mutation, MutationError, delete_cascading, fail, friendly_db_error, str_field};
use crate::schema;
use crate::targets::Target;
use rusqlite::{Transaction, params};
use serde_json::{Map, Value as Json, json};

/// What a reminder can be about: the column and the table it points into.
pub const REMINDER_TARGETS: &[&str] = &["issue_id", "project_id", "document_id", "initiative_id"];

fn table_of(col: &str) -> (&'static str, &'static str) {
    match col {
        "issue_id" => ("issues", "issue"),
        "project_id" => ("projects", "project"),
        "document_id" => ("documents", "document"),
        _ => ("initiatives", "initiative"),
    }
}

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

fn check_time(m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if let Some(v) = data.get("remind_at") {
        let Some(ms) = v.as_str().and_then(crate::time::parse_ts) else {
            return fail(m, "remind_at must be a timestamp such as 2027-01-04T09:00:00.000Z");
        };
        // Store one canonical form so the tick's text comparison orders correctly.
        data.insert("remind_at".into(), json!(crate::time::format_ts(ms)));
    }
    Ok(())
}

pub(super) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if ctx.actor_id.is_empty() {
        return fail(m, "reminders belong to a person");
    }
    let set: Vec<&str> = REMINDER_TARGETS.iter().copied().filter(|c| str_field(data, c).is_some_and(|v| !v.is_empty())).collect();
    if set.len() != 1 {
        return fail(m, "a reminder needs exactly one of issue_id, project_id, document_id, initiative_id");
    }
    let col = set[0];
    let target = str_field(data, col).unwrap_or_default().to_string();
    let (table, noun) = table_of(col);
    let exists: i64 = tx.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE id = ?1"), [&target], |r| r.get(0)).map_err(db(m))?;
    if exists == 0 {
        return fail(m, format!("that {noun} does not exist"));
    }
    let dup: i64 = tx
        .query_row(&format!("SELECT COUNT(*) FROM reminders WHERE user_id = ?1 AND {col} = ?2"), params![ctx.actor_id, target], |r| r.get(0))
        .map_err(db(m))?;
    if dup > 0 {
        return fail(m, "you already have a reminder here; reschedule or cancel it");
    }
    check_time(m, data)?;
    data.insert("user_id".into(), json!(ctx.actor_id));
    data.insert("created_at".into(), json!(ctx.ts));
    data.insert("updated_at".into(), json!(ctx.ts));
    Ok(())
}

pub(super) fn before_update(ctx: &Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if before["user_id"].as_str() != Some(ctx.actor_id) {
        return fail(m, format!("reminders '{}' does not exist", m.id));
    }
    for k in REMINDER_TARGETS {
        if data.get(*k).is_some_and(|v| *v != before[*k]) {
            return fail(m, "a reminder stays on its issue, project, document or initiative");
        }
    }
    check_time(m, data)?;
    data.insert("updated_at".into(), json!(ctx.ts));
    Ok(())
}

/// Send every reminder that is due (store clock) as a `reminder` notification to its owner, then
/// delete it. Each delete is an op for the owner only, so their devices drop the banner. A second
/// tick at the same time changes nothing.
pub(super) fn fire(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let now = crate::time::format_ts(ctx.now_ms);
    type Due = (String, String, Option<String>, Option<String>, Option<String>, Option<String>, String);
    let due: Vec<Due> = tx
        .prepare("SELECT id, user_id, issue_id, project_id, document_id, initiative_id, remind_at FROM reminders WHERE remind_at <= ?1 ORDER BY remind_at")?
        .query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?
        .collect::<Result<_, _>>()?;
    for (id, user, issue, project, document, initiative, at) in due {
        let target = match (issue, project, document, initiative) {
            (Some(i), ..) => Target::Issue(i),
            (None, Some(p), ..) => Target::Project(p),
            (None, None, Some(d), _) => Target::Document(d),
            (None, None, None, Some(i)) => Target::Initiative(i),
            (None, None, None, None) => {
                delete_cascading(tx, ctx, &schema::REMINDERS, &id, None)?;
                continue;
            }
        };
        if let Target::Initiative(i) = &target
            && tx.query_row("SELECT EXISTS(SELECT 1 FROM initiatives WHERE id = ?1 AND archived_at IS NOT NULL)", [i], |r| r.get::<_, bool>(0))?
        {
            delete_cascading(tx, ctx, &schema::REMINDERS, &id, None)?;
            continue;
        }
        crate::inbox::notify_about(tx, ctx, &user, "reminder", &[target], None, json!({ "remind_at": at }), None)?;
        delete_cascading(tx, ctx, &schema::REMINDERS, &id, None)?;
    }
    Ok(())
}
