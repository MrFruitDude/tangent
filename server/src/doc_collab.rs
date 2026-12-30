//! Live co-editing of page bodies, version history, rollback and authorship (DOC-07, 08, 09).
//!
//! - **Merging** (DOC-07): last-writer-wins would drop a co-editor's typing, so a body write may
//!   name the revision it was based on (`base_revision`, a command field, never stored). The
//!   server merges the incoming text into the current body with a three-way merge against that
//!   base ([`merge3`], character level, no dependency), stores the result as the next
//!   `documents.revision` and broadcasts the full row like any op, so every open editor sees it.
//!   A client that sends several writes before the first is acknowledged builds each on its own
//!   last one, not on a server revision: the base of a write is therefore this client's own
//!   latest submission after `base_revision` when there is one (`client_id` lineage; each of a
//!   person's agents has its own), else the body at `base_revision`. A write without `base_revision` replaces the body (API callers).
//! - **Conflicts**: changes to different parts of the text both apply. Where both sides changed
//!   the same characters, the current body's version stays and the incoming side's inserted text
//!   follows it, so nobody's typing is lost or doubled; identical changes apply once.
//! - **API writes**: the GraphQL API (`documentUpdate`) has no base revision field, so
//!   the server remembers which revision of a page each caller last read (`Document.content`,
//!   `document_reads`) and merges an API write against that ([`api_base`]): a human's typing
//!   made after the caller read the page is kept. A caller that never read the page replaces it.
//! - **Revisions** (DOC-08): every body change is a row in `document_revisions` (server only):
//!   the body, who wrote it and as what (`person`, `agent` for an installed app's actor,
//!   `automation` for the server and other system users), the client and what it submitted
//!   (for lineage), and the revision it restored, if any. `GET /api/documents/{id}/revisions`
//!   lists them newest first, one per burst of typing by one writer. Rolling back is a write:
//!   `{"restore_revision": n}` on the page sets the body to revision n's, recorded as a new
//!   revision that names the one it restored. Old revisions are thinned by the server tick
//!   ([`prune`]): every revision is kept for 24 hours, then the last one per writer per 10
//!   minutes for 30 days, then the last one per writer per day. The first and the latest
//!   revision, and revisions a kept restore names, are never dropped. A base revision that was
//!   thinned away merges against the closest earlier one still kept.
//! - **Authorship** (DOC-09): `GET /api/documents/{id}/authorship` attributes each character of
//!   the current body to the writer of the revision that inserted it (a restore brings back the
//!   attribution of the revision it restored), as spans in UTF-16 offsets for the editors.

use crate::api::{Actor, ApiError, AppState};
use crate::store::{Ctx, Mutation, MutationError, fail};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;
use serde_json::{Map, Value as Json_, json};

pub const MIGRATIONS: &str = r#"
-- The revision of a page's text each API caller last read (`Document.content`): an API write
-- without a base merges against it (`api_base`), so it never overwrites a co-editor's typing
-- made after the caller read the page.
CREATE TABLE IF NOT EXISTS document_reads (
  user_id TEXT NOT NULL,
  document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  revision INTEGER NOT NULL,
  read_at TEXT NOT NULL,
  PRIMARY KEY (user_id, document_id)
);
CREATE TABLE IF NOT EXISTS document_revisions (
  document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
  revision INTEGER NOT NULL,
  body TEXT NOT NULL,
  submitted TEXT,
  actor_id TEXT,
  actor_kind TEXT NOT NULL,
  client_id TEXT,
  restored_from INTEGER,
  created_at TEXT NOT NULL,
  PRIMARY KEY (document_id, revision)
);
"#;

/// Bursts: revisions by one writer this close together list as one version.
pub const BURST_SECS: i64 = 600;

/// `documents.revision`, and revision 0 for pages from before revisions existed.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)?;
    let has: i64 = conn.query_row("SELECT COUNT(*) FROM pragma_table_info('documents') WHERE name = 'revision'", [], |r| r.get(0))?;
    if has == 0 {
        conn.execute_batch("ALTER TABLE documents ADD COLUMN revision INTEGER NOT NULL DEFAULT 0")?;
    }
    conn.execute(
        "INSERT INTO document_revisions (document_id, revision, body, actor_id, actor_kind, created_at)
         SELECT d.id, d.revision, d.body, COALESCE(d.updated_by, d.creator_id), 'person', d.updated_at FROM documents d
         WHERE NOT EXISTS (SELECT 1 FROM document_revisions r WHERE r.document_id = d.id)",
        [],
    )?;
    Ok(())
}

// ---- three-way merge ------------------------------------------------------------------------

/// A change from `a` to `b`: `a[a0..a1]` became `b[b0..b1]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub a0: usize,
    pub a1: usize,
    pub b0: usize,
    pub b1: usize,
}

/// Past this much changed text (in either version, after trimming the common start and end)
/// the middle is one replacement: the diff's time grows with it.
const MAX_SPAN: usize = 200_000;
/// The diff keeps, per step `d`, the frontier of diagonals `-d..=d` (`2d + 1` cells): past this
/// many cells in all (16 MB) the middle is one replacement. Bounds memory by the edit's size,
/// whatever the text's length (about 2,000 differences).
const MAX_TRACE_CELLS: usize = 4_000_000;

/// The changes turning `a` into `b`, in order (Myers' O(ND) diff after trimming the common ends).
pub fn diff<T: PartialEq>(a: &[T], b: &[T]) -> Vec<Hunk> {
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
        suf += 1;
    }
    let (x, y) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let (n, m) = (x.len(), y.len());
    if n == 0 && m == 0 {
        return vec![];
    }
    let whole = vec![Hunk { a0: pre, a1: pre + n, b0: pre, b1: pre + m }];
    if n == 0 || m == 0 || n > MAX_SPAN || m > MAX_SPAN {
        return whole;
    }
    // Forward Myers, saving each step's frontier (only its diagonals), then walk back.
    let max = n + m;
    let off = max as isize;
    let mut v = vec![0i32; 2 * max + 2];
    let mut trace: Vec<Vec<i32>> = vec![];
    let mut cells = 0usize;
    let mut found = None;
    'outer: for d in 0..=max as isize {
        cells += 2 * d as usize + 1;
        if cells > MAX_TRACE_CELLS {
            return whole;
        }
        // Diagonals -d..=d of the frontier before this step (index k + d).
        trace.push(v[(off - d) as usize..=(off + d) as usize].to_vec());
        let mut k = -d;
        while k <= d {
            let i = (k + off) as usize;
            let mut px = if k == -d || (k != d && v[i - 1] < v[i + 1]) { v[i + 1] as isize } else { v[i - 1] as isize + 1 };
            let mut py = px - k;
            while (px as usize) < n && (py as usize) < m && x[px as usize] == y[py as usize] {
                px += 1;
                py += 1;
            }
            v[i] = px as i32;
            if px as usize >= n && py as usize >= m {
                found = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }
    let Some(dmax) = found else { return whole };
    // Walk back: the equal runs, newest last.
    let mut equal: Vec<(usize, usize, usize)> = vec![]; // (x start, y start, len)
    let (mut px, mut py) = (n as isize, m as isize);
    for d in (0..=dmax).rev() {
        let vd = &trace[d as usize];
        let at = |k: isize| vd[(k + d) as usize] as isize;
        let k = px - py;
        let prev_k = if k == -d || (k != d && at(k - 1) < at(k + 1)) { k + 1 } else { k - 1 };
        let prev_x = if d == 0 { 0 } else { at(prev_k) };
        let prev_y = prev_x - prev_k;
        let start_x = if d == 0 { 0 } else if prev_k == k + 1 { prev_x } else { prev_x + 1 };
        let start_y = start_x - k;
        if px > start_x {
            equal.push((start_x as usize, start_y as usize, (px - start_x) as usize));
        }
        if d > 0 {
            px = prev_x;
            py = prev_y;
        }
    }
    equal.reverse();
    let mut out = vec![];
    let (mut ax, mut by) = (0usize, 0usize);
    for (sx, sy, len) in equal.into_iter().chain(std::iter::once((n, m, 0))) {
        if sx > ax || sy > by {
            out.push(Hunk { a0: pre + ax, a1: pre + sx, b0: pre + by, b1: pre + sy });
        }
        ax = sx + len;
        by = sy + len;
    }
    out
}

/// Whether hunk `h` collides with the base range `[s, e)`: their insides overlap, or both are
/// insertions at the same point. Touching changes do not collide.
fn collides(h: &Hunk, s: usize, e: usize) -> bool {
    match (h.a0 == h.a1, s == e) {
        (false, false) => h.a0 < e && s < h.a1,
        (true, false) => s < h.a0 && h.a0 < e,
        (false, true) => h.a0 < s && s < h.a1,
        (true, true) => h.a0 == s,
    }
}

/// Merges two edits of `base`: `ours` (the current text) and `theirs` (the incoming one).
/// Works on Unicode scalar values, the same way as the apps' `TextMerge` (TangentKit).
pub fn merge3(base: &str, ours: &str, theirs: &str) -> String {
    if ours == base || ours == theirs {
        return theirs.to_string();
    }
    if theirs == base {
        return ours.to_string();
    }
    let (b, o, t): (Vec<char>, Vec<char>, Vec<char>) = (base.chars().collect(), ours.chars().collect(), theirs.chars().collect());
    merge_chars(&b, &o, &t).into_iter().collect()
}

pub fn merge_chars<T: PartialEq + Clone>(base: &[T], ours: &[T], theirs: &[T]) -> Vec<T> {
    let ho = diff(base, ours);
    let ht = diff(base, theirs);
    let (mut i, mut j) = (0, 0);
    let mut pos = 0;
    let mut out: Vec<T> = Vec::with_capacity(ours.len().max(theirs.len()));
    loop {
        // The next change by base position (an insertion before a replacement at one spot).
        let take_ours = match (ho.get(i), ht.get(j)) {
            (None, None) => break,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (Some(a), Some(b)) => (a.a0, a.a1) <= (b.a0, b.a1),
        };
        let (oi, tj) = (i, j);
        let first = if take_ours { i += 1; ho[oi] } else { j += 1; ht[tj] };
        let (mut s, mut e) = (first.a0, first.a1);
        // Grow the group while a change on either side collides with it.
        loop {
            let mut grew = false;
            while let Some(h) = ho.get(i).filter(|h| collides(h, s, e)) {
                s = s.min(h.a0);
                e = e.max(h.a1);
                i += 1;
                grew = true;
            }
            while let Some(h) = ht.get(j).filter(|h| collides(h, s, e)) {
                s = s.min(h.a0);
                e = e.max(h.a1);
                j += 1;
                grew = true;
            }
            if !grew {
                break;
            }
        }
        out.extend_from_slice(&base[pos..s]);
        let (go, gt) = (&ho[oi..i], &ht[tj..j]);
        // A side's text for base [s, e): unchanged around its own changes in the group.
        let text = |side: &[Hunk], full: &[T]| -> Vec<T> {
            let (f, l) = (side[0], side[side.len() - 1]);
            full[f.b0 - (f.a0 - s)..l.b1 + (e - l.a1)].to_vec()
        };
        match (go.is_empty(), gt.is_empty()) {
            (false, true) => out.extend(text(go, ours)),
            (true, false) => out.extend(text(gt, theirs)),
            _ => {
                let (o, t) = (text(go, ours), text(gt, theirs));
                let same = o == t;
                out.extend(o);
                if !same {
                    // Both changed it: the current text stays, the incoming side's typing follows.
                    for h in gt {
                        out.extend_from_slice(&theirs[h.b0..h.b1]);
                    }
                }
            }
        }
        pos = e;
    }
    out.extend_from_slice(&base[pos..]);
    out
}

// ---- writes -----------------------------------------------------------------------------------

/// Who wrote a revision: a person, an agent (an installed app acting as itself) or an
/// automation (the server, integrations and other system users).
pub fn actor_kind(conn: &Connection, actor: &str) -> rusqlite::Result<&'static str> {
    if actor.is_empty() {
        return Ok("automation");
    }
    let kind: Option<String> = conn.query_row("SELECT kind FROM users WHERE id = ?1", [actor], |r| r.get(0)).optional()?;
    if kind.as_deref() == Some("person") {
        return Ok("person");
    }
    let app: i64 = conn.query_row("SELECT COUNT(*) FROM oauth_apps WHERE actor_user_id = ?1", [actor], |r| r.get(0)).unwrap_or(0);
    Ok(if app > 0 { "agent" } else { "automation" })
}

fn body_at(conn: &Connection, doc: &str, revision: i64) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT body FROM document_revisions WHERE document_id = ?1 AND revision = ?2", params![doc, revision], |r| r.get(0)).optional()
}

/// The body at `revision`, or at the closest earlier revision still kept (`prune`).
fn body_at_or_before(conn: &Connection, doc: &str, revision: i64) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT body FROM document_revisions WHERE document_id = ?1 AND revision <= ?2 ORDER BY revision DESC LIMIT 1", params![doc, revision], |r| r.get(0)).optional()
}

/// Remember that `user` read revision `revision` of page `doc` through the API.
pub fn record_read(conn: &Connection, user: &str, doc: &str, revision: i64, now: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO document_reads (user_id, document_id, revision, read_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(user_id, document_id) DO UPDATE SET revision = excluded.revision, read_at = excluded.read_at",
        params![user, doc, revision, now],
    )?;
    Ok(())
}

/// The base revision for an API write by `user` to page `doc`: the revision they last read,
/// when it is still a revision of the page.
pub fn api_base(conn: &Connection, user: &str, doc: &str) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT r.revision FROM document_reads r JOIN documents d ON d.id = r.document_id WHERE r.user_id = ?1 AND r.document_id = ?2 AND r.revision <= d.revision",
        params![user, doc],
        |r| r.get(0),
    )
    .optional()
}

/// Server tick: thin out old revisions (see the module notes). Returns how many went.
pub(crate) fn prune(conn: &Connection, now_ms: i64) -> rusqlite::Result<usize> {
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    let day_ago = crate::time::format_ts(now_ms - DAY_MS);
    let month_ago = crate::time::format_ts(now_ms - 30 * DAY_MS);
    // Timestamps are `YYYY-MM-DDTHH:MM:SS.sssZ`: the first 15 characters name a 10-minute
    // bucket, the first 10 a day.
    conn.execute(
        "DELETE FROM document_revisions WHERE rowid IN (
           SELECT rowid FROM (
             SELECT r.rowid, r.document_id, r.revision,
                    ROW_NUMBER() OVER (PARTITION BY r.document_id, COALESCE(r.actor_id, ''), COALESCE(r.agent_id, ''), CASE WHEN r.created_at < ?2 THEN substr(r.created_at, 1, 10) ELSE substr(r.created_at, 1, 15) END
                                       ORDER BY r.revision DESC) AS n
             FROM document_revisions r WHERE r.created_at < ?1
           ) old
           WHERE old.n > 1 AND old.revision != 0
             AND old.revision != (SELECT d.revision FROM documents d WHERE d.id = old.document_id)
             AND old.revision NOT IN (SELECT k.restored_from FROM document_revisions k WHERE k.document_id = old.document_id AND k.restored_from IS NOT NULL)
         )",
        params![day_ago, month_ago],
    )
}

/// A new page starts at revision 0 with its first body.
pub(crate) fn after_create(tx: &Transaction<'_>, ctx: &Ctx<'_>, doc: &str) -> rusqlite::Result<()> {
    let body: String = tx.query_row("SELECT body FROM documents WHERE id = ?1", [doc], |r| r.get(0))?;
    let kind = actor_kind(tx, ctx.actor_id)?;
    tx.execute(
        "INSERT OR IGNORE INTO document_revisions (document_id, revision, body, submitted, actor_id, actor_kind, client_id, created_at) VALUES (?1, 0, ?2, NULL, ?3, ?4, ?5, ?6)",
        params![doc, body, (!ctx.actor_id.is_empty()).then_some(ctx.actor_id), kind, ctx.client_id, ctx.ts],
    )?;
    Ok(())
}

/// A page update: resolves `restore_revision` and merges a body sent with `base_revision`, then
/// records the new revision. Command fields never reach the table.
pub(crate) fn before_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, before: &Json_, data: &mut Map<String, Json_>) -> Result<(), MutationError> {
    let db = |e: rusqlite::Error| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") };
    let base_rev = data.remove("base_revision").and_then(|v| v.as_i64());
    let restore = data.remove("restore_revision");
    let current: String = before["body"].as_str().unwrap_or_default().to_string();
    let current_rev = before["revision"].as_i64().unwrap_or(0);
    let mut restored_from = None;
    let mut submitted = None;
    if let Some(r) = restore.filter(|v| !v.is_null()) {
        let Some(r) = r.as_i64() else { return fail(m, "restore_revision is a revision number") };
        if data.contains_key("body") {
            return fail(m, "send restore_revision without a body");
        }
        let Some(old) = body_at(tx, &m.id, r).map_err(db)? else { return fail(m, format!("this page has no revision {r}")) };
        data.insert("body".into(), json!(old));
        restored_from = Some(r);
    } else if let Some(incoming) = data.get("body").and_then(Json_::as_str).map(str::to_string) {
        submitted = Some(incoming.clone());
        if let Some(b) = base_rev {
            if b < 0 || b > current_rev {
                return fail(m, format!("base_revision {b} is not a revision of this page (it is at {current_rev})"));
            }
            let merged = if b == current_rev {
                incoming
            } else {
                // This client's own latest write after its base is what its text builds on.
                let own: Option<String> = match ctx.client_id {
                    Some(c) => tx
                        .query_row(
                            "SELECT submitted FROM document_revisions WHERE document_id = ?1 AND client_id = ?2 AND actor_id IS ?4 AND agent_id IS ?5 AND revision > ?3 AND submitted IS NOT NULL ORDER BY revision DESC LIMIT 1",
                            params![m.id, c, b, (!ctx.actor_id.is_empty()).then_some(ctx.actor_id), ctx.agent_id()],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(db)?,
                    None => None,
                };
                let base = match own {
                    Some(t) => t,
                    None => body_at_or_before(tx, &m.id, b).map_err(db)?.unwrap_or_else(|| current.clone()),
                };
                merge3(&base, &current, &incoming)
            };
            data.insert("body".into(), json!(merged));
        }
    }
    if let Some(body) = data.get("body").and_then(Json_::as_str).map(str::to_string) {
        if body == current && restored_from.is_none() {
            data.remove("body");
            return Ok(());
        }
        let next = current_rev + 1;
        data.insert("revision".into(), json!(next));
        // The agent writing for a person (an AI page edit) is the revision's author.
        let (author, kind) = match ctx.revision_agent {
            Some(agent) => (agent, "agent"),
            None if ctx.agent_id().is_some() => (ctx.actor_id, "agent"),
            None => (ctx.actor_id, actor_kind(tx, ctx.actor_id).map_err(db)?),
        };
        let agent = ctx.agent_id().filter(|_| ctx.revision_agent.is_none());
        tx.execute(
            "INSERT INTO document_revisions (document_id, revision, body, submitted, actor_id, actor_kind, client_id, restored_from, created_at, agent_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![m.id, next, body, submitted, (!author.is_empty()).then_some(author), kind, ctx.client_id, restored_from, ctx.ts, agent],
        )
        .map_err(db)?;
    }
    Ok(())
}

// ---- reading history ----------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Revision {
    pub revision: i64,
    pub at: String,
    pub actor_id: Option<String>,
    pub actor_kind: String,
    /// The person's agent that wrote it (agent_identity.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub body: String,
    pub restored_from: Option<i64>,
    /// The revisions this version stands for (a burst of typing), oldest first.
    pub first_revision: i64,
    pub current: bool,
}

struct Raw {
    revision: i64,
    body: String,
    actor_id: Option<String>,
    actor_kind: String,
    agent_id: Option<String>,
    restored_from: Option<i64>,
    at: String,
}

fn raw_revisions(conn: &Connection, doc: &str) -> rusqlite::Result<Vec<Raw>> {
    let mut st = conn.prepare("SELECT revision, body, actor_id, actor_kind, restored_from, created_at, agent_id FROM document_revisions WHERE document_id = ?1 ORDER BY revision")?;
    st.query_map([doc], |r| Ok(Raw { revision: r.get(0)?, body: r.get(1)?, actor_id: r.get(2)?, actor_kind: r.get(3)?, restored_from: r.get(4)?, at: r.get(5)?, agent_id: r.get(6)? }))?.collect()
}

fn visible(conn: &Connection, doc: &str, viewer: &str) -> Result<(), String> {
    let row = crate::store::read_row(conn, &crate::documents::DOCUMENTS, doc).map_err(|e| e.to_string())?;
    match row {
        Some(r) if crate::documents::rights(conn, viewer, &r).map_err(|e| e.to_string())?.0 => Ok(()),
        _ => Err("no such page".into()),
    }
}

/// A page's versions as `viewer` may see them, newest first: one per burst of one writer's
/// typing ([`BURST_SECS`]); a restore is always its own version.
pub fn revisions(conn: &Connection, doc: &str, viewer: &str) -> Result<Vec<Revision>, String> {
    visible(conn, doc, viewer)?;
    let raw = raw_revisions(conn, doc).map_err(|e| e.to_string())?;
    let mut out: Vec<Revision> = vec![];
    for r in &raw {
        let t = crate::time::parse_ts(&r.at).unwrap_or(0);
        if let Some(last) = out.last_mut() {
            let lt = crate::time::parse_ts(&last.at).unwrap_or(0);
            if last.actor_id == r.actor_id && last.agent_id == r.agent_id && r.restored_from.is_none() && last.restored_from.is_none() && last.revision != 0 && t - lt <= BURST_SECS * 1000 {
                last.revision = r.revision;
                last.body = r.body.clone();
                last.at = r.at.clone();
                continue;
            }
        }
        out.push(Revision {
            revision: r.revision,
            at: r.at.clone(),
            actor_id: r.actor_id.clone(),
            actor_kind: r.actor_kind.clone(),
            agent_id: r.agent_id.clone(),
            body: r.body.clone(),
            restored_from: r.restored_from,
            first_revision: r.revision,
            current: false,
        });
    }
    if let Some(last) = out.last_mut() {
        last.current = true;
    }
    out.reverse();
    Ok(out)
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Span {
    /// UTF-16 offset and length in the current body (what the editors index by).
    pub start: usize,
    pub length: usize,
    pub actor_id: Option<String>,
    pub actor_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

/// Who wrote each part of the current body, as runs of one writer.
pub fn authorship(conn: &Connection, doc: &str, viewer: &str) -> Result<Vec<Span>, String> {
    visible(conn, doc, viewer)?;
    let raw = raw_revisions(conn, doc).map_err(|e| e.to_string())?;
    let mut by_rev: std::collections::HashMap<i64, (Vec<char>, Vec<usize>)> = Default::default();
    let mut writers: Vec<(Option<String>, String, Option<String>)> = vec![];
    let mut prev: Option<(Vec<char>, Vec<usize>)> = None;
    for r in &raw {
        writers.push((r.actor_id.clone(), r.actor_kind.clone(), r.agent_id.clone()));
        let w = writers.len() - 1;
        let chars: Vec<char> = r.body.chars().collect();
        let (from_chars, from_attr) = match r.restored_from.and_then(|f| by_rev.get(&f)) {
            Some(restored) => restored.clone(),
            None => prev.clone().unwrap_or_default(),
        };
        let mut attr = Vec::with_capacity(chars.len());
        let mut ai = 0;
        for h in diff(&from_chars, &chars).iter().chain(std::iter::once(&Hunk { a0: from_chars.len(), a1: from_chars.len(), b0: chars.len(), b1: chars.len() })) {
            while attr.len() < h.b0 {
                attr.push(from_attr.get(ai).copied().unwrap_or(w));
                ai += 1;
            }
            for _ in h.b0..h.b1 {
                attr.push(w);
            }
            ai = h.a1;
        }
        by_rev.insert(r.revision, (chars.clone(), attr.clone()));
        prev = Some((chars, attr));
    }
    let Some((chars, attr)) = prev else { return Ok(vec![]) };
    let mut spans: Vec<Span> = vec![];
    let mut offset = 0;
    for (c, w) in chars.iter().zip(attr) {
        let len = c.len_utf16();
        let (actor, kind, agent) = &writers[w];
        match spans.last_mut() {
            Some(s) if &s.actor_id == actor && &s.agent_id == agent => s.length += len,
            _ => spans.push(Span { start: offset, length: len, actor_id: actor.clone(), actor_kind: kind.clone(), agent_id: agent.clone() }),
        }
        offset += len;
    }
    Ok(spans)
}

fn not_found(e: String) -> ApiError {
    if e == "no such page" {
        ApiError(StatusCode::NOT_FOUND, json!({ "message": e }))
    } else {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, json!({ "message": e }))
    }
}

/// `GET /api/documents/{id}/revisions` → `{ "revisions": [...] }`, newest first.
pub async fn revisions_route(State(store): State<AppState>, Actor(viewer): Actor, Path(id): Path<String>) -> Result<Json<Json_>, ApiError> {
    let r = store.with_conn(|c| revisions(c, &id, &viewer)).map_err(not_found)?;
    Ok(Json(json!({ "revisions": r })))
}

/// `GET /api/documents/{id}/authorship` → `{ "revision": n, "spans": [...] }`.
pub async fn authorship_route(State(store): State<AppState>, Actor(viewer): Actor, Path(id): Path<String>) -> Result<Json<Json_>, ApiError> {
    let (rev, spans) = store
        .with_conn(|c| {
            let s = authorship(c, &id, &viewer)?;
            let rev: i64 = c.query_row("SELECT revision FROM documents WHERE id = ?1", [&id], |r| r.get(0)).map_err(|e| e.to_string())?;
            Ok::<_, String>((rev, s))
        })
        .map_err(not_found)?;
    Ok(Json(json!({ "revision": rev, "spans": spans })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_finds_minimal_changes() {
        let a: Vec<char> = "the quick fox".chars().collect();
        let b: Vec<char> = "the quick brown fox".chars().collect();
        assert_eq!(diff(&a, &b), vec![Hunk { a0: 10, a1: 10, b0: 10, b1: 16 }]);
        let c: Vec<char> = "abcabba".chars().collect();
        let d: Vec<char> = "cbabac".chars().collect();
        let h = diff(&c, &d);
        let removed: usize = h.iter().map(|h| h.a1 - h.a0).sum();
        let added: usize = h.iter().map(|h| h.b1 - h.b0).sum();
        assert_eq!(removed + added, 5, "{h:?}");
    }

    #[test]
    fn merges_edits_to_different_places() {
        assert_eq!(merge3("The fox.", "The quick fox.", "The fox jumps."), "The quick fox jumps.");
        assert_eq!(merge3("abc", "abc", "abXc"), "abXc");
        assert_eq!(merge3("abc", "aXbc", "abc"), "aXbc");
        // Touching changes both apply.
        assert_eq!(merge3("abcdef", "abXdef", "abcYef"), "abXYef");
        // Typing inside text the other side deleted survives the deletion.
        assert_eq!(merge3("hello world", "hello", "hello big world"), "hellobig ");
    }

    #[test]
    fn conflicts_keep_both_sides_typing_once() {
        // Both typed at the same spot: current first, then the incoming text.
        assert_eq!(merge3("ac", "aXc", "aYc"), "aXYc");
        // Same change on both sides applies once.
        assert_eq!(merge3("ac", "aXc", "aXc"), "aXc");
        // One side deleted what the other edited: the edit survives.
        assert_eq!(merge3("a bcd e", "a e", "a bZd e"), "a Ze");
        // Multi-byte text.
        assert_eq!(merge3("héllo", "héllo 👋", "¡héllo"), "¡héllo 👋");
    }

    /// Apply `hunks` (from `diff(a, b)`) to `a`: must give `b`.
    fn apply(a: &[char], b: &[char], hunks: &[Hunk]) -> Vec<char> {
        let mut out = vec![];
        let mut pos = 0;
        for h in hunks {
            assert!(h.a0 >= pos && h.a1 >= h.a0, "{hunks:?}");
            out.extend_from_slice(&a[pos..h.a0]);
            out.extend_from_slice(&b[h.b0..h.b1]);
            pos = h.a1;
        }
        out.extend_from_slice(&a[pos..]);
        out
    }

    #[test]
    fn diffs_rebuild_the_new_text() {
        // A small deterministic generator: edits of every kind, many sizes.
        let mut seed: u64 = 7;
        let mut rnd = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..300 {
            let a: Vec<char> = (0..rnd(60)).map(|_| (b'a' + rnd(4) as u8) as char).collect();
            let mut b = a.clone();
            for _ in 0..rnd(8) {
                let at = rnd(b.len() as u64 + 1) as usize;
                match rnd(3) {
                    0 => b.insert(at, (b'a' + rnd(4) as u8) as char),
                    1 if at < b.len() => {
                        b.remove(at);
                    }
                    _ if at < b.len() => b[at] = 'z',
                    _ => {}
                }
            }
            assert_eq!(apply(&a, &b, &diff(&a, &b)), b);
        }
    }

    /// The diff's memory follows the size of the edit, not the length of the text: a short
    /// text against a very long one, or two long texts that differ everywhere, fall back to one
    /// replacement instead of keeping a frontier per step as long as the text.
    #[test]
    fn large_edits_stay_bounded() {
        let short: Vec<char> = "ab".repeat(1500).chars().collect();
        let long: Vec<char> = "ba".repeat(500_000).chars().collect();
        let started = std::time::Instant::now();
        let h = diff(&short, &long);
        assert_eq!(apply(&short, &long, &h), long);
        assert_eq!(h.len(), 1, "one replacement");
        // Every 7th character changed in 150k: thousands of differences, under the span limit.
        let a: Vec<char> = (0..150_000).map(|i| (b'a' + (i % 5) as u8) as char).collect();
        let b: Vec<char> = a.iter().enumerate().map(|(i, c)| if i % 7 == 0 { 'z' } else { *c }).collect();
        let h = diff(&a, &b);
        assert_eq!(apply(&a, &b, &h), b);
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
        // Small edits in a long text are still exact.
        let mut c = a.clone();
        c[10] = 'q';
        c.insert(100_000, 'r');
        let h = diff(&a, &c);
        assert_eq!(h.len(), 2, "{h:?}");
        assert_eq!(apply(&a, &c, &h), c);
    }
}
