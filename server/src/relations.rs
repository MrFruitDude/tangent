//! Rules that keep issue relations and the sub-issue tree in step with what people write and
//! do. A child module of `store` (declared there), so it shares the store's helpers.
//!
//! - **References become related links.** A description or comment that newly mentions another
//!   issue (`TNG-12`, a former team key, `tangent://issue/<id or identifier>` or an issue URL
//!   ending in `/issue/TNG-12`) records a `related` relation between the two issues, unless they
//!   are already related in any way or one is the other's parent (PROP-31 writes mentions of
//!   new sub-issues into the parent's text). Only references the edit adds count, so a link someone
//!   removed does not come back on the next unrelated edit. A reference links only when that
//!   issue exists in the team whose current or former key it uses, so `ES-6 compliance` stays
//!   text when there is no ES-6. References inside code or inside other URLs (`https://…/ES-6`,
//!   a Markdown link's address) do not count, and nobody links to an issue they cannot see.
//! - **Resolved blockers.** When an issue reaches a completed or canceled status, each `blocks`
//!   relation it starts becomes `related` (or goes away when the pair is already related).
//! - **Parent and child status sync** (team settings, both off by default, read from the parent's
//!   team): `auto_close_parent` closes a parent once all its sub-issues are closed (completed when
//!   any of them was completed, else canceled); `auto_close_children` closes a parent's open
//!   sub-issues when it closes, into the same category. Both cascade through the tree.
//! - **Inherited properties.** A new sub-issue that does not say otherwise takes its parent's
//!   priority and project, its cycle when the cycle is in the same team and not finished, and its
//!   assignee when the parent is assigned to the person creating it. Labels are never copied.

use super::{Ctx, Mutation, MutationError, apply_state_timestamps, delete_cascading, friendly_db_error, record, str_field};
use crate::schema::{self, Entity};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::collections::HashSet;

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

// MARK: references

/// One issue reference found in Markdown.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum IssueRef {
    /// `TNG-12` (key upper-cased).
    Identifier(String, i64),
    /// `tangent://issue/<id>`.
    Id(String),
}

/// The link scheme for issues inside Markdown: `tangent://issue/<id or identifier>`.
pub const ISSUE_LINK_PREFIX: &str = "tangent://issue/";

/// Issue references in Markdown, in order of first appearance, outside code (fenced blocks
/// and inline code spans) and outside URLs other than issue links. An identifier is an
/// upper-case team key of 1-7 letters or digits, a dash and a number, standing on its own (not
/// inside a longer word).
pub fn issue_refs(markdown: &str) -> Vec<IssueRef> {
    let mut out: Vec<IssueRef> = vec![];
    let mut fenced = false;
    for line in markdown.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        for piece in line.split('`').step_by(2) {
            scan_links(piece, &mut out);
            let text = scan_urls(piece, &mut out);
            scan_identifiers(&text, &mut out);
        }
    }
    out
}

fn push(out: &mut Vec<IssueRef>, r: IssueRef) {
    if !out.contains(&r) {
        out.push(r);
    }
}

fn scan_links(text: &str, out: &mut Vec<IssueRef>) {
    let mut from = 0;
    while let Some(pos) = text[from..].find(ISSUE_LINK_PREFIX) {
        let start = from + pos + ISSUE_LINK_PREFIX.len();
        let target: String = text[start..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
        from = start + target.len();
        if target.is_empty() || target.len() > 64 {
            continue;
        }
        match crate::lookup::parse_identifier(&target) {
            Some((key, n)) => push(out, IssueRef::Identifier(key, n)),
            None => push(out, IssueRef::Id(target)),
        }
    }
}

/// Takes URLs out of `text` before identifiers are looked for: a bare address (`https://…`,
/// `www.…`), an autolink (`<https://…>`) or a Markdown link's address (`[text](…)`, whose text
/// still counts). An address is not a mention, so `https://standards.example/ES-6` links
/// nothing. Issue URLs ending in `/issue/TNG-12` are the exception: they are recorded here.
/// Returns `text` with each URL blanked out (same length, so nothing else moves).
fn scan_urls(text: &str, out: &mut Vec<IssueRef>) -> String {
    let b = text.as_bytes();
    let mut masked = b.to_vec();
    let ends_url = |c: u8| c.is_ascii_whitespace() || matches!(c, b'<' | b'>' | b'"' | b'\'' | b'`');
    let mut i = 0;
    while i < b.len() {
        if !text.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let rest = &text[i..];
        let boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'.' || b[i - 1] == b'_');
        let start = if rest.starts_with("](") {
            Some(i + 2)
        } else if boundary && (rest.starts_with("www.") || url_scheme_len(rest).is_some()) {
            Some(i)
        } else {
            None
        };
        let Some(from) = start else {
            i += 1;
            continue;
        };
        let mut end = from;
        let mut depth = 0i32;
        while end < b.len() && !ends_url(b[end]) {
            match b[end] {
                b'(' => depth += 1,
                b')' if depth == 0 => break,
                b')' => depth -= 1,
                _ => {}
            }
            end += 1;
        }
        let url = &text[from..end];
        if !url.starts_with(ISSUE_LINK_PREFIX)
            && let Some((_, tail)) = url.rsplit_once("/issue/")
        {
            let target: String = tail.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
            if let Some((key, n)) = crate::lookup::parse_identifier(&target) {
                push(out, IssueRef::Identifier(key, n));
            }
        }
        for c in &mut masked[from..end] {
            *c = b' ';
        }
        i = end.max(i + 1);
    }
    // Only ASCII bytes were replaced, by ASCII spaces, so the text is still UTF-8.
    String::from_utf8(masked).unwrap_or_else(|_| text.to_string())
}

/// The length of a URL scheme and `://` at the start of `s` (`https://`, `tangent://`).
fn url_scheme_len(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    if !b.first()?.is_ascii_alphabetic() {
        return None;
    }
    let n = b.iter().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'.' | b'-')).count();
    s[n..].starts_with("://").then_some(n + 3)
}

/// Names of standards that are written like an identifier (`UTF-8`, `SHA-256`, `ISO-8601`). In
/// running text they are never issue references, even in a workspace with a team of that key;
/// an explicit `tangent://issue/SHA-256` link still is.
const NOT_TEAM_KEYS: &[&str] = &[
    "AES", "ANSI", "CRC", "CVE", "CWE", "ECMA", "GHSA", "HTTP", "IEC", "IEEE", "IPV", "ISO", "MD", "PEP", "RFC", "RSA", "SHA", "SSL", "TLS", "UTC", "UTF",
];

fn scan_identifiers(text: &str, out: &mut Vec<IssueRef>) {
    let b = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'-';
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_alphanumeric() || (i > 0 && word(b[i - 1])) {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < b.len() && (b[j].is_ascii_uppercase() || b[j].is_ascii_digit()) {
            j += 1;
        }
        let key_ok = (1..=7).contains(&(j - i)) && b[i..j].iter().any(u8::is_ascii_uppercase);
        if key_ok && j < b.len() && b[j] == b'-' {
            let mut k = j + 1;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            let ends = k == b.len() || !(b[k].is_ascii_alphanumeric() || b[k] == b'_');
            // `CVE-2024-1234`: a second dash and number make it some other kind of code.
            let chained = k + 1 < b.len() && b[k] == b'-' && b[k + 1].is_ascii_digit();
            if k > j + 1 && k - j - 1 <= 9 && ends && !chained && !NOT_TEAM_KEYS.contains(&&text[i..j]) {
                if let Ok(n) = text[j + 1..k].parse::<i64>() {
                    push(out, IssueRef::Identifier(text[i..j].to_string(), n));
                }
                i = k;
                continue;
            }
        }
        i = j.max(i + 1);
    }
}

/// The issue a reference names, if it exists: (id, team).
fn resolve(tx: &Transaction<'_>, r: &IssueRef) -> rusqlite::Result<Option<(String, String)>> {
    match r {
        IssueRef::Id(id) => tx.query_row("SELECT id, team_id FROM issues WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional(),
        IssueRef::Identifier(key, n) => tx
            .query_row(
                "SELECT i.id, i.team_id FROM issues i JOIN teams t ON t.id = i.team_id \
                 WHERE i.number = ?2 AND (t.key = ?1 OR EXISTS (SELECT 1 FROM json_each(t.previous_keys) WHERE value = ?1)) \
                 ORDER BY t.key = ?1 DESC LIMIT 1",
                params![key, n],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional(),
    }
}

/// Whether two issues are linked in any way, either direction.
fn linked(tx: &Transaction<'_>, a: &str, b: &str) -> rusqlite::Result<bool> {
    let n: i64 = tx.query_row(
        "SELECT COUNT(*) FROM issue_relations WHERE (issue_id = ?1 AND related_issue_id = ?2) OR (issue_id = ?2 AND related_issue_id = ?1)",
        params![a, b],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// Whether one issue is the other's parent (the sub-issue tree already links them).
fn parent_and_child(tx: &Transaction<'_>, a: &str, b: &str) -> rusqlite::Result<bool> {
    let n: i64 = tx.query_row(
        "SELECT COUNT(*) FROM issues WHERE (id = ?1 AND parent_id = ?2) OR (id = ?2 AND parent_id = ?1)",
        params![a, b],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// Whether the acting person can see issues of `team` (the server itself sees everything).
fn actor_sees_team(tx: &Transaction<'_>, ctx: &Ctx<'_>, team: &str) -> rusqlite::Result<bool> {
    if ctx.actor_id.is_empty() {
        return Ok(true);
    }
    Ok(crate::access::Access::for_user(tx, ctx.actor_id)?.sees_team(team))
}

/// Record `related` links from `issue_id` to the issues `after` mentions and `before` did not.
fn relate_new_refs(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue_id: &str, before: &str, after: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let old = issue_refs(before);
    let fresh: Vec<IssueRef> = issue_refs(after).into_iter().filter(|r| !old.contains(r)).collect();
    if fresh.is_empty() {
        return Ok(());
    }
    let mut seen: HashSet<String> = HashSet::new();
    for r in fresh {
        let Some((other, team)) = resolve(tx, &r)? else { continue };
        if other == issue_id
            || !seen.insert(other.clone())
            || linked(tx, issue_id, &other)?
            || parent_and_child(tx, issue_id, &other)?
            || !actor_sees_team(tx, ctx, &team)?
        {
            continue;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let creator = (!ctx.actor_id.is_empty()).then_some(ctx.actor_id);
        tx.execute(
            "INSERT INTO issue_relations (id, issue_id, related_issue_id, type, creator_id, created_at) VALUES (?1, ?2, ?3, 'related', ?4, ?5)",
            params![id, issue_id, other, creator, ctx.ts],
        )?;
        record(tx, ctx, &schema::ISSUE_RELATIONS, &id, mid)?;
    }
    Ok(())
}

/// A relation create must name issues the actor can see (others "do not exist" for them).
pub(super) fn check_relation_visible(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    for field in ["issue_id", "related_issue_id"] {
        let Some(id) = str_field(data, field) else { continue };
        let team: Option<String> = tx.query_row("SELECT team_id FROM issues WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(db(m))?;
        if let Some(team) = team
            && !actor_sees_team(tx, ctx, &team).map_err(db(m))?
        {
            return super::fail(m, format!("issue '{id}' does not exist"));
        }
    }
    Ok(())
}

// MARK: status changes

fn is_closed(ty: &str) -> bool {
    ty == "completed" || ty == "canceled"
}

fn state_kind(tx: &Transaction<'_>, state_id: &str) -> rusqlite::Result<Option<String>> {
    Ok(super::state_type(tx, state_id)?.map(|(_, t)| t))
}

/// (team, state type, parent) of an issue.
fn issue_info(tx: &Transaction<'_>, issue_id: &str) -> rusqlite::Result<Option<(String, String, Option<String>)>> {
    tx.query_row(
        "SELECT i.team_id, s.type, i.parent_id FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.id = ?1",
        [issue_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()
}

/// The first status of `ty` in a team, by position, leaving out the reserved Duplicate status.
fn first_state(tx: &Transaction<'_>, team: &str, ty: &str) -> rusqlite::Result<Option<String>> {
    tx.query_row(
        "SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 ORDER BY locked, position LIMIT 1",
        params![team, ty],
        |r| r.get(0),
    )
    .optional()
}

fn team_flag(tx: &Transaction<'_>, team: &str, column: &str) -> rusqlite::Result<bool> {
    Ok(tx.query_row(&format!("SELECT {column} FROM teams WHERE id = ?1"), [team], |r| r.get::<_, bool>(0)).optional()?.unwrap_or(false))
}

/// Move an issue to `state_id` from the server side, with the status timestamps a client write gets.
/// Followers hear about it like any status change (`inbox::after_write`, as the acting person).
fn move_issue(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue_id: &str, state_id: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let Some(before) = super::read_row(tx, &schema::ISSUES, issue_id)? else { return Ok(()) };
    let mut data = Map::new();
    apply_state_timestamps(tx, ctx, state_id, &mut data)?;
    tx.execute(
        "UPDATE issues SET state_id = ?1, completed_at = ?2, canceled_at = ?3, updated_at = ?4 WHERE id = ?5",
        params![state_id, data["completed_at"].as_str(), data["canceled_at"].as_str(), ctx.ts, issue_id],
    )?;
    record(tx, ctx, &schema::ISSUES, issue_id, mid)?;
    let m = Mutation { mutation_id: mid.map(str::to_string), entity: "issues".into(), id: issue_id.into(), kind: "update".into(), data: Map::new() };
    crate::inbox::after_write(tx, ctx, &m, &schema::ISSUES, Some(&before))
}

/// An issue just reached a completed or canceled status: downgrade the blocks it starts, then
/// apply its team's parent/child sync. `visited` keeps a cascade from looping.
pub(crate) fn issue_closed(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue_id: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let mut visited = HashSet::new();
    closed(tx, ctx, issue_id, mid, &mut visited)
}

fn closed(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue_id: &str, mid: Option<&str>, visited: &mut HashSet<String>) -> rusqlite::Result<()> {
    if !visited.insert(issue_id.to_string()) {
        return Ok(());
    }
    let Some((team, ty, parent)) = issue_info(tx, issue_id)? else { return Ok(()) };
    if !is_closed(&ty) {
        return Ok(());
    }
    downgrade_blocks(tx, ctx, issue_id, mid)?;

    // Close what is still open underneath, into the same category.
    if team_flag(tx, &team, "auto_close_children")? {
        let children: Vec<String> = tx.prepare("SELECT id FROM issues WHERE parent_id = ?1 ORDER BY sort_order")?.query_map([issue_id], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for child in children {
            let Some((child_team, child_ty, _)) = issue_info(tx, &child)? else { continue };
            if is_closed(&child_ty) || visited.contains(&child) {
                continue;
            }
            let target = match first_state(tx, &child_team, &ty)? {
                Some(s) => Some(s),
                None => first_state(tx, &child_team, "completed")?,
            };
            if let Some(target) = target {
                move_issue(tx, ctx, &child, &target, mid)?;
                closed(tx, ctx, &child, mid, visited)?;
            }
        }
    }

    // Close the parent once every sub-issue is closed.
    if let Some(parent) = parent {
        close_parent_if_done(tx, ctx, &parent, mid, visited)?;
    }
    Ok(())
}

/// With its team's `auto_close_parent` on, an open parent whose sub-issues (one at least) are
/// all closed is closed too: completed when any of them was completed, else canceled.
fn close_parent_if_done(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, parent: &str, mid: Option<&str>, visited: &mut HashSet<String>) -> rusqlite::Result<()> {
    if visited.contains(parent) {
        return Ok(());
    }
    let Some((parent_team, parent_ty, _)) = issue_info(tx, parent)? else { return Ok(()) };
    if is_closed(&parent_ty) || !team_flag(tx, &parent_team, "auto_close_parent")? {
        return Ok(());
    }
    let (all, open, done): (i64, i64, i64) = tx.query_row(
        "SELECT COUNT(*), SUM(s.type NOT IN ('completed', 'canceled')), SUM(s.type = 'completed') \
         FROM issues i JOIN workflow_states s ON s.id = i.state_id WHERE i.parent_id = ?1 AND i.trashed_at IS NULL",
        [parent],
        |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0), r.get::<_, Option<i64>>(2)?.unwrap_or(0))),
    )?;
    if all == 0 || open > 0 {
        return Ok(());
    }
    let ty = if done > 0 { "completed" } else { "canceled" };
    if let Some(target) = first_state(tx, &parent_team, ty)? {
        move_issue(tx, ctx, parent, &target, mid)?;
        closed(tx, ctx, parent, mid, visited)?;
    }
    Ok(())
}

/// Parents whose set of sub-issues changed in this batch (a child attached, detached, moved
/// or deleted), with the mutation that changed it. They are checked once the whole batch has
/// applied (`finish_batch`), so a bulk attach does not depend on the order of its parts.
fn queue_parent(ctx: &mut Ctx<'_>, parent: Option<&str>, mid: Option<&str>) {
    if let Some(p) = parent
        && !ctx.parents_to_check.iter().any(|(q, _)| q == p)
    {
        ctx.parents_to_check.push((p.to_string(), mid.map(str::to_string)));
    }
}

/// An issue is about to be deleted: its parent loses a child.
pub(super) fn before_issue_delete(ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) {
    if entity.name == "issues" {
        queue_parent(ctx, before["parent_id"].as_str(), m.mutation_id.as_deref());
    }
}

/// End of a batch: check the parents whose children changed.
pub(super) fn finish_batch(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    for (parent, mid) in std::mem::take(&mut ctx.parents_to_check) {
        let mut visited = HashSet::new();
        close_parent_if_done(tx, ctx, &parent, mid.as_deref(), &mut visited)?;
    }
    Ok(())
}

// MARK: upgrade

/// Relation ops written before relations between two teams had their own scope carry the
/// scope of one issue's team, so someone who sees only that team could receive a link to a
/// private issue elsewhere. Narrows them to people who see both teams (`Scope::AllOf`), never
/// wider than before; a delete takes the scope of the relation's last op with data. Runs at
/// every open and leaves ops already scoped this way alone.
pub(crate) fn rescope_relation_ops(conn: &rusqlite::Connection) -> rusqlite::Result<usize> {
    let pending: Vec<(i64, String, Option<String>)> = conn
        .prepare(
            "SELECT seq, entity_id, data FROM ops WHERE entity = 'issue_relations' AND audience IS NULL \
             AND (scope IS NULL OR scope NOT LIKE 'both:%') ORDER BY seq",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if pending.is_empty() {
        return Ok(0);
    }
    let mut resolver = crate::access::Resolver::new(conn);
    let mut last: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    // The narrowed scope of relations whose ops are already done, for their later deletes.
    let mut done = conn.prepare(
        "SELECT scope FROM ops WHERE entity = 'issue_relations' AND entity_id = ?1 AND seq < ?2 AND data IS NOT NULL \
         AND scope LIKE 'both:%' ORDER BY seq DESC LIMIT 1",
    )?;
    let mut update = conn.prepare("UPDATE ops SET scope = ?2 WHERE seq = ?1")?;
    let mut changed = 0;
    for (seq, id, data) in pending {
        let row = data.as_deref().and_then(|d| serde_json::from_str::<Json>(d).ok());
        let narrowed = match row {
            Some(row) => match resolver.scope("issue_relations", &row)? {
                s @ crate::access::Scope::AllOf(_) => s.encode(),
                _ => None,
            },
            None => match last.get(&id) {
                Some(s) => Some(s.clone()),
                None => done.query_row(params![id, seq], |r| r.get::<_, String>(0)).optional()?,
            },
        };
        if let Some(scope) = narrowed {
            last.insert(id, scope.clone());
            update.execute(params![seq, scope])?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// Each `blocks` relation `issue_id` starts becomes `related`; when the pair is already related
/// some other way, the blocks relation goes away instead.
fn downgrade_blocks(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue_id: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let blocks: Vec<(String, String)> = tx
        .prepare("SELECT id, related_issue_id FROM issue_relations WHERE issue_id = ?1 AND type = 'blocks' ORDER BY created_at")?
        .query_map([issue_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, other) in blocks {
        let already: i64 = tx.query_row(
            "SELECT COUNT(*) FROM issue_relations WHERE id != ?3 AND type = 'related' AND \
             ((issue_id = ?1 AND related_issue_id = ?2) OR (issue_id = ?2 AND related_issue_id = ?1))",
            params![issue_id, other, id],
            |r| r.get(0),
        )?;
        if already > 0 {
            delete_cascading(tx, ctx, &schema::ISSUE_RELATIONS, &id, mid)?;
        } else {
            tx.execute("UPDATE issue_relations SET type = 'related' WHERE id = ?1", [&id])?;
            record(tx, ctx, &schema::ISSUE_RELATIONS, &id, mid)?;
        }
    }
    Ok(())
}

// MARK: hooks

/// After an issue or comment is written: link new references, and react to an issue closing.
pub(super) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> rusqlite::Result<()> {
    let mid = m.mutation_id.as_deref();
    let Some(after) = super::read_row(tx, entity, &m.id)? else { return Ok(()) };
    let text = |row: Option<&Json>, field: &str| row.and_then(|r| r[field].as_str()).unwrap_or_default().to_string();
    match entity.name {
        "issues" => {
            let (old, new) = (text(before, "description"), text(Some(&after), "description"));
            if old != new {
                relate_new_refs(tx, ctx, &m.id, &old, &new, mid)?;
            }
            // An existing issue joined or left a parent: check both parents again at the end of
            // the batch. A new issue does not: a copied tree keeps the copy's status as it is.
            let parent = |row: Option<&Json>| row.and_then(|r| r["parent_id"].as_str()).map(str::to_string);
            let (old_parent, new_parent) = (parent(before), parent(Some(&after)));
            if before.is_some() && old_parent != new_parent {
                queue_parent(ctx, old_parent.as_deref(), mid);
                queue_parent(ctx, new_parent.as_deref(), mid);
            }
            let state = |row: Option<&Json>| row.and_then(|r| r["state_id"].as_str()).map(str::to_string);
            let (was, now) = (state(before), state(Some(&after)));
            if was != now
                && let Some(now) = now
            {
                let was_closed = match was {
                    Some(w) => state_kind(tx, &w)?.is_some_and(|t| is_closed(&t)),
                    None => false,
                };
                let now_closed = state_kind(tx, &now)?.is_some_and(|t| is_closed(&t));
                // A new issue created already closed has nothing to resolve; an update does.
                if now_closed && !was_closed && before.is_some() {
                    issue_closed(tx, ctx, &m.id, mid)?;
                }
            }
        }
        "comments" => {
            let (old, new) = (text(before, "body"), text(Some(&after), "body"));
            if old != new
                && let Some(issue) = after["issue_id"].as_str()
            {
                relate_new_refs(tx, ctx, issue, &old, &new, mid)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// A new sub-issue takes what it does not set from its parent (see the module docs).
pub(super) fn inherit_from_parent(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, team_id: &str, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let Some(parent) = str_field(data, "parent_id").map(str::to_string) else { return Ok(()) };
    let Some(p) = super::read_row(tx, &schema::ISSUES, &parent).map_err(db(m))? else { return Ok(()) };
    if !data.contains_key("priority") {
        data.insert("priority".into(), p["priority"].clone());
    }
    if !data.contains_key("project_id") && p["project_id"].is_string() {
        data.insert("project_id".into(), p["project_id"].clone());
    }
    if !data.contains_key("cycle_id")
        && let Some(cycle) = p["cycle_id"].as_str()
    {
        let open: Option<String> = tx
            .query_row("SELECT team_id FROM cycles WHERE id = ?1 AND completed_at IS NULL AND archived_at IS NULL", [cycle], |r| r.get(0))
            .optional()
            .map_err(db(m))?;
        if open.as_deref() == Some(team_id) {
            data.insert("cycle_id".into(), json!(cycle));
        }
    }
    if !data.contains_key("assignee_id")
        && !ctx.actor_id.is_empty()
        && p["assignee_id"].as_str() == Some(ctx.actor_id)
    {
        data.insert("assignee_id".into(), json!(ctx.actor_id));
    }
    Ok(())
}

// MARK: personal settings

/// A personal setting (`user_preferences`): the caller's own, one row per key.
pub(super) fn preference_before_create(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match data.get("user_id") {
        None | Some(Json::Null) => {
            data.insert("user_id".into(), json!(ctx.actor_id));
        }
        Some(Json::String(u)) if u == ctx.actor_id => {}
        _ => return super::fail(m, "you can only add your own settings"),
    }
    let key = str_field(data, "key").unwrap_or_default().to_string();
    if key.trim().is_empty() || key.len() > 64 {
        return super::fail(m, "a setting's key must be 1-64 characters");
    }
    let dup: i64 = tx
        .query_row("SELECT COUNT(*) FROM user_preferences WHERE user_id = ?1 AND key = ?2", params![ctx.actor_id, key], |r| r.get(0))
        .map_err(db(m))?;
    if dup > 0 {
        return super::fail(m, format!("you already have a '{key}' setting; update it"));
    }
    data.insert("created_at".into(), json!(ctx.ts));
    data.insert("updated_at".into(), json!(ctx.ts));
    Ok(())
}

pub(super) fn preference_before_update(ctx: &Ctx<'_>, m: &Mutation, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if before["user_id"].as_str() != Some(ctx.actor_id) {
        return super::fail(m, format!("user_preferences '{}' does not exist", m.id));
    }
    for field in ["user_id", "key"] {
        if data.get(field).is_some_and(|v| *v != before[field]) {
            return super::fail(m, "a setting's owner and key cannot change");
        }
    }
    data.insert("updated_at".into(), json!(ctx.ts));
    Ok(())
}
