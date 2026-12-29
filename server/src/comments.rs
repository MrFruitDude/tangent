//! Comment threads beyond posting and replying (structure.rs): resolving a thread, inline
//! comments anchored to a span of an issue's description, a workspace's own emoji, comment links,
//! following issues on someone else's behalf, and the "Activity" list of My issues.
//!
//! - **Resolve** (ISS-29). A top-level comment carries `resolved_at`, `resolved_by` and,
//!   optionally, `resolving_comment_id`: the reply that settled it, shown as the answer. Anyone
//!   who can see the thread resolves or reopens it with an update that sends only `resolved_at`
//!   (any value resolves, null reopens; the server stamps the time) and `resolving_comment_id`
//!   (a reply in this thread). A new reply reopens a resolved thread.
//! - **Inline comments** (ISS-33). A top-level comment on an issue may carry `anchor_quote` (the
//!   highlighted text, which must appear in the description when posted) and `anchor_offset`
//!   (where it started, in UTF-16 units). Clients find the span again after edits; the anchor
//!   never changes after posting.
//! - **Custom emoji** (ISS-32). `custom_emoji` rows: a `name` (`:name:` in text and reactions)
//!   and a PNG, JPEG or GIF uploaded through `/api/files`. The file's own bytes decide the type
//!   (`files::sniff_image`), not the type the upload claimed. Admins add, rename and remove them;
//!   the person who added one may remove it too. A `:name:` reaction must name one.
//! - **Comment links** (ISS-26). `GET /comment/<id>` hands over to `tangent://comment/<id>`.
//! - **Following for others** (ISS-41). Anyone may add or remove a follower of an issue, but
//!   only someone who can see the issue can follow it.
//! - **My activity** (ISS-43). `GET /api/me/activity` lists the issues the caller most recently
//!   changed, commented on, reacted to or attached something to, newest first, from the op log.

use crate::store::{Ctx, Mutation, MutationError, fail, read_row, record};
use crate::schema;
use crate::targets::Target;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;
use std::sync::Arc;

/// Custom emoji images: at most this many bytes.
pub const MAX_EMOJI_BYTES: i64 = 512 * 1024;
/// The image types a custom emoji may be.
pub const EMOJI_TYPES: &[&str] = &["image/png", "image/jpeg", "image/gif"];

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

fn s<'a>(data: &'a Map<String, Json>, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Json::as_str)
}

fn is_admin(tx: &Connection, user: &str) -> rusqlite::Result<bool> {
    Ok(crate::auth::role_of(tx, user)?.as_deref().is_some_and(crate::access::is_admin_role))
}

/// Indexes the activity list needs (`Store::open`).
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("CREATE INDEX IF NOT EXISTS ops_actor ON ops(actor_id, seq);")
}

// ---- comments ----------------------------------------------------------------------------

const RESOLUTION: &[&str] = &["resolved_at", "resolving_comment_id"];
const ANCHOR: &[&str] = &["anchor_quote", "anchor_offset"];

/// An update that only resolves or reopens a thread (anyone who sees it may send one).
pub(crate) fn is_resolution(data: &Map<String, Json>) -> bool {
    !data.is_empty() && data.keys().all(|k| RESOLUTION.contains(&k.as_str()))
}

/// A new comment: not resolved yet; an anchor only on a top-level comment on an issue, quoting
/// the description; a reply reopens a resolved thread.
pub(crate) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if RESOLUTION.iter().any(|k| data.get(*k).is_some_and(|v| !v.is_null())) {
        return fail(m, "a new comment cannot be resolved; resolve its thread afterwards");
    }
    if ANCHOR.iter().any(|k| data.get(*k).is_some_and(|v| !v.is_null())) {
        check_anchor(tx, m, data)?;
    }
    if let Some(parent) = s(data, "parent_id").map(str::to_string) {
        let resolved: Option<Option<String>> = tx.query_row("SELECT resolved_at FROM comments WHERE id = ?1", [&parent], |r| r.get(0)).optional().map_err(db(m))?;
        if resolved.flatten().is_some() {
            tx.execute("UPDATE comments SET resolved_at = NULL, resolved_by = NULL, resolved_by_agent_id = NULL, resolving_comment_id = NULL, thread_summary = NULL WHERE id = ?1", [&parent]).map_err(db(m))?;
            record(tx, ctx, &schema::COMMENTS, &parent, m.mutation_id.as_deref()).map_err(db(m))?;
        }
    }
    Ok(())
}

fn check_anchor(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    // An issue's description, or a page's body (documents.rs).
    let (sql, id, what) = match (s(data, "issue_id"), s(data, "document_id")) {
        (Some(i), _) => ("SELECT description FROM issues WHERE id = ?1", i.to_string(), "the issue's description"),
        (None, Some(d)) => ("SELECT body FROM documents WHERE id = ?1", d.to_string(), "the page"),
        _ => return fail(m, "only comments on an issue or a page can be anchored to its text"),
    };
    if s(data, "parent_id").is_some() {
        return fail(m, "only a thread's first comment can be anchored to the description");
    }
    let quote = s(data, "anchor_quote").unwrap_or_default().to_string();
    if quote.trim().is_empty() {
        return fail(m, "an inline comment needs the quoted text (anchor_quote)");
    }
    if quote.chars().count() > 2000 {
        return fail(m, "the quoted text can be at most 2000 characters");
    }
    let offset = match data.get("anchor_offset") {
        None | Some(Json::Null) => 0,
        Some(v) => match v.as_i64() {
            Some(n) if n >= 0 => n,
            _ => return fail(m, "anchor_offset must be a whole number from 0"),
        },
    };
    let description: Option<String> = tx.query_row(sql, [&id], |r| r.get(0)).optional().map_err(db(m))?;
    if !description.unwrap_or_default().contains(&quote) {
        return fail(m, format!("the quoted text is not in {what}"));
    }
    data.insert("anchor_offset".into(), json!(offset));
    Ok(())
}

/// Resolve (`resolved_at` set) or reopen (`resolved_at` null) a thread, optionally naming the
/// reply that settled it. Never marks the comment edited.
pub(crate) fn before_resolve(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if before["parent_id"].is_string() {
        return fail(m, "only a thread's first comment can be resolved");
    }
    let reopening = data.get("resolved_at").is_some_and(Json::is_null);
    let resolving = data.get("resolved_at").is_some_and(|v| !v.is_null());
    let answer = data.get("resolving_comment_id").cloned();
    if reopening {
        if answer.as_ref().is_some_and(|v| !v.is_null()) {
            return fail(m, "a reopened thread has no answer");
        }
        data.insert("resolved_by".into(), Json::Null);
        data.insert("resolved_by_agent_id".into(), Json::Null);
        data.insert("resolving_comment_id".into(), Json::Null);
        data.insert("thread_summary".into(), Json::Null);
        return Ok(());
    }
    if !resolving && before["resolved_at"].is_null() && answer.as_ref().is_some_and(|v| !v.is_null()) {
        return fail(m, "resolve the thread to mark a reply as its answer");
    }
    if let Some(Json::String(reply)) = &answer {
        let parent: Option<Option<String>> = tx.query_row("SELECT parent_id FROM comments WHERE id = ?1", [reply], |r| r.get(0)).optional().map_err(db(m))?;
        if parent.flatten().as_deref() != Some(m.id.as_str()) {
            return fail(m, "the answer must be a reply in this thread");
        }
    }
    if resolving {
        data.insert("resolved_at".into(), json!(ctx.ts));
        data.insert("resolved_by".into(), json!(ctx.actor_id));
        data.insert("resolved_by_agent_id".into(), json!(ctx.agent_id()));
        // ISS-30: the team asks for a recap of resolved threads (thread_summaries.rs).
        data.insert("thread_summary".into(), crate::thread_summaries::on_resolve(tx, before).map_err(db(m))?);
    }
    Ok(())
}

/// An author's edit: the body only. Resolution goes on its own; the anchor never moves.
pub(crate) fn check_author_edit(m: &Mutation, before: &Json, data: &Map<String, Json>) -> Result<(), MutationError> {
    if RESOLUTION.iter().any(|k| data.contains_key(*k)) {
        return fail(m, "resolve or reopen a thread on its own, without other changes");
    }
    if ANCHOR.iter().any(|k| data.contains_key(*k) && data[*k] != before[*k]) {
        return fail(m, "an inline comment's anchor cannot change");
    }
    Ok(())
}

// ---- following -----------------------------------------------------------------------------

/// Someone added as a follower must be able to see the issue.
pub(crate) fn check_subscriber(tx: &Transaction<'_>, m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    let (Some(user), Some(issue)) = (s(data, "user_id"), s(data, "issue_id")) else { return Ok(()) };
    if !crate::targets::user_sees(tx, user, &Target::Issue(issue.to_string())).map_err(db(m))? {
        return fail(m, "that person cannot see this issue, so they cannot follow it");
    }
    Ok(())
}

// ---- custom emoji --------------------------------------------------------------------------

/// `:Party_Parrot:` or `party_parrot` → `party_parrot`; None when it is not a usable name.
pub fn emoji_name(raw: &str) -> Option<String> {
    let n = raw.trim().trim_matches(':').to_lowercase();
    let ok = (2..=32).contains(&n.chars().count()) && n.chars().all(|c| c.is_ascii_alphanumeric() || "_+-".contains(c));
    ok.then_some(n)
}

/// A `:name:` reaction names one of the workspace's emoji.
pub(crate) fn check_reaction_emoji(tx: &Transaction<'_>, m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    let emoji = s(data, "emoji").unwrap_or_default();
    if !emoji.starts_with(':') {
        return Ok(());
    }
    let n: i64 = tx.query_row("SELECT COUNT(*) FROM custom_emoji WHERE ':' || name || ':' = ?1", [emoji], |r| r.get(0)).map_err(db(m))?;
    if n == 0 {
        return fail(m, format!("there is no custom emoji {emoji} in this workspace"));
    }
    Ok(())
}

pub(crate) fn before_create_emoji(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if !ctx.actor_id.is_empty() && !is_admin(tx, ctx.actor_id).map_err(db(m))? {
        return fail(m, "only workspace admins can add custom emoji");
    }
    set_name(tx, m, data, None)?;
    let file_id = s(data, "file_id").unwrap_or_default().to_string();
    let file: Option<(Option<String>, i64, Option<String>)> = tx
        .query_row("SELECT image_type, size, uploader_id FROM files WHERE id = ?1", [&file_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .map_err(db(m))?;
    let Some((kind, size, uploader)) = file else { return fail(m, "file does not exist; upload it to /api/files first") };
    // An emoji makes its image fetchable by everyone (`compat/uploads.rs::may_fetch`), so it can
    // only be a file the caller uploaded, or one already public as another emoji's image; never
    // someone else's upload or an attachment from a private team.
    let public: bool = tx.query_row("SELECT COUNT(*) > 0 FROM custom_emoji WHERE file_id = ?1", [&file_id], |r| r.get(0)).map_err(db(m))?;
    if !ctx.actor_id.is_empty() && uploader.as_deref() != Some(ctx.actor_id) && !public {
        return fail(m, "file does not exist; upload the image for a custom emoji yourself");
    }
    if !kind.as_deref().is_some_and(|k| EMOJI_TYPES.contains(&k)) {
        return fail(m, "a custom emoji must be a PNG, JPEG or GIF image");
    }
    if size > MAX_EMOJI_BYTES {
        return fail(m, format!("a custom emoji can be at most {} KB", MAX_EMOJI_BYTES / 1024));
    }
    data.insert("url".into(), json!(crate::files::url(&file_id)));
    data.insert("creator_id".into(), json!(ctx.actor_id));
    data.insert("created_at".into(), json!(ctx.ts));
    Ok(())
}

pub(crate) fn before_update_emoji(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if !ctx.actor_id.is_empty() && !is_admin(tx, ctx.actor_id).map_err(db(m))? {
        return fail(m, "only workspace admins can rename custom emoji");
    }
    if data.contains_key("file_id") {
        return fail(m, "a custom emoji's image cannot change; add a new one");
    }
    if data.contains_key("name") {
        set_name(tx, m, data, Some(&m.id))?;
    }
    Ok(())
}

pub(crate) fn before_delete_emoji(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, before: &Json) -> Result<(), MutationError> {
    if ctx.actor_id.is_empty() || before["creator_id"].as_str() == Some(ctx.actor_id) || is_admin(tx, ctx.actor_id).map_err(db(m))? {
        return Ok(());
    }
    fail(m, "only workspace admins can remove custom emoji")
}

fn set_name(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, me: Option<&str>) -> Result<(), MutationError> {
    let Some(name) = emoji_name(s(data, "name").unwrap_or_default()) else {
        return fail(m, "an emoji name is 2-32 letters, digits, _, + or -");
    };
    let taken: i64 = tx
        .query_row("SELECT COUNT(*) FROM custom_emoji WHERE name = ?1 AND id != ?2", params![name, me.unwrap_or("")], |r| r.get(0))
        .map_err(db(m))?;
    if taken > 0 {
        return fail(m, format!("there is already an emoji called :{name}:"));
    }
    data.insert("name".into(), json!(name));
    Ok(())
}

// ---- routes --------------------------------------------------------------------------------

pub fn router(store: Arc<crate::Store>) -> Router {
    Router::new().route("/comment/{id}", get(comment_link)).route("/api/me/activity", get(activity)).with_state(store)
}

/// `GET /comment/<id>` → `tangent://comment/<id>`: a comment's shareable address. Like the
/// new-issue links (links.rs) it reveals nothing itself: the app opens the comment only when the
/// reader's replica has it.
async fn comment_link(headers: HeaderMap, Path(id): Path<String>) -> Response {
    let id: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(64).collect();
    // Straight to the app, or a hand-off page when this browser chose that (PREF-10, links.rs).
    crate::links::redirect_to(&headers, &format!("tangent://comment/{id}"), "Open this comment in Tangent")
}

/// `GET /api/me/activity?limit=N` (default 50, at most 200): `{"issues": [{"issue_id", "at"}]}`.
async fn activity(State(store): State<Arc<crate::Store>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    let me = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let limit = q.get("limit").and_then(|l| l.parse::<usize>().ok()).unwrap_or(50).clamp(1, 200);
    match store.with_conn(|c| recent_issues(c, &me, limit)) {
        Ok(list) => crate::auth::reply(StatusCode::OK, json!({ "issues": list.into_iter().map(|(i, at)| json!({"issue_id": i, "at": at})).collect::<Vec<_>>() })),
        Err(e) => crate::auth::internal(e),
    }
}

/// The issues `user` most recently acted on that they can still see, newest first.
pub fn recent_issues(conn: &Connection, user: &str, limit: usize) -> rusqlite::Result<Vec<(String, String)>> {
    let access = crate::access::Access::for_user(conn, user)?;
    let mut stmt = conn.prepare(
        "SELECT entity, entity_id, data, created_at FROM ops WHERE actor_id = ?1 AND audience IS NULL AND data IS NOT NULL
           AND entity IN ('issues', 'comments', 'reactions', 'attachments', 'issue_relations', 'issue_subscriptions')
         ORDER BY seq DESC LIMIT 5000",
    )?;
    let rows: Vec<(String, String, String, String)> = stmt.query_map([user], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?;
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for (entity, id, data, at) in rows {
        let row: Json = serde_json::from_str(&data).unwrap_or(Json::Null);
        let issue = match entity.as_str() {
            "issues" => Some(id),
            "reactions" if row["issue_id"].is_null() => match row["comment_id"].as_str() {
                Some(c) => conn.query_row("SELECT issue_id FROM comments WHERE id = ?1", [c], |r| r.get::<_, Option<String>>(0)).optional()?.flatten(),
                None => None,
            },
            _ => row["issue_id"].as_str().map(str::to_string),
        };
        let Some(issue) = issue else { continue };
        if !seen.insert(issue.clone()) {
            continue;
        }
        let Some(r) = read_row(conn, &schema::ISSUES, &issue)? else { continue };
        if !access.sees_row(conn, "issues", &r)? {
            continue;
        }
        out.push((issue, at));
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}
