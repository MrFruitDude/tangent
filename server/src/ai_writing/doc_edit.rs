//! AI document editing (DOC-10): ask the agent to revise a page, or a selected passage, and
//! see its edits marked in the margin until someone keeps or undoes them.
//!
//! - `POST /api/documents/{id}/agent-edit {instruction, selection?, base_revision?}`. The page
//!   (as of `base_revision`, default the latest) and the instruction go to the model as the
//!   person asking (feature `doc_edit`). With a `selection` (`{start, length}` in UTF-16, the
//!   editors' offsets, or `{text}` found once in the page) the model rewrites only that passage
//!   and the rest of the page stays as it is.
//! - The revision is written like any page edit, as that person (`Store::mutate_by_agent`: their
//!   access applies), based on `base_revision`: the server's three-way merge (`doc_collab`) keeps
//!   whatever co-editors typed meanwhile, and every open editor gets it live. In that same write
//!   its revision is recorded as the agent's (`document_revisions.actor_kind = 'agent'`, actor
//!   [`AGENT_USER`]), so version history and authorship name the agent from the start. The edit
//!   is the revision carrying its own client id, never "the page's latest revision", so a
//!   co-editor's revision landing right after it is never taken for the agent's.
//! - Each edit is kept (`document_agent_edits`, server only) as pending. `GET …/agent-edits`
//!   lists a page's pending edits with the ranges of the current text each one wrote (UTF-16,
//!   from the page's revisions), which the editors mark in the margin. Accept keeps the text
//!   and clears the marks; reject takes the edit out again with a three-way merge, so anything
//!   written after it stays. People who may edit the page decide.

use super::ask;
use crate::auth::{error, internal};
use crate::compat::CompatState;
use crate::store::{Mutation, read_row};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};

pub const FEATURE: &str = "doc_edit";
/// The system user agent revisions are recorded under.
pub const AGENT_USER: &str = "tangent-agent";
const MAX_INSTRUCTION: usize = 2_000;
const MAX_PAGE: usize = 60_000;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS document_agent_edits (
           id TEXT PRIMARY KEY,
           document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
           requested_by TEXT,
           instruction TEXT NOT NULL,
           selection TEXT,
           base_revision INTEGER NOT NULL,
           applied_revision INTEGER NOT NULL,
           before_body TEXT NOT NULL,
           after_body TEXT NOT NULL,
           status TEXT NOT NULL DEFAULT 'pending',
           model TEXT,
           created_at TEXT NOT NULL,
           decided_by TEXT,
           decided_at TEXT
         );
         CREATE INDEX IF NOT EXISTS document_agent_edits_doc ON document_agent_edits(document_id, status);",
    )
}

const SYSTEM_PAGE: &str = "You edit pages in Tangent, an issue tracker with Markdown documents. Apply the person's \
instruction to the page and answer with the whole revised page in Markdown, nothing else: no preamble, no notes, no \
code fence around it. Keep everything the instruction doesn't ask you to change exactly as it is, including headings, \
links, images and mentions.";

const SYSTEM_PASSAGE: &str = "You edit pages in Tangent, an issue tracker with Markdown documents. The person selected a \
passage of the page and asks you to revise it. Answer with only the revised passage in Markdown, nothing else: no \
preamble, no notes, no code fence around it, and nothing from the page outside the passage. Keep links, images and \
mentions inside the passage unless the instruction says otherwise.";

fn utf16_to_byte(s: &str, u: usize) -> Option<usize> {
    let mut n = 0;
    for (i, c) in s.char_indices() {
        if n == u {
            return Some(i);
        }
        n += c.len_utf16();
        if n > u {
            return None;
        }
    }
    (n == u).then_some(s.len())
}

/// The passage a selection names, as a byte range of `body`.
pub fn selection_range(body: &str, sel: &Json) -> Result<Option<(usize, usize)>, String> {
    if sel.is_null() {
        return Ok(None);
    }
    if let Some(text) = sel["text"].as_str() {
        if text.trim().is_empty() {
            return Err("the selection is empty".into());
        }
        let mut found = body.match_indices(text);
        let first = found.next().ok_or("the selected text isn't on the page any more")?;
        if found.next().is_some() {
            return Err("the selected text appears more than once; send its start and length".into());
        }
        return Ok(Some((first.0, first.0 + text.len())));
    }
    let (Some(start), Some(len)) = (sel["start"].as_u64(), sel["length"].as_u64()) else {
        return Err("selection is {start, length} or {text}".into());
    };
    let a = utf16_to_byte(body, start as usize).ok_or("the selection is outside the page")?;
    let b = utf16_to_byte(body, (start + len) as usize).ok_or("the selection is outside the page")?;
    if a >= b {
        return Err("the selection is empty".into());
    }
    Ok(Some((a, b)))
}

fn body_at(c: &Connection, doc: &str, revision: i64) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT body FROM document_revisions WHERE document_id = ?1 AND revision <= ?2 ORDER BY revision DESC LIMIT 1", params![doc, revision], |r| r.get(0)).optional()
}

/// Which revision wrote each character of the current body (restores bring back what they
/// restored), as `(revision, utf16 start, utf16 length)` runs.
pub fn revision_spans(c: &Connection, doc: &str) -> rusqlite::Result<Vec<(i64, usize, usize)>> {
    let raw: Vec<(i64, String, Option<i64>)> =
        c.prepare("SELECT revision, body, restored_from FROM document_revisions WHERE document_id = ?1 ORDER BY revision")?.query_map([doc], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Result<_, _>>()?;
    let mut by_rev: std::collections::HashMap<i64, (Vec<char>, Vec<i64>)> = Default::default();
    let mut prev: (Vec<char>, Vec<i64>) = (vec![], vec![]);
    for (rev, body, restored) in &raw {
        let chars: Vec<char> = body.chars().collect();
        let (from_chars, from_attr) = restored.and_then(|f| by_rev.get(&f)).cloned().unwrap_or_else(|| prev.clone());
        let mut attr = Vec::with_capacity(chars.len());
        let mut ai = 0;
        let end = crate::doc_collab::Hunk { a0: from_chars.len(), a1: from_chars.len(), b0: chars.len(), b1: chars.len() };
        for h in crate::doc_collab::diff(&from_chars, &chars).iter().chain(std::iter::once(&end)) {
            while attr.len() < h.b0 {
                attr.push(from_attr.get(ai).copied().unwrap_or(*rev));
                ai += 1;
            }
            for _ in h.b0..h.b1 {
                attr.push(*rev);
            }
            ai = h.a1;
        }
        by_rev.insert(*rev, (chars.clone(), attr.clone()));
        prev = (chars, attr);
    }
    let mut out: Vec<(i64, usize, usize)> = vec![];
    let mut off = 0;
    for (ch, r) in prev.0.iter().zip(prev.1) {
        let l = ch.len_utf16();
        match out.last_mut() {
            Some(s) if s.0 == r => s.2 += l,
            _ => out.push((r, off, l)),
        }
        off += l;
    }
    Ok(out)
}

fn edit_json(c: &Connection, doc: &str, row: &rusqlite::Row<'_>) -> rusqlite::Result<Json> {
    let applied: i64 = row.get("applied_revision")?;
    let before: String = row.get("before_body")?;
    let after: String = row.get("after_body")?;
    let (b, a): (Vec<char>, Vec<char>) = (before.chars().collect(), after.chars().collect());
    let hunks = crate::doc_collab::diff(&b, &a);
    let (added, removed) = hunks.iter().fold((0, 0), |(x, y), h| (x + h.b1 - h.b0, y + h.a1 - h.a0));
    let ranges: Vec<Json> = revision_spans(c, doc)?.into_iter().filter(|s| s.0 == applied).map(|s| json!({ "start": s.1, "length": s.2 })).collect();
    let sel: Option<String> = row.get("selection")?;
    Ok(json!({
        "id": row.get::<_, String>("id")?,
        "document_id": doc,
        "requested_by": row.get::<_, Option<String>>("requested_by")?,
        "instruction": row.get::<_, String>("instruction")?,
        "selection": sel.and_then(|s| serde_json::from_str::<Json>(&s).ok()),
        "base_revision": row.get::<_, i64>("base_revision")?,
        "revision": applied,
        "status": row.get::<_, String>("status")?,
        "model": row.get::<_, Option<String>>("model")?,
        "created_at": row.get::<_, String>("created_at")?,
        "decided_by": row.get::<_, Option<String>>("decided_by")?,
        "decided_at": row.get::<_, Option<String>>("decided_at")?,
        "added": added,
        "removed": removed,
        "ranges": ranges,
    }))
}

fn edits(c: &Connection, doc: &str, only: Option<&str>) -> rusqlite::Result<Vec<Json>> {
    let mut st = c.prepare("SELECT * FROM document_agent_edits WHERE document_id = ?1 AND (?2 IS NULL OR id = ?2) AND (?2 IS NOT NULL OR status = 'pending') ORDER BY created_at, rowid")?;
    let mut rows = st.query(params![doc, only])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        out.push(edit_json(c, doc, r)?);
    }
    Ok(out)
}

/// (sees, edits) for `user` on page `doc`; None when there is no such page.
fn rights(c: &Connection, user: &str, doc: &str) -> rusqlite::Result<Option<(bool, bool, Json)>> {
    let Some(row) = read_row(c, &crate::documents::DOCUMENTS, doc)? else { return Ok(None) };
    let (sees, edits) = crate::documents::rights(c, user, &row)?;
    Ok(sees.then_some((sees, edits, row)))
}

fn body_json(bytes: &Bytes) -> Result<Json, Response> {
    let b: Json = if bytes.is_empty() { json!({}) } else { serde_json::from_slice(bytes).unwrap_or(Json::Null) };
    if b.is_object() { Ok(b) } else { Err(error(StatusCode::BAD_REQUEST, "body must be a JSON object")) }
}

fn mutation(id: &str, data: Map<String, Json>) -> Mutation {
    Mutation { mutation_id: None, entity: "documents".into(), id: id.into(), kind: "update".into(), data }
}

/// The page's team, for usage.
fn team_of(row: &Json) -> Option<String> {
    row["team_id"].as_str().map(str::to_string)
}

pub async fn edit_route(State(state): State<CompatState>, Path(doc): Path<String>, headers: HeaderMap, bytes: Bytes) -> Response {
    let store = &state.store;
    let user = match crate::auth::signed_in(store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b = match body_json(&bytes) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let instruction = b["instruction"].as_str().map(str::trim).unwrap_or_default().to_string();
    if instruction.is_empty() {
        return error(StatusCode::BAD_REQUEST, "say what the agent should change");
    }
    if instruction.chars().count() > MAX_INSTRUCTION {
        return error(StatusCode::BAD_REQUEST, format!("keep the instruction under {MAX_INSTRUCTION} characters"));
    }
    let (row, base, base_body) = match store.with_conn(|c| -> rusqlite::Result<Result<(Json, i64, String), Response>> {
        let Some((_, may_edit, row)) = rights(c, &user, &doc)? else { return Ok(Err(error(StatusCode::NOT_FOUND, "no such page"))) };
        if !may_edit {
            return Ok(Err(error(StatusCode::FORBIDDEN, "you can't edit this page")));
        }
        let current = row["revision"].as_i64().unwrap_or(0);
        let base = b["base_revision"].as_i64().unwrap_or(current);
        if base < 0 || base > current {
            return Ok(Err(error(StatusCode::BAD_REQUEST, format!("base_revision {base} is not a revision of this page (it is at {current})"))));
        }
        let body = if base == current { row["body"].as_str().unwrap_or_default().to_string() } else { body_at(c, &doc, base)?.unwrap_or_default() };
        Ok(Ok((row, base, body)))
    }) {
        Ok(Ok(x)) => x,
        Ok(Err(r)) => return r,
        Err(e) => return internal(e),
    };
    if base_body.chars().count() > MAX_PAGE {
        return error(StatusCode::BAD_REQUEST, "this page is too long for the agent to revise in one go; select a passage");
    }
    let range = match selection_range(&base_body, &b["selection"]) {
        Ok(r) => r,
        Err(m) => return error(StatusCode::BAD_REQUEST, m),
    };
    let title = row["title"].as_str().unwrap_or_default();
    let n = crate::agent::neutralize;
    let (system, prompt) = match range {
        None => (SYSTEM_PAGE, format!("Page title: {}\n\nThe page:\n<<<\n{}\n>>>\n\nInstruction: {}", n(title), n(&base_body), n(&instruction))),
        Some((a, z)) => (
            SYSTEM_PASSAGE,
            format!("Page title: {}\n\nThe whole page, for context:\n<<<\n{}\n>>>\n\nThe selected passage:\n<<<\n{}\n>>>\n\nInstruction: {}", n(title), n(&base_body), n(&base_body[a..z]), n(&instruction)),
        ),
    };
    let answer = match ask(store, &user, team_of(&row), FEATURE, system.into(), prompt).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let revised = match range {
        // The page keeps its own last line break.
        None if base_body.ends_with('\n') && !answer.text.ends_with('\n') => format!("{}\n", answer.text),
        None => answer.text.clone(),
        Some((a, z)) => {
            // Keep the passage's own surrounding whitespace.
            let old = &base_body[a..z];
            let lead = &old[..old.len() - old.trim_start().len()];
            let trail = &old[old.trim_end().len()..];
            format!("{}{lead}{}{trail}{}", &base_body[..a], answer.text.trim(), &base_body[z..])
        }
    };
    if revised == base_body {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "The agent didn't change anything. Try saying it differently.");
    }
    if let Err(e) = store.ensure_system_user(AGENT_USER, "Tangent Agent", "#7C6EE6") {
        return internal(e);
    }
    let mut data = Map::new();
    data.insert("body".into(), json!(revised));
    data.insert("base_revision".into(), json!(base));
    // The person's write (their access applies), whose revision is the agent's in the same
    // transaction. Its own client id finds exactly that revision afterwards, whatever a
    // co-editor writes in between.
    let client = format!("agent-edit-{}", uuid::Uuid::new_v4().simple());
    if let Err(e) = store.mutate_by_agent(&user, Some(&client), AGENT_USER, &[mutation(&doc, data)]) {
        return error(StatusCode::CONFLICT, e.message);
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = crate::time::format_ts(store.now_ms());
    let sel = range.map(|(a, z)| json!({ "start": base_body[..a].encode_utf16().count(), "length": base_body[a..z].encode_utf16().count() }));
    let out = store.with_conn(|c| -> rusqlite::Result<Option<Json>> {
        // None: the merge left the page as it was (the change was already there).
        let Some((rev, after)) = c
            .query_row("SELECT revision, body FROM document_revisions WHERE document_id = ?1 AND client_id = ?2", params![doc, client], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .optional()?
        else {
            return Ok(None);
        };
        let before = body_at(c, &doc, rev - 1)?.unwrap_or_default();
        if before == after {
            return Ok(None);
        }
        c.execute(
            "INSERT INTO document_agent_edits (id, document_id, requested_by, instruction, selection, base_revision, applied_revision, before_body, after_body, status, model, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', ?10, ?11)",
            params![id, doc, user, instruction, sel.map(|s| s.to_string()), base, rev, before, after, answer.model, now],
        )?;
        Ok(edits(c, &doc, Some(&id))?.into_iter().next())
    });
    match out {
        Ok(Some(e)) => (StatusCode::OK, axum::Json(json!({ "edit": e }))).into_response(),
        Ok(None) => error(StatusCode::UNPROCESSABLE_ENTITY, "The agent's change was already on the page."),
        Err(e) => internal(e),
    }
}

pub async fn list_route(State(state): State<CompatState>, Path(doc): Path<String>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&state.store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match state.store.with_conn(|c| -> rusqlite::Result<Option<Vec<Json>>> {
        if rights(c, &user, &doc)?.is_none() {
            return Ok(None);
        }
        Ok(Some(edits(c, &doc, None)?))
    }) {
        Ok(Some(e)) => (StatusCode::OK, axum::Json(json!({ "edits": e }))).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "no such page"),
        Err(e) => internal(e),
    }
}

pub async fn decide_route(State(state): State<CompatState>, Path((doc, edit, decision)): Path<(String, String, String)>, headers: HeaderMap) -> Response {
    let store = &state.store;
    let user = match crate::auth::signed_in(store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if decision != "accept" && decision != "reject" {
        return error(StatusCode::NOT_FOUND, "use accept or reject");
    }
    let found = store.with_conn(|c| -> rusqlite::Result<Result<(String, String, String, i64), Response>> {
        let Some((_, may_edit, row)) = rights(c, &user, &doc)? else { return Ok(Err(error(StatusCode::NOT_FOUND, "no such page"))) };
        let e: Option<(String, String, String)> =
            c.query_row("SELECT status, before_body, after_body FROM document_agent_edits WHERE id = ?1 AND document_id = ?2", params![edit, doc], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?;
        let Some((status, before, after)) = e else { return Ok(Err(error(StatusCode::NOT_FOUND, "no such edit"))) };
        if !may_edit {
            return Ok(Err(error(StatusCode::FORBIDDEN, "you can't edit this page")));
        }
        if status != "pending" {
            return Ok(Err(error(StatusCode::CONFLICT, format!("this edit was already {status}"))));
        }
        Ok(Ok((before, after, row["body"].as_str().unwrap_or_default().to_string(), row["revision"].as_i64().unwrap_or(0))))
    });
    let (before, after, current, rev) = match found {
        Ok(Ok(x)) => x,
        Ok(Err(r)) => return r,
        Err(e) => return internal(e),
    };
    if decision == "reject" {
        // Take the agent's change out of the current text; later writing stays.
        let undone = crate::doc_collab::merge3(&after, &current, &before);
        if undone != current {
            let mut data = Map::new();
            data.insert("body".into(), json!(undone));
            data.insert("base_revision".into(), json!(rev));
            if let Err(e) = store.mutate(&user, Some(&format!("agent-edit-{}", uuid::Uuid::new_v4().simple())), &[mutation(&doc, data)]) {
                return error(StatusCode::CONFLICT, e.message);
            }
        }
    }
    let status = if decision == "accept" { "accepted" } else { "rejected" };
    let now = crate::time::format_ts(store.now_ms());
    match store.with_conn(|c| -> rusqlite::Result<Option<Json>> {
        c.execute("UPDATE document_agent_edits SET status = ?2, decided_by = ?3, decided_at = ?4 WHERE id = ?1", params![edit, status, user, now])?;
        Ok(edits(c, &doc, Some(&edit))?.into_iter().next())
    }) {
        Ok(Some(e)) => (StatusCode::OK, axum::Json(json!({ "edit": e }))).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "no such edit"),
        Err(e) => internal(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selections_name_a_passage() {
        let body = "Héllo wörld\nSecond line";
        assert_eq!(selection_range(body, &json!({"start": 6, "length": 5})).unwrap().map(|(a, b)| &body[a..b]), Some("wörld"));
        assert_eq!(selection_range(body, &json!({"text": "Second"})).unwrap().map(|(a, b)| &body[a..b]), Some("Second"));
        assert!(selection_range(body, &json!({"text": "l"})).is_err(), "more than once");
        assert!(selection_range(body, &json!({"start": 30, "length": 2})).is_err());
        assert_eq!(selection_range(body, &Json::Null).unwrap(), None);
    }
}
