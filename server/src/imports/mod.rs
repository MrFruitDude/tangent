//! Imports (IMP-09 … IMP-20): one pipeline for every source.
//!
//! 1. **Connect** (`POST /api/imports`): a source adapter fetches everything (`model::Bundle`)
//!    with the credentials sent; they are used once and never stored. Files are copied into
//!    Tangent's storage while the credentials are at hand. The import is saved for review.
//! 2. **Review** (`GET /api/imports/{id}`): counts, what the source has and what stays there
//!    (`coverage.rs`), the people with a suggested mapping (an
//!    existing member, an invite, or skip), the issues with their status, staleness and whether
//!    an earlier import into the chosen team already brought them in.
//! 3. **Run** (`POST /api/imports/{id}/run`): into an existing or a new team, with the chosen
//!    issues, open-only or all, stale issues archived / skipped / kept, closed issues optionally
//!    archived, the user mapping, the migration label and optionally the source's numbering.
//!    Every row is written by `Store::mutate` with the importing admin as the actor (so it syncs,
//!    is checked like any other write and lands in the op log); the server-owned provenance
//!    columns (source creation dates, the mapped author, an outside author's name, the source
//!    number) are then stamped and recorded like any server write. Imports notify nobody.
//! 4. **Undo** (`POST /api/imports/{id}/undo`): within `UNDO_DAYS`, removes everything the import
//!    created (issues with their comments and files, labels no other issue uses, projects,
//!    cycles, pages, views, invites). A re-run from the same source into the same team skips
//!    what an earlier, not undone, import brought in.
//!
//! Sources: `jira` (API), `jira_csv`, `github` (the GitHub App), `asana`, `shortcut`, `linear`
//! and `csv` (Tangent's template; also `tangent-server import-csv`).

pub mod asana;
mod coverage;
pub mod csv;
pub mod github;
pub mod http;
pub mod jira;
mod labels;
pub mod linear;
mod linear_views;
mod private_views;
mod team_access;
pub mod model;
pub mod shortcut;

use crate::Store;
use crate::store::{Mutation, record};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json as AxJson, Router};
use model::Bundle;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The client id import writes carry: `templates::check_issue_create` marks their issues
/// `source = import`, and `inbox::after_write` sends no notifications for them.
pub const CLIENT_ID: &str = "import";
/// The label every imported issue gets (unless the import turns it off).
pub const MIGRATION_LABEL: &str = "Imported";
pub const MIGRATION_COLOR: &str = "#8A8F98";
const INITIATIVES_OFF: &str = "Initiatives are switched off in this workspace";
/// How long an import can be undone.
pub const UNDO_DAYS: i64 = 7;
/// Open issues untouched this long are stale.
pub const STALE_DAYS: i64 = 183;
pub const SOURCES: &[(&str, &str)] = &[
    ("jira", "Jira"),
    ("jira_csv", "Jira CSV"),
    ("github", "GitHub Issues"),
    ("asana", "Asana"),
    ("shortcut", "Shortcut"),
    ("linear", "Linear"),
    ("csv", "CSV"),
];

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS imports (
           id TEXT PRIMARY KEY,
           source TEXT NOT NULL,
           scope TEXT NOT NULL,
           status TEXT NOT NULL,
           actor_id TEXT REFERENCES users(id) ON DELETE SET NULL,
           team_id TEXT,
           created_team INTEGER NOT NULL DEFAULT 0,
           bundle TEXT NOT NULL,
           options TEXT,
           summary TEXT,
           error TEXT,
           created_at TEXT NOT NULL,
           finished_at TEXT,
           finished_ms INTEGER,
           undone_at TEXT
         );
         CREATE TABLE IF NOT EXISTS import_items (
           import_id TEXT NOT NULL REFERENCES imports(id) ON DELETE CASCADE,
           entity TEXT NOT NULL,
           external_id TEXT NOT NULL,
           entity_id TEXT NOT NULL,
           PRIMARY KEY (import_id, entity, external_id)
         );
         CREATE INDEX IF NOT EXISTS import_items_entity ON import_items(entity_id);
         CREATE TABLE IF NOT EXISTS import_pending_views (
           id TEXT PRIMARY KEY,
           import_id TEXT NOT NULL REFERENCES imports(id) ON DELETE CASCADE,
           invite_id TEXT NOT NULL REFERENCES invites(id) ON DELETE CASCADE,
           email TEXT NOT NULL, teams TEXT NOT NULL, data TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS import_pending_invite ON import_pending_views(invite_id);
         CREATE TABLE IF NOT EXISTS import_history (
           issue_id TEXT NOT NULL,
           at TEXT NOT NULL,
           actor_name TEXT,
           text TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS import_history_issue ON import_history(issue_id);
         -- Rows an import attributed to someone it invited: when the invite is accepted they
         -- become that person's (`on_invite_accepted`).
         CREATE TABLE IF NOT EXISTS import_attributions (
           invite_id TEXT NOT NULL,
           entity TEXT NOT NULL,
           entity_id TEXT NOT NULL,
           PRIMARY KEY (invite_id, entity, entity_id)
         );
         -- Even assigning and then clearing the owner cancels a pending transfer.
         CREATE INDEX IF NOT EXISTS import_initiative_owner ON import_attributions(entity_id) WHERE entity='initiatives';
         CREATE TRIGGER IF NOT EXISTS import_cancel_initiative_owner
         AFTER UPDATE OF owner_id, deleted_at ON initiatives
         WHEN NEW.owner_id IS NOT NULL OR NEW.deleted_at IS NOT NULL
         BEGIN
           DELETE FROM import_attributions WHERE entity='initiatives' AND entity_id=NEW.id;
         END;
         -- The other teams one run brought in (a Linear import of several teams): each part's
         -- source scope and the Tangent team it went into, so a re-run skips what it brought.
         CREATE TABLE IF NOT EXISTS import_parts (
           import_id TEXT NOT NULL REFERENCES imports(id) ON DELETE CASCADE,
           scope TEXT NOT NULL,
           team_id TEXT NOT NULL,
           PRIMARY KEY (import_id, scope)
         );",
    )
}

/// An invite a run created, with its code (shown once: emailed and returned by the run route).
#[derive(Clone, Debug)]
pub struct NewInvite {
    pub email: String,
    pub code: String,
}

/// After an invite is accepted (`auth/invites.rs`): what the import attributed to the invited
/// person (issues they reported, comments they wrote) becomes theirs, as Linear does when an
/// imported user joins. Their assignments follow through `invite_assign`.
pub(crate) fn on_invite_accepted(tx: &rusqlite::Transaction<'_>, ctx: &mut crate::store::Ctx<'_>, invite: &str, user: &str) -> rusqlite::Result<()> {
    let rows: Vec<(String, String)> = tx
        .prepare("SELECT entity, entity_id FROM import_attributions WHERE invite_id = ?1")?
        .query_map([invite], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (entity, id) in rows {
        let (e, sql) = match entity.as_str() {
            "initiatives" => {
                // This is a pending assignment, not historical authorship.
                // Recheck visibility and membership at the instant of acceptance.
                let Some(row) = crate::store::read_row(tx, &crate::initiatives::INITIATIVES, &id)? else { continue };
                if row["owner_id"].is_null() && row["deleted_at"].is_null() && row["archived_at"].is_null()
                    && crate::initiatives::settings(tx)?.enabled
                    && crate::access::Access::for_user(tx, user)?.sees_row(tx, "initiatives", &row)?
                    && tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM users u JOIN invites i ON lower(trim(u.email))=i.email
                         WHERE i.id=?1 AND u.id=?2 AND u.kind='person' AND u.active=1 AND u.departed_at IS NULL AND u.role!='guest'
                           AND (?3 IS NULL OR EXISTS (SELECT 1 FROM teams WHERE id=?3 AND deleted_at IS NULL AND retired_at IS NULL)))",
                        params![invite, user, row["lead_team_id"].as_str()], |r| r.get::<_, bool>(0),
                    )?
                {
                    crate::store::apply_as_system(tx, ctx, &m("initiatives", &id, "update", json!({"owner_id":user})))?;
                }
                continue;
            }
            "issues" => (&crate::schema::ISSUES, "UPDATE issues SET creator_id = ?1, created_as = NULL WHERE id = ?2"),
            "comments" => (&crate::schema::COMMENTS, "UPDATE comments SET user_id = ?1, created_as = NULL WHERE id = ?2"),
            _ => continue,
        };
        if tx.execute(sql, params![user, id])? > 0 {
            record(tx, ctx, e, &id, None)?;
        }
    }
    private_views::accept(tx, ctx, invite, user)?;
    tx.execute("DELETE FROM import_attributions WHERE invite_id = ?1", [invite])?;
    Ok(())
}

/// `n` and the noun, singular for one: "1 issue", "3 issues".
pub fn count(n: i64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What the `import-csv` command prints after an import.
pub fn summary_line(out: &Json, team: &str) -> String {
    let s = &out["summary"];
    let n = |k: &str| s[k].as_i64().unwrap_or(0);
    format!(
        "Imported {} into {} ({} skipped as already imported, {} created). Undo within {UNDO_DAYS} days: import {}",
        count(n("issues"), "issue", "issues"),
        out["team"]["key"].as_str().unwrap_or(team),
        n("skipped_existing"),
        count(n("labels"), "label", "labels"),
        out["id"].as_str().unwrap_or_default()
    )
}

/// A refusal: status and message.
pub type Refusal = (StatusCode, String);

fn bad(msg: impl Into<String>) -> Refusal {
    (StatusCode::BAD_REQUEST, msg.into())
}

fn internal(e: impl std::fmt::Display) -> Refusal {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

fn m(entity: &str, id: &str, kind: &str, data: Json) -> Mutation {
    let Json::Object(data) = data else { unreachable!("mutation data is an object") };
    Mutation { mutation_id: None, entity: entity.into(), id: id.into(), kind: kind.into(), data }
}

fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

// ---- connect -------------------------------------------------------------------------------

/// Fetch from the source the request names. Credentials are used here only.
pub async fn fetch(store: &Store, actor: &str, input: &Map<String, Json>) -> Result<Bundle, Refusal> {
    let source = input.get("source").and_then(Json::as_str).unwrap_or_default();
    let text = |k: &str| input.get(k).and_then(Json::as_str).unwrap_or_default();
    // The address an admin typed (`base_url`, or Jira's `site`) may not point inside the
    // server's network unless the operator allows it (`outbound::guard`). The built-in
    // defaults are the sources' public APIs.
    // (A Jira CSV names its site only to send credentials there, so it counts with a token.)
    let site = match source {
        "jira" => http::text(input, "site"),
        "jira_csv" if http::text(input, "token").is_some() => http::text(input, "site"),
        _ => None,
    };
    for addr in [http::text(input, "base_url"), site].into_iter().flatten() {
        let addr = if addr.starts_with("http://") || addr.starts_with("https://") { addr.to_string() } else { format!("https://{addr}") };
        crate::outbound::guard(store, &addr).await.map_err(|e| bad(format!("the source address can't be used: {e}")))?;
    }
    let out = match source {
        "csv" => csv::generic(text("csv"), input.get("filename").and_then(Json::as_str)),
        "jira_csv" => {
            let mut b = csv::jira(text("csv"), input.get("site").and_then(Json::as_str)).map_err(bad)?;
            // With Jira credentials the files are copied instead of linked.
            if let (Some(email), Some(token)) = (http::text(input, "email"), http::text(input, "token")) {
                use base64::Engine;
                let auth = base64::engine::general_purpose::STANDARD.encode(format!("{email}:{token}"));
                let client = http::Http::new(store, vec![("authorization".into(), format!("Basic {auth}"))]);
                let site = input.get("site").and_then(Json::as_str);
                for issue in &mut b.issues {
                    for f in &mut issue.files {
                        f.file_id = client.copy_file_from(site, &f.url, &f.name, actor).await;
                    }
                }
                b.warnings.retain(|w| !w.starts_with("Attachments arrive as links"));
            }
            Ok(b)
        }
        "jira" => jira::fetch(store, input, actor).await,
        "github" => github::fetch(store, input, actor).await,
        "asana" => asana::fetch(store, input).await,
        "shortcut" => shortcut::fetch(store, input).await,
        "linear" => linear::fetch(store, input, actor).await,
        _ => {
            let ids: Vec<&str> = SOURCES.iter().map(|(id, _)| *id).collect();
            return Err(bad(format!("source must be one of {}", ids.join(", "))));
        }
    };
    out.map_err(|e| (StatusCode::BAD_GATEWAY, e))
}

/// Save a fetched bundle for review; returns the import id.
pub fn save(store: &Store, actor: &str, bundle: &Bundle) -> Result<String, Refusal> {
    let id = uuid();
    let ts = crate::time::format_ts(store.now_ms());
    store
        .with_conn(|c| {
            c.execute(
                "INSERT INTO imports (id, source, scope, status, actor_id, bundle, created_at) VALUES (?1, ?2, ?3, 'review', ?4, ?5, ?6)",
                params![id, bundle.source, bundle.scope, actor, serde_json::to_string(bundle).unwrap_or_default(), ts],
            )
        })
        .map_err(internal)?;
    Ok(id)
}

// ---- review --------------------------------------------------------------------------------

struct Row {
    source: String,
    scope: String,
    status: String,
    actor_id: Option<String>,
    team_id: Option<String>,
    created_team: bool,
    bundle: Bundle,
    options: Json,
    summary: Json,
    created_at: String,
    finished_ms: Option<i64>,
    undone_at: Option<String>,
    error: Option<String>,
}

fn load(c: &Connection, id: &str) -> rusqlite::Result<Option<Row>> {
    c.query_row(
        "SELECT source, scope, status, actor_id, team_id, created_team, bundle, options, summary, created_at, finished_ms, undone_at, error FROM imports WHERE id = ?1",
        [id],
        |r| {
            let bundle: String = r.get(6)?;
            let options: Option<String> = r.get(7)?;
            let summary: Option<String> = r.get(8)?;
            Ok(Row {
                source: r.get(0)?,
                scope: r.get(1)?,
                status: r.get(2)?,
                actor_id: r.get(3)?,
                team_id: r.get(4)?,
                created_team: r.get(5)?,
                bundle: serde_json::from_str(&bundle).unwrap_or_default(),
                options: options.and_then(|o| serde_json::from_str(&o).ok()).unwrap_or(Json::Null),
                summary: summary.and_then(|o| serde_json::from_str(&o).ok()).unwrap_or(Json::Null),
                created_at: r.get(9)?,
                finished_ms: r.get(10)?,
                undone_at: r.get(11)?,
                error: r.get(12)?,
            })
        },
    )
    .optional()
}

fn closed(i: &model::Issue) -> bool {
    matches!(i.state_type.as_str(), "completed" | "canceled")
}

fn stale(i: &model::Issue, now_ms: i64) -> bool {
    !closed(i) && i.updated_at.as_deref().or(i.created_at.as_deref()).and_then(crate::time::parse_ts).is_some_and(|t| now_ms - t > STALE_DAYS * crate::time::DAY_MS)
}

/// A workspace person who matches a source person: same email, else same handle, else same name.
fn match_person(c: &Connection, p: &model::Person) -> rusqlite::Result<Option<String>> {
    let base = "SELECT id FROM users WHERE kind = 'person' AND active = 1 AND departed_at IS NULL AND ";
    if let Some(e) = p.email.as_deref().and_then(crate::auth::normalize_email) {
        if let Some(id) = c.query_row(&format!("{base} lower(email) = ?1"), [&e], |r| r.get(0)).optional()? {
            return Ok(Some(id));
        }
    }
    if let Some(h) = p.handle.as_deref().filter(|h| !h.is_empty()) {
        if let Some(id) = c.query_row(&format!("{base} lower(handle) = lower(?1)"), [h], |r| r.get(0)).optional()? {
            return Ok(Some(id));
        }
    }
    c.query_row(&format!("{base} lower(name) = lower(?1)"), [p.name.trim()], |r| r.get(0)).optional()
}

/// Existing rows an earlier, not undone, import from `scope` into `team` created, by
/// (entity, source id).
fn previous(c: &Connection, scope: &str, team: &str, now: i64) -> rusqlite::Result<HashMap<(String, String), String>> {
    let mut stmt = c.prepare(
        "SELECT ii.entity, ii.external_id, ii.entity_id FROM import_items ii JOIN imports im ON im.id = ii.import_id
         WHERE ((im.scope = ?1 AND im.team_id = ?2) OR EXISTS (SELECT 1 FROM import_parts ip WHERE ip.import_id = im.id AND ip.scope = ?1 AND ip.team_id = ?2))
           AND im.undone_at IS NULL AND im.status = 'done'",
    )?;
    let rows = stmt.query_map(params![scope, team], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
    let mut out = HashMap::new();
    for row in rows {
        let (entity, ext, id) = row?;
        if entity == "private_views" {
            if private_views::waiting(c, &id, now)? || c.query_row("SELECT EXISTS(SELECT 1 FROM views WHERE id=?1)", [&id], |r| r.get::<_,bool>(0))? {
                out.insert(("views".into(), ext), id);
            }
            continue;
        }
        let Some(e) = crate::schema::entity(&entity) else { continue };
        let exists: bool = c.query_row(&format!("SELECT COUNT(*) > 0 FROM {} WHERE id = ?1", e.name), [&id], |r| r.get(0))?;
        if exists {
            out.insert((entity, ext), id);
        }
    }
    Ok(out)
}

/// Where an earlier, not undone, import put each further team, by its source key.
fn earlier_teams(c: &Connection, b: &Bundle) -> rusqlite::Result<HashMap<String, (String, String, String)>> {
    let mut out = HashMap::new();
    for part in &b.more_teams {
        let found = c
            .query_row(
                "SELECT t.id, t.key, t.name FROM imports im LEFT JOIN import_parts ip ON ip.import_id = im.id AND ip.scope = ?1
                 JOIN teams t ON t.id = COALESCE(ip.team_id, CASE WHEN im.scope = ?1 THEN im.team_id END)
                 WHERE im.status = 'done' AND im.undone_at IS NULL AND t.deleted_at IS NULL AND t.retired_at IS NULL
                 ORDER BY im.finished_ms DESC LIMIT 1",
                [&part.scope],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let (Some(key), Some(team)) = (&part.team_key, found) {
            out.insert(key.to_uppercase(), team);
        }
    }
    Ok(out)
}

/// Whether some earlier, not undone, import brought this item in, whatever team it was for: a
/// page of the whole source workspace comes with every team of it.
fn brought_before(c: &Connection, entity: &str, ext: &str) -> rusqlite::Result<bool> {
    let Some(e) = crate::schema::entity(entity) else { return Ok(false) };
    c.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM import_items ii JOIN imports im ON im.id = ii.import_id JOIN {} r ON r.id = ii.entity_id
             WHERE ii.entity = ?1 AND ii.external_id = ?2 AND im.undone_at IS NULL AND im.status = 'done')",
            e.name
        ),
        [entity, ext],
        |r| r.get(0),
    )
}

/// The items earlier imports brought in, as `coverage` names them.
fn already_here(c: &Connection, b: &Bundle, prev: &HashMap<(String, String), String>) -> rusqlite::Result<HashSet<(String, String)>> {
    let mut out: HashSet<(String, String)> = prev
        .keys()
        .map(|(entity, ext)| {
            let kind = match entity.as_str() {
                "project_templates" | "document_templates" => "templates",
                other => other,
            };
            (kind.to_string(), ext.clone())
        })
        .collect();
    for d in b.docs.iter().filter(|d| d.workspace) {
        if brought_before(c, "documents", &d.id)? {
            out.insert(("documents".into(), d.id.clone()));
        }
    }
    // Labels are remembered by team and name. Relations have no row of their own.
    let made: HashSet<&str> = prev.keys().filter(|(e, _)| e == "labels").filter_map(|(_, ext)| ext.split_once('/').map(|(_, name)| name)).collect();
    let issues = |id: &str| prev.contains_key(&("issues".to_string(), id.to_string()));
    out.extend(b.relations.iter().filter(|r| issues(&r.from) && issues(&r.to)).map(|r| ("relations".to_string(), coverage::relation_id(r))));
    for part in std::iter::once(b).chain(&b.more_teams) {
        for l in &part.labels {
            let there = |name: &str| if l.group { made.iter().any(|m| m.strip_suffix(name).is_some_and(|rest| rest.ends_with('/'))) } else { made.contains(name) };
            if there(&labels::key(&l.name)) {
                out.insert(("labels".into(), l.id.clone()));
            }
        }
    }
    Ok(out)
}

fn undo_until(created_ms: Option<i64>) -> Option<String> {
    created_ms.map(|ms| crate::time::format_ts(ms + UNDO_DAYS * crate::time::DAY_MS))
}

// Review bundles contain issue titles and member data outside normal sync
// scoping. Only the importing admin may open or act on a private review.
// Older Linear bundles have unknown visibility and get the same protection.
fn check_reader(row: &Row, actor: &str) -> Result<(), Refusal> {
    if row.actor_id.as_deref() != Some(actor) && row.source == "linear"
        && std::iter::once(&row.bundle).chain(&row.bundle.more_teams)
            .any(|b| !b.tabs.is_empty() || b.views.iter().any(|v| v.display["personalTeamTab"] == true)
                || b.workflow.as_ref().and_then(|w| w.visibility.as_deref()) != Some("public"))
    {
        return Err((StatusCode::NOT_FOUND, "no such import".into()));
    }
    Ok(())
}

/// The review: what came back and what the run would do with it. `team` (optional) marks the
/// issues an earlier import into that team already brought in.
pub fn review(store: &Store, id: &str, team: Option<&str>) -> Result<Json, Refusal> {
    review_for(store, id, team, &HashMap::new(), None)
}

/// `more`: the existing teams further source teams go to, by source key.
fn review_for(store: &Store, id: &str, team: Option<&str>, more: &HashMap<String, String>, actor: Option<&str>) -> Result<Json, Refusal> {
    let now = store.now_ms();
    store
        .with_conn(|c| -> rusqlite::Result<Result<Json, Refusal>> {
            let Some(row) = load(c, id)? else { return Ok(Err((StatusCode::NOT_FOUND, "no such import".into()))) };
            if let Some(actor) = actor && let Err(e) = check_reader(&row, actor) {
                return Ok(Err(e));
            }
            let b = &row.bundle;
            let target = team.map(str::to_string).or(row.team_id.clone());
            let prev = match &target {
                Some(t) if row.status == "review" => previous(c, &row.scope, t, store.now_ms())?,
                _ => HashMap::new(),
            };
            let mut prev = prev;
            for part in b.more_teams.iter().filter(|_| row.status == "review") {
                if let Some(t) = part.team_key.as_ref().and_then(|k| more.get(&k.to_uppercase())) {
                    prev.extend(previous(c, &part.scope, t, store.now_ms())?);
                }
            }
            let earlier_teams = if row.status == "review" { earlier_teams(c, b)? } else { HashMap::new() };
            // The client sends the IDs selected from this review as one allow-list for
            // the entire run. Every team must participate in that selection.
            let teams = || std::iter::once(b).chain(b.more_teams.iter());
            let all_issues = || teams().flat_map(|part| part.issues.iter());
            let mut uses: HashMap<&str, usize> = HashMap::new();
            for i in all_issues() {
                let mut who: HashSet<&str> = HashSet::new();
                who.extend(i.assignee.as_deref());
                who.extend(i.creator.as_deref());
                who.extend(i.comments.iter().filter_map(|c| c.author.as_deref()));
                for p in who {
                    *uses.entry(p).or_default() += 1;
                }
            }
            let mut people = vec![];
            for p in &b.people {
                let suggestion = match match_person(c, p)? {
                    Some(user) => json!({ "action": "member", "user_id": user }),
                    // Nobody invites a closed account or an app by accepting the suggestion.
                    None if p.inactive => json!({ "action": "skip" }),
                    None => match p.email.as_deref().and_then(crate::auth::normalize_email) {
                        Some(e) => json!({ "action": "invite", "email": e }),
                        None => json!({ "action": "skip" }),
                    },
                };
                people.push(json!({ "id": p.id, "name": p.name, "email": p.email, "handle": p.handle, "role": p.role, "issues": uses.get(p.id.as_str()).copied().unwrap_or(0), "suggestion": suggestion }));
            }
            let mut labels: Vec<&str> = all_issues().flat_map(|i| i.labels.iter().map(String::as_str)).collect();
            labels.extend(teams().flat_map(|t| t.templates.iter()).flat_map(|t| t.labels.iter().map(String::as_str)));
            labels.extend(teams().flat_map(|t| t.labels.iter()).filter(|l| !l.group).map(|l| l.name.as_str()));
            let label_groups: HashSet<String> = teams().flat_map(|t| t.labels.iter()).filter(|l| l.group).map(|l| labels::key(&l.name)).collect();
            labels.sort_by_key(|l| l.to_lowercase());
            labels.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            let issues: Vec<Json> = all_issues()
                .map(|i| {
                    json!({
                        "id": i.id, "key": i.key, "title": i.title, "state": i.state, "state_type": i.state_type,
                        "closed": closed(i), "stale": stale(i, now), "archived": i.archived, "updated_at": i.updated_at,
                        "already_imported": prev.contains_key(&("issues".to_string(), i.id.clone())),
                    })
                })
                .collect();
            let count = |f: &dyn Fn(&model::Issue) -> bool| all_issues().filter(|i| f(i)).count();
            let finished = row.finished_ms;
            let can_undo = row.status == "done" && finished.is_some_and(|f| now - f < UNDO_DAYS * crate::time::DAY_MS);
            let team_row: Option<(String, String)> = match &row.team_id {
                Some(t) => c.query_row("SELECT key, name FROM teams WHERE id = ?1", [t], |r| Ok((r.get(0)?, r.get(1)?))).optional()?,
                None => None,
            };
            let counts = json!({
                "issues": issues.len(),
                "open": count(&|i| !closed(i)),
                "closed": count(&|i| closed(i)),
                "stale": count(&|i| stale(i, now)),
                "archived": count(&|i| i.archived),
                "comments": all_issues().map(|i| i.comments.len()).sum::<usize>(),
                "files": all_issues().map(|i| i.files.len()).sum::<usize>(),
                "sub_issues": count(&|i| i.parent.is_some()),
                "labels": labels.len() + label_groups.len(),
                "label_groups": label_groups.len(),
                "people": b.people.len(),
                "projects": teams().map(|t| t.projects.len()).sum::<usize>(),
                "archived_projects": teams().flat_map(|t| &t.projects).filter(|p| p.archived_at.is_some()).count(),
                "cycles": teams().map(|t| t.cycles.len()).sum::<usize>(),
                "documents": b.docs.len(),
                "document_versions": b.docs.iter().map(|d| d.revisions.len()).sum::<usize>(),
                "discussion_comments": b.docs.iter().map(|d| d.comments.len()).sum::<usize>()
                    + teams().flat_map(|t| t.projects.iter()).map(|p| p.comments.len() + p.updates.iter().map(|u| u.comments.len()).sum::<usize>()).sum::<usize>()
                    + b.initiatives.iter().map(|i| i.comments.len() + i.updates.iter().map(|u| u.comments.len()).sum::<usize>()).sum::<usize>(),
                "initiative_updates": b.initiatives.iter().map(|i| i.updates.len()).sum::<usize>(),
                "templates": teams().map(|t| t.templates.len()).sum::<usize>(),
                "shared_boards": teams().flat_map(|t| &t.views).filter(|v| !v.project_view && !v.initiative_view && v.private_owner.is_none() && v.display["layout"] == "board").count(),
                "initiative_views": b.views.iter().filter(|v| v.initiative_view && v.private_owner.is_none()).count(),
                "private_initiative_views": b.views.iter().filter(|v| v.initiative_view && v.private_owner.is_some()).count(),
                "project_views": teams().flat_map(|t| &t.views).filter(|v| v.project_view && v.private_owner.is_none()).count(),
                "private_project_views": teams().flat_map(|t| &t.views).filter(|v| v.project_view && v.private_owner.is_some()).count(),
                "workspace_views": b.views.iter().filter(|v| v.workspace && v.private_owner.is_none()).count(),
                "private_team_tabs": teams().flat_map(|t| &t.views).filter(|v| v.private_owner.is_some() && v.display["personalTeamTab"] == true).count(),
                "private_views": teams().flat_map(|t| &t.views).filter(|v| v.private_owner.is_some()).count(),
                "views": teams().map(|t| t.views.len()).sum::<usize>(),
                "initiatives": b.initiatives.len(),
                "relations": b.relations.len(),
                "already_imported": prev.keys().filter(|(e, _)| e == "issues").count(),
            });
            Ok(Ok(json!({
                "id": id,
                "source": row.source,
                "source_name": SOURCES.iter().find(|(s, _)| *s == row.source).map(|(_, n)| *n).unwrap_or(row.source.as_str()),
                "scope": row.scope,
                "status": row.status,
                "actor_id": row.actor_id,
                "created_at": row.created_at,
                "error": row.error,
                "suggested_team": { "name": b.team_name, "key": b.team_key },
                // Further teams the same run brings (each into a new team with its own key unless
                // `more_teams` says otherwise).
                "workflows": teams().filter_map(|t| t.workflow.as_ref().map(|w| {
                    let mut row = w.preview();
                    row["key"] = json!(t.team_key);
                    row
                })).collect::<Vec<_>>(),
                "more_teams": b.more_teams.iter().map(|t| json!({ "name": t.team_name, "key": t.team_key, "issues": t.issues.len(), "projects": t.projects.len(), "cycles": t.cycles.len(), "views": t.views.len(), "templates": t.templates.len(),
                    // The team an earlier import made of it: run into it again to add what is new.
                    "earlier_team": t.team_key.as_ref().and_then(|k| earlier_teams.get(&k.to_uppercase())).map(|(id, key, name)| json!({ "id": id, "key": key, "name": name })),
                })).collect::<Vec<_>>(),
                "team_id": row.team_id,
                "team": team_row.map(|(k, n)| json!({ "key": k, "name": n })),
                "created_team": row.created_team,
                "tab_review": (row.status == "review").then(|| linear::tabs::review(b)),
                "counts": counts,
                // Only Linear's adapter notes what it leaves behind.
                "coverage": if b.source != "linear" { Json::Null } else if row.status == "review" { coverage::preview(b, &already_here(c, b, &prev)?) } else { row.summary["coverage"].clone() },
                "labels": labels,
                "projects": teams().flat_map(|t| t.projects.iter()).map(|p| json!({ "id": p.id, "name": p.name })).collect::<Vec<_>>(),
                "people": people,
                "issues": issues,
                "warnings": b.warnings,
                "options": row.options,
                "summary": row.summary,
                "can_undo": can_undo,
                "undo_until": if row.status == "done" { undo_until(finished) } else { None },
                "undone_at": row.undone_at,
            })))
        })
        .map_err(internal)?
}

/// Every import, newest first, without the issue lists.
pub fn list(store: &Store) -> Result<Json, Refusal> {
    list_for(store, None)
}

fn list_for(store: &Store, actor: Option<&str>) -> Result<Json, Refusal> {
    let ids: Vec<String> = store
        .with_conn(|c| {
            let mut stmt = c.prepare("SELECT id FROM imports ORDER BY created_at DESC, rowid DESC LIMIT 100")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<String>>>()
        })
        .map_err(internal)?;
    let mut out = vec![];
    for id in ids {
        let mut r = match review_for(store, &id, None, &HashMap::new(), actor) {
            Err((StatusCode::NOT_FOUND, _)) => continue,
            result => result?,
        };
        if let Some(o) = r.as_object_mut() {
            for k in ["issues", "people", "labels", "projects", "tab_review"] {
                o.remove(k);
            }
        }
        out.push(r);
    }
    Ok(json!({ "imports": out, "sources": SOURCES.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>(), "undo_days": UNDO_DAYS, "stale_days": STALE_DAYS }))
}

// ---- run -----------------------------------------------------------------------------------

/// What the run step chose.
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub team_id: Option<String>,
    pub new_team: Option<(String, String)>,
    /// `open` or `all`.
    pub include: String,
    /// `archive`, `skip` or `keep`.
    pub stale: String,
    /// `keep` or `archive`.
    pub closed: String,
    pub issue_ids: Option<HashSet<String>>,
    pub tab_targets: HashMap<String, String>,
    /// Source person id -> (`member` / `invite` / `skip`, user id or email).
    pub users: HashMap<String, (String, Option<String>)>,
    pub keep_numbers: bool,
    pub migration_label: bool,
    /// Where each further team of the run goes, by its source key: an existing team (`team_id`)
    /// or a new one (`new_team: {name, key}`). A team left out becomes a new team with the
    /// source's name and key.
    pub more_teams: HashMap<String, (Option<String>, Option<(String, String)>)>,
}

impl Options {
    pub fn parse(o: &Map<String, Json>) -> Result<Self, Refusal> {
        let text = |k: &str| o.get(k).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        let pick = |k: &str, allowed: &[&str], default: &str| -> Result<String, Refusal> {
            let v = text(k).unwrap_or_else(|| default.to_string());
            if allowed.contains(&v.as_str()) { Ok(v) } else { Err(bad(format!("{k} must be one of {}", allowed.join(", ")))) }
        };
        let new_team = match o.get("new_team") {
            Some(Json::Object(t)) => {
                let name = t.get("name").and_then(Json::as_str).map(str::trim).unwrap_or_default().to_string();
                let key = t.get("key").and_then(Json::as_str).map(str::trim).unwrap_or_default().to_uppercase();
                if name.is_empty() || key.is_empty() {
                    return Err(bad("a new team needs a name and a key"));
                }
                Some((name, key))
            }
            _ => None,
        };
        let team_id = text("team_id");
        if team_id.is_none() && new_team.is_none() {
            return Err(bad("choose an existing team (team_id) or a new one (new_team: {name, key})"));
        }
        let mut users = HashMap::new();
        if let Some(Json::Object(u)) = o.get("users") {
            for (pid, choice) in u {
                let action = choice["action"].as_str().unwrap_or("skip").to_string();
                if !["member", "invite", "skip"].contains(&action.as_str()) {
                    return Err(bad("each user's action must be member, invite or skip"));
                }
                let target = choice["user_id"].as_str().or(choice["email"].as_str()).map(str::to_string);
                if action != "skip" && target.is_none() {
                    return Err(bad(format!("say which member or which email for {pid}")));
                }
                users.insert(pid.clone(), (action, target));
            }
        }
        let mut more_teams = HashMap::new();
        if let Some(Json::Object(t)) = o.get("more_teams") {
            for (key, choice) in t {
                let existing = choice["team_id"].as_str().map(str::to_string);
                let new = match &choice["new_team"] {
                    Json::Object(n) => {
                        let name = n.get("name").and_then(Json::as_str).map(str::trim).unwrap_or_default().to_string();
                        let k = n.get("key").and_then(Json::as_str).map(str::trim).unwrap_or_default().to_uppercase();
                        if name.is_empty() || k.is_empty() {
                            return Err(bad(format!("the new team for {key} needs a name and a key")));
                        }
                        Some((name, k))
                    }
                    _ => None,
                };
                if existing.is_none() && new.is_none() {
                    return Err(bad(format!("choose an existing team (team_id) or a new one (new_team) for {key}")));
                }
                more_teams.insert(key.to_uppercase(), (existing, new));
            }
        }
        let tab_targets = match o.get("tab_targets") {
            None => HashMap::new(),
            Some(value) => serde_json::from_value(value.clone()).map_err(|_| bad("Choose a page for each selected tab."))?,
        };
        Ok(Options {
            tab_targets,
            more_teams,
            team_id,
            new_team,
            include: pick("include", &["open", "all"], "all")?,
            stale: pick("stale", &["archive", "skip", "keep"], "archive")?,
            closed: pick("closed", &["keep", "archive"], "keep")?,
            issue_ids: o.get("issue_ids").and_then(Json::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()),
            users,
            keep_numbers: o.get("keep_numbers").and_then(Json::as_bool).unwrap_or(false),
            migration_label: o.get("migration_label").and_then(Json::as_bool).unwrap_or(true),
        })
    }

    fn to_json(&self) -> Json {
        json!({
            "team_id": self.team_id, "new_team": self.new_team.as_ref().map(|(n, k)| json!({ "name": n, "key": k })),
            "include": self.include, "stale": self.stale, "closed": self.closed,
            "tab_targets": self.tab_targets,
            "issue_ids": self.issue_ids.as_ref().map(|s| { let mut v: Vec<&String> = s.iter().collect(); v.sort(); v }),
            "users": self.users.iter().map(|(k, (a, t))| (k.clone(), json!({ "action": a, "target": t }))).collect::<Map<String, Json>>(),
            "keep_numbers": self.keep_numbers, "migration_label": self.migration_label,
            "more_teams": self.more_teams.iter().map(|(k, (t, n))| (k.clone(), json!({ "team_id": t, "new_team": n.as_ref().map(|(n, k)| json!({ "name": n, "key": k })) }))).collect::<Map<String, Json>>(),
        })
    }
}

/// How a source person ends up.
#[derive(Clone, Debug)]
enum Who {
    Member(String),
    /// Invited by email: assignments wait for them; authored text names them.
    Invited(String, String),
    /// Not a member: their name is kept on what they wrote.
    External(String),
}

/// Pick the nearest value a team's estimate scale allows (ties go up).
fn snap(v: f64, allowed: &[i64]) -> Option<i64> {
    allowed.iter().copied().min_by(|a, b| {
        let (da, db) = ((*a as f64 - v).abs(), (*b as f64 - v).abs());
        da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal).then(b.cmp(a))
    })
}

fn allowed_estimates(c: &Connection, team: &str, enabling: bool) -> rusqlite::Result<Vec<i64>> {
    let (on, scale, extended, zero): (bool, String, bool, bool) =
        c.query_row("SELECT estimates_enabled, estimate_scale, estimate_extended, estimate_allow_zero FROM teams WHERE id = ?1", [team], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
    let (scale, extended, zero) = if enabling && !on { ("fibonacci".to_string(), true, true) } else { (scale, extended, zero) };
    let scales = crate::store::workflow::ESTIMATE_SCALES;
    let (_, base, ext) = scales.iter().find(|(n, _, _)| *n == scale).unwrap_or(&scales[0]);
    let mut v = vec![];
    if zero {
        v.push(0);
    }
    v.extend_from_slice(base);
    if extended {
        v.extend_from_slice(ext);
    }
    Ok(v)
}

/// Run a reviewed import. Returns the finished import (as `review`).
pub fn run(store: &Store, id: &str, actor: &str, opts: &Options) -> Result<Json, Refusal> {
    run_inviting(store, id, actor, opts).map(|(j, _)| j)
}

/// `run`, also returning the invites it created with their codes, for the caller to send.
pub fn run_inviting(store: &Store, id: &str, actor: &str, opts: &Options) -> Result<(Json, Vec<NewInvite>), Refusal> {
    let row = store.with_conn(|c| load(c, id)).map_err(internal)?.ok_or((StatusCode::NOT_FOUND, "no such import".to_string()))?;
    check_reader(&row, actor)?;
    let mut b = row.bundle;
    linear::tabs::select(&mut b, &opts.tab_targets).map_err(bad)?;
    // Claim the run: only one caller moves it from review to running, so two runs at once
    // can't both import.
    let claimed = store.with_conn(|c| c.execute("UPDATE imports SET status = 'running', error = NULL WHERE id = ?1 AND status = 'review'", [id])).map_err(internal)?;
    if claimed != 1 {
        let status = store.with_conn(|c| c.query_row("SELECT status FROM imports WHERE id = ?1", [id], |r| r.get::<_, String>(0))).unwrap_or(row.status);
        return Err((StatusCode::CONFLICT, format!("this import is {status}; start a new one to import again")));
    }
    let release = |store: &Store, e: Refusal| -> Refusal {
        let _ = store.with_conn(|c| c.execute("UPDATE imports SET status = 'review', error = ?1 WHERE id = ?2 AND status = 'running'", params![e.1, id]));
        e
    };
    team_access::preflight(store, &b, opts, actor).map_err(|e| release(store, e))?;
    let now = store.now_ms();
    let ts = crate::time::format_ts(now);

    // Existing workflows stay intact. A new team and its statuses are one sync batch.
    let (team, created_team) = match (&opts.team_id, &opts.new_team) {
        (Some(t), _) => {
            let ok: bool = store.with_conn(|c| c.query_row("SELECT COUNT(*) > 0 FROM teams WHERE id = ?1 AND deleted_at IS NULL AND retired_at IS NULL", [t], |r| r.get(0))).map_err(|e| release(store, internal(e)))?;
            if !ok {
                return Err(release(store, bad("that team does not exist")));
            }
            (t.clone(), false)
        }
        (None, Some((name, key))) => {
            let tid = uuid();
            store.mutate_connector(actor, CLIENT_ID, &linear::workflow::create_team(&b, &tid, name, key)).map_err(|e| release(store, bad(e.message)))?;
            (tid, true)
        }
        (None, None) => return Err(release(store, bad("choose a team"))),
    };
    // From here on, a failure must not leave a half-made new team behind.
    let cleanup = |e: Refusal| -> Refusal {
        if created_team {
            let _ = store.with_conn(|c| c.execute("UPDATE teams SET deleted_at = ?1 WHERE id = ?2 AND NOT EXISTS (SELECT 1 FROM issues WHERE team_id = ?2)", params![ts, team]));
        }
        e
    };
    // Further teams of the run first, so the first team's pages, initiatives and relations can
    // point at their projects and issues. A failure takes back what the run wrote so far.
    let mut parts: Vec<(Json, String, bool)> = vec![]; // (summary, team, created)
    let mut new_invites: Vec<NewInvite> = vec![];
    let undo_parts = |store: &Store, parts: &[(Json, String, bool)]| {
        let _ = remove_items(store, id, actor);
        for (_, t, created) in parts {
            if *created {
                let _ = store.with_conn(|c| c.execute("UPDATE teams SET deleted_at = ?1 WHERE id = ?2 AND NOT EXISTS (SELECT 1 FROM issues WHERE team_id = ?2)", params![ts, t]));
            }
        }
    };
    let mut workspace = linear_views::Workspace::default();
    // Workspace labels before any team's, so every team finds them.
    let existing: Vec<&str> = opts.team_id.iter().chain(opts.more_teams.values().filter_map(|(t, _)| t.as_ref())).map(String::as_str).collect();
    let (own, shared_labels, retire) = match labels::workspace(store, id, actor, &b, &existing, &mut workspace.outcome) {
        Ok((own, created, retire)) => (own.into_iter().cloned().collect(), created, retire),
        Err(e) => {
            undo_parts(store, &parts);
            return Err(release(store, cleanup(e)));
        }
    };
    (workspace.labels, workspace.retire) = (own, retire);
    workspace.several = !b.more_teams.is_empty();
    let mut before = HashMap::new();
    for part in &b.more_teams {
        let key = part.team_key.clone().unwrap_or_default().to_uppercase();
        let choice = opts.more_teams.get(&key).cloned().unwrap_or((None, Some((part.team_name.clone().unwrap_or_else(|| key.clone()), key.clone()))));
        let resolved = match choice {
            (Some(t), _) => {
                let ok: bool = store.with_conn(|c| c.query_row("SELECT COUNT(*) > 0 FROM teams WHERE id = ?1 AND deleted_at IS NULL AND retired_at IS NULL", [&t], |r| r.get(0))).unwrap_or(false);
                if ok { Ok((t, false)) } else { Err(bad(format!("the team chosen for {key} does not exist"))) }
            }
            (None, Some((name, k))) => {
                let tid = uuid();
                match store.mutate_connector(actor, CLIENT_ID, &linear::workflow::create_team(part, &tid, &name, &k)) {
                    Ok(_) => Ok((tid, true)),
                    Err(e) => Err(bad(format!("team {k}: {}", e.message))),
                }
            }
            (None, None) => Err(bad(format!("choose a team for {key}"))),
        };
        let (pt, created) = match resolved {
            Ok(x) => x,
            Err(e) => {
                undo_parts(store, &parts);
                return Err(release(store, cleanup(e)));
            }
        };
        let mut pb = part.clone();
        pb.people = b.people.clone();
        before.extend(store.with_conn(|c| previous(c, &part.scope, &pt, now)).map_err(|e| {
            undo_parts(store, &parts);
            release(store, cleanup(internal(e)))
        })?);
        match run_into(store, id, actor, opts, &pb, &pt, created, now, None, &mut workspace) {
            Ok((sum, inv)) => {
                new_invites.extend(inv);
                let _ = store.with_conn(|c| c.execute("INSERT OR REPLACE INTO import_parts (import_id, scope, team_id) VALUES (?1, ?2, ?3)", params![id, part.scope, pt]));
                parts.push((sum, pt, created));
            }
            Err(e) => {
                parts.push((Json::Null, pt, created));
                undo_parts(store, &parts);
                return Err(release(store, cleanup(e)));
            }
        }
    }
    let extra = Elsewhere { run: store.with_conn(|c| items_of(c, id)).map_err(|e| release(store, internal(e)))?, before };
    let result = run_into(store, id, actor, opts, &b, &team, created_team, now, Some(&extra), &mut workspace);
    let (mut summary, main_invites) = match result {
        Ok(s) => s,
        Err(e) => {
            undo_parts(store, &parts);
            return Err(release(store, cleanup(e)));
        }
    };
    if let Err(e) = labels::archive(store, actor, &workspace.retire) {
        undo_parts(store, &parts);
        return Err(release(store, cleanup(e)));
    }
    new_invites.extend(main_invites);
    if !parts.is_empty() {
        let team_line = |t: &str, sum: &Json| -> Json {
            let (k, n) = store.with_conn(|c| c.query_row("SELECT key, name FROM teams WHERE id = ?1", [t], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))).unwrap_or_default();
            json!({ "team_id": t, "key": k, "name": n, "issues": sum["issues"] })
        };
        let mut teams = vec![team_line(&team, &summary)];
        if let Json::Object(main) = &mut summary {
            for (sum, t, _) in &parts {
                teams.push(team_line(t, sum));
                for (k, v) in sum.as_object().into_iter().flatten() {
                    match (main.get_mut(k), v) {
                        (Some(Json::Number(a)), Json::Number(b)) => *main.get_mut(k).unwrap() = json!(a.as_i64().unwrap_or(0) + b.as_i64().unwrap_or(0)),
                        (Some(Json::Array(a)), Json::Array(b)) => {
                            for x in b {
                                if !a.contains(x) {
                                    a.push(x.clone());
                                }
                            }
                        }
                        (Some(Json::String(a)), Json::String(b)) if k == "warning" && a != b => {
                            let combined = format!("{a} {b}");
                            main.insert(k.clone(), json!(combined));
                        }
                        (None, v) => {
                            main.insert(k.clone(), v.clone());
                        }
                        _ => {}
                    }
                }
            }
            main.insert("teams".into(), json!(teams));
            let created = std::iter::once((&team, created_team)).chain(parts.iter().map(|(_, t, new)| (t, *new)))
                .filter_map(|(t, new)| new.then_some(t.as_str())).collect();
            match linear::hierarchy::attach(store, actor, id, &b, &workspace.destinations, &created) {
                Ok(0) => {}
                Ok(n) => { main.insert("subteams".into(), json!(n)); }
                Err(reason) => {
                    let prior = main.get("warning").and_then(Json::as_str).unwrap_or_default();
                    main.insert("warning".into(), json!(format!("{prior} Teams were imported separately. {reason}").trim()));
                }
            }
        }
    }
    if shared_labels > 0 {
        summary["labels"] = json!(summary["labels"].as_i64().unwrap_or(0) + shared_labels as i64);
    }
    if b.source == "linear" {
        summary["coverage"] = workspace.outcome.report(&b);
    }
    store
        .with_conn(|c| {
            c.execute(
                "UPDATE imports SET status = 'done', team_id = ?1, created_team = ?2, options = ?3, summary = ?4, finished_at = ?5, finished_ms = ?6, error = NULL WHERE id = ?7",
                params![team, created_team, opts.to_json().to_string(), summary.to_string(), ts, now, id],
            )
        })
        .map_err(internal)?;
    let _ = store.with_conn(|c| {
        crate::audit::log(c, &crate::audit::Origin::default(), now, "workspace.import", Some(actor), Some(("import", id)), json!({ "source": b.source, "team_id": team, "summary": summary }))
    });
    Ok((review(store, id, None)?, new_invites))
}

/// Discussion comments under one page, project, initiative or update: threads first so replies
/// can point at them. Authors and dates are stamped later with the rest of the run.
#[allow(clippy::too_many_arguments)]
fn thread<'a>(muts: &mut Vec<Mutation>, items: &mut Vec<(&'static str, String, String)>, discussed: &mut Vec<(String, &'a model::Comment)>, field: &str, parent: &str, scope: &str, comments: &'a [model::Comment]) {
    let mut list: Vec<&model::Comment> = comments.iter().collect();
    list.sort_by(|a, c| a.parent.is_some().cmp(&c.parent.is_some()).then(a.created_at.cmp(&c.created_at)));
    let mut local: HashMap<&str, String> = HashMap::new();
    for c in list {
        let cid = uuid();
        let mut data = json!({ field: parent, "body": if c.body.trim().is_empty() { "(empty)" } else { c.body.as_str() } });
        if let Some(pc) = c.parent.as_deref().and_then(|p| local.get(p)) {
            data["parent_id"] = json!(pc);
        }
        local.insert(c.id.as_str(), cid.clone());
        muts.push(m("comments", &cid, "create", data));
        items.push(("comments", format!("{scope}/{}", c.id), cid.clone()));
        discussed.push((cid, c));
    }
}

/// What this import already wrote (earlier parts of the same run), by (entity, source id).
fn items_of(c: &Connection, import_id: &str) -> rusqlite::Result<HashMap<(String, String), String>> {
    let mut s = c.prepare("SELECT entity, external_id, entity_id FROM import_items WHERE import_id = ?1")?;
    let rows = s.query_map([import_id], |r| Ok(((r.get::<_, String>(0)?, r.get::<_, String>(1)?), r.get::<_, String>(2)?)))?;
    rows.collect()
}

/// What the other teams of a run brought in: by this run, and by earlier imports into them.
struct Elsewhere {
    run: HashMap<(String, String), String>,
    before: HashMap<(String, String), String>,
}

/// Projects and initiatives that end this batch in the archive. An archived one refuses every
/// write, its pages and links included, so new ones are archived last, and one that is there
/// already is opened for the length of the transaction and put back as it was.
#[derive(Default)]
struct Archive {
    /// (table, id, archived_at, auto_archived_at, updated_at): `None` keeps what the batch wrote.
    rows: Vec<(&'static crate::schema::Entity, String, String, Option<String>, Option<String>)>,
    seen: HashSet<String>,
}

impl Archive {
    fn created(&mut self, entity: &'static crate::schema::Entity, id: &str, at: &str) {
        self.rows.push((entity, id.into(), at.into(), None, None));
    }

    /// Make `id` writable. False when it sits in Tangent's trash.
    fn open(&mut self, c: &Connection, entity: &'static crate::schema::Entity, id: &str, muts: &mut Vec<Mutation>) -> rusqlite::Result<bool> {
        // Rows of this batch are not in the database yet, and are open until it ends.
        let Some(row) = crate::store::read_row(c, entity, id)? else { return Ok(true) };
        if row["deleted_at"].is_string() {
            return Ok(false);
        }
        if let Some(at) = row["archived_at"].as_str().filter(|_| self.seen.insert(id.to_string())) {
            let text = |k: &str| row[k].as_str().map(str::to_string);
            self.rows.push((entity, id.into(), at.into(), text("auto_archived_at"), text("updated_at")));
            muts.push(m(entity.name, id, "update", json!({ "archived_at": null })));
        }
        Ok(true)
    }

    fn close(&self, tx: &rusqlite::Transaction<'_>, ctx: &mut crate::store::Ctx<'_>) -> rusqlite::Result<()> {
        for (entity, id, at, auto, updated) in &self.rows {
            tx.execute(&format!("UPDATE {} SET archived_at = ?1, updated_at = COALESCE(?2, updated_at) WHERE id = ?3", entity.name), params![at, updated, id])?;
            if auto.is_some() {
                tx.execute("UPDATE projects SET auto_archived_at = ?1 WHERE id = ?2", params![auto, id])?;
            }
            record(tx, ctx, entity, id, None)?;
        }
        Ok(())
    }
}

/// The Tangent role an invite gets from a source role.
fn invite_role(role: Option<&str>) -> &'static str {
    if role == Some("guest") { "guest" } else { "member" }
}

#[allow(clippy::too_many_arguments)]
fn run_into(store: &Store, import_id: &str, actor: &str, opts: &Options, b: &Bundle, team: &str, created_team: bool, now: i64, extra: Option<&Elsewhere>, workspace: &mut linear_views::Workspace) -> Result<(Json, Vec<NewInvite>), Refusal> {
    let private = b.source == "linear" && store.with_conn(|c| crate::access::team_is_private(c, team)).map_err(internal)?;
    if b.workflow.as_ref().is_some_and(|w| w.private()) && !private {
        return Err(bad("The destination must remain private."));
    }
    if let Some(key) = &b.team_key {
        workspace.destinations.insert(key.clone(), team.to_owned());
    }
    let extra_id = |entity: &str, ext: &str| {
        let (extra, key) = (extra?, (entity.to_string(), ext.to_string()));
        extra.run.get(&key).or_else(|| extra.before.get(&key)).cloned()
    };
    // Written by this run for one of its other teams.
    let in_this_run = |entity: &str, ext: &str| extra.is_some_and(|e| e.run.contains_key(&(entity.to_string(), ext.to_string())));
    let mut outcome = std::mem::take(&mut workspace.outcome);
    let prev = store.with_conn(|c| previous(c, &b.scope, team, now)).map_err(internal)?;

    // 1. Which issues: chosen, open-only or all, stale ones archived / skipped / kept, and
    //    whatever an earlier import into this team already brought in skipped.
    let mut chosen: Vec<&model::Issue> = vec![];
    let mut archive: HashSet<String> = HashSet::new();
    let (mut skipped_existing, mut skipped_stale, mut skipped_closed) = (0, 0, 0);
    for i in &b.issues {
        if prev.contains_key(&("issues".to_string(), i.id.clone())) {
            skipped_existing += 1;
            outcome.kept("issues", &i.id);
            continue;
        }
        if opts.issue_ids.as_ref().is_some_and(|s| !s.contains(&i.id)) {
            outcome.leave("issues", coverage::NOT_CHOSEN, &i.id);
            continue;
        }
        let is_closed = closed(i);
        if is_closed && opts.include == "open" {
            skipped_closed += 1;
            outcome.leave("issues", "You chose open issues only", &i.id);
            continue;
        }
        let is_stale = stale(i, now);
        if is_stale && opts.stale == "skip" {
            skipped_stale += 1;
            outcome.leave("issues", "You chose to leave out issues untouched for 6 months", &i.id);
            continue;
        }
        if i.archived || (is_stale && opts.stale == "archive") || (is_closed && opts.closed == "archive") {
            archive.insert(i.id.clone());
        }
        outcome.brought("issues", &i.id);
        chosen.push(i);
    }
    let chosen_ids: HashSet<&str> = chosen.iter().map(|i| i.id.as_str()).collect();

    // 2. Numbering: only into a team with no issues, from one numbered source.
    if opts.keep_numbers {
        let count: i64 = store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM issues WHERE team_id = ?1", [team], |r| r.get(0))).map_err(internal)?;
        if count > 0 {
            return Err(bad("source numbers can be kept only in a new team or a team without issues"));
        }
        let mut seen = HashSet::new();
        if chosen.iter().any(|i| i.number.is_none_or(|n| n < 1 || !seen.insert(n))) {
            return Err(bad("these issues have no unique source numbers to keep"));
        }
    }

    // 3. People: chosen mapping, else the suggestion (a matching member, else outside author).
    let mut who: HashMap<String, Who> = HashMap::new();
    let mut eligible_owners = HashSet::new();
    let owner_refs: HashSet<&str> = b.initiatives.iter().filter_map(|i| i.owner.as_deref())
        .chain(b.views.iter().filter(|v| v.initiative_view)
            .flat_map(|v| v.filters["conditions"].as_array().into_iter().flatten())
            .filter(|c| c["field"] == "owner")
            .flat_map(|c| c["values"].as_array().into_iter().flatten().filter_map(Json::as_str)))
        .collect();
    let mut invites: Vec<(String, String)> = vec![]; // (email, invite id) created by this run
    let mut invite_ids: HashMap<String, String> = HashMap::new(); // email -> pending invite, new or not
    let mut new_invites: Vec<NewInvite> = vec![];
    let mut referenced: HashSet<&str> = chosen
        .iter()
        .flat_map(|i| i.assignee.iter().chain(i.creator.iter()).map(String::as_str).chain(i.comments.iter().filter_map(|c| c.author.as_deref())))
        .collect();
    // Who wrote in the pages', projects' and initiatives' discussions counts too.
    let discussion: Vec<&model::Comment> = b
        .docs
        .iter()
        .flat_map(|d| d.comments.iter())
        .chain(b.projects.iter().flat_map(|p| p.comments.iter().chain(p.updates.iter().flat_map(|u| u.comments.iter()))))
        .chain(b.initiatives.iter().flat_map(|i| i.comments.iter().chain(i.updates.iter().flat_map(|u| u.comments.iter()))))
        .collect();
    referenced.extend(discussion.iter().filter_map(|c| c.author.as_deref()));
    // A project lead may have no issues. Re-importing an existing
    // project must not invite its source lead a second time.
    referenced.extend(b.projects.iter().filter(|p| !prev.contains_key(&("projects".into(), p.id.clone()))).filter_map(|p| p.lead.as_deref()));
    let initiatives_on = store.with_conn(|c| crate::initiatives::settings(c).map(|s| s.enabled)).map_err(internal)?;
    if initiatives_on {
        referenced.extend(b.initiatives.iter().filter(|i| !prev.contains_key(&("initiatives".into(), i.id.clone()))).filter_map(|i| i.owner.as_deref()));
    }
    // A view can be the only item for an explicitly invited person. A remap
    // must never invite a different address on the strength of a private view.
    for view in &b.views {
        if view.initiative_view && !initiatives_on { continue; }
        if let Some(owner) = view.private_owner.as_deref()
            && let Some((action, Some(email))) = opts.users.get(owner)
            && action == "invite" && private_views::source_email(&b.people, owner).is_some_and(|e| crate::auth::normalize_email(email).as_ref() == Some(&e))
        {
            referenced.insert(owner);
        }
    }
    let invite_result = store.with_conn(|c| -> rusqlite::Result<Result<(), Refusal>> {
        for p in &b.people {
            let w = match opts.users.get(&p.id) {
                Some((a, Some(user))) if a == "member" => {
                    let ok: bool = c.query_row("SELECT COUNT(*) > 0 FROM users WHERE id = ?1 AND kind = 'person' AND active = 1", [user], |r| r.get(0))?;
                    if !ok {
                        return Ok(Err(bad(format!("{} is mapped to someone who is not an active member", p.name))));
                    }
                    Who::Member(user.clone())
                }
                Some((a, Some(email))) if a == "invite" => {
                    let Some(email) = crate::auth::normalize_email(email) else { return Ok(Err(bad(format!("{email} is not an email address")))) };
                    match c.query_row("SELECT id FROM users WHERE lower(email) = ?1 AND kind = 'person'", [&email], |r| r.get::<_, String>(0)).optional()? {
                        Some(user) => Who::Member(user),
                        None => Who::Invited(email, p.name.clone()),
                    }
                }
                Some(_) => Who::External(p.name.clone()),
                None => match match_person(c, p)? {
                    Some(user) => Who::Member(user),
                    None => Who::External(p.name.clone()),
                },
            };
            let w = if private && !team_access::eligible(c, b, team, created_team, &p.id, &w)? {
                Who::External(p.name.clone())
            } else {
                if private && created_team {
                    // Include quiet source members even if none of their issues were selected.
                    referenced.insert(&p.id);
                }
                w
            };
            if owner_refs.contains(p.id.as_str())
                && let Who::Member(id) = &w
                && c.query_row("SELECT EXISTS(SELECT 1 FROM users WHERE id=?1 AND active=1 AND kind='person' AND role!='guest')", [id], |r| r.get::<_, bool>(0))?
            {
                eligible_owners.insert(id.clone());
            }
            who.insert(p.id.clone(), w);
        }
        // Invites for the invited people the chosen issues and comments name (nobody else),
        // made like any invite: a code that is emailed and accepted at /invite/<code>. Someone
        // with a pending invite already keeps it.
        let tx = c.unchecked_transaction()?;
        for p in &b.people {
            if !referenced.contains(p.id.as_str()) {
                continue;
            }
            let Some(Who::Invited(email, _)) = who.get(&p.id) else { continue };
            if invite_ids.contains_key(email) {
                continue;
            }
            let pending: Option<String> = tx
                .query_row("SELECT id FROM invites WHERE email = ?1 AND accepted_at IS NULL AND revoked_at IS NULL AND expires_ms > ?2", params![email, now], |r| r.get(0))
                .optional()?;
            if let Some(iid) = pending {
                // The same run can reference one person in several newly imported teams.
                // Never expand an unrelated pending invite or add an existing team here.
                if created_team && tx.execute(
                    "UPDATE invites SET team_ids = json_insert(team_ids, '$[#]', ?1)
                     WHERE id = ?2 AND EXISTS (SELECT 1 FROM import_items WHERE import_id = ?3 AND entity = 'invites' AND entity_id = ?2)
                       AND NOT EXISTS (SELECT 1 FROM json_each(invites.team_ids) WHERE value = ?1)",
                    params![team, iid, import_id],
                )? > 0 {
                    crate::audit::log(&tx, &crate::audit::Origin::default(), now, "member.invite_team_added", Some(actor), Some(("invite", &iid)),
                        json!({ "team_id": team, "import": import_id }))?;
                }
                if !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM invites i WHERE i.id=?1 AND
                     ((i.role!='guest' AND NOT ?3) OR EXISTS(SELECT 1 FROM json_each(i.team_ids) j WHERE j.value=?2)))",
                    params![iid, team, private], |r| r.get::<_, bool>(0),
                )? {
                    // Guests need an explicit team invitation even for public teams.
                    // Private teams require one regardless of the invited role.
                    continue;
                }
                invite_ids.insert(email.clone(), iid);
                continue;
            }
            let iid = uuid();
            let code = crate::auth::secret("tangent_inv_");
            // Never transfer administrative privileges from the source workspace.
            let role = invite_role(p.role.as_deref());
            tx.execute(
                "INSERT INTO invites (id, email, role, team_ids, code_hash, inviter_id, created_at, expires_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![iid, email, role, json!([team]).to_string(), crate::store::hash_token(&code), actor, crate::time::format_ts(now), now + crate::auth::invites::INVITE_TTL_MS],
            )?;
            crate::audit::log(&tx, &crate::audit::Origin::default(), now, "member.invited", Some(actor), Some(("invite", &iid)), json!({ "email": email, "role": role, "team_ids": [team], "import": import_id }))?;
            invites.push((email.clone(), iid.clone()));
            invite_ids.insert(email.clone(), iid);
            new_invites.push(NewInvite { email: email.clone(), code });
        }
        tx.commit()?;
        Ok(Ok(()))
    });
    invite_result.map_err(internal)??;
    let revoke_invites = |store: &Store, invites: &[(String, String)]| {
        for (_, iid) in invites {
            let _ = store.with_conn(|c| c.execute("DELETE FROM invites WHERE id = ?1", [iid]));
        }
    };
    let member = |pid: &Option<String>| -> Option<String> {
        match pid.as_ref().and_then(|p| who.get(p)) {
            Some(Who::Member(u)) => Some(u.clone()),
            _ => None,
        }
    };
    let outside_name = |pid: &Option<String>| -> Option<String> {
        match pid.as_ref().and_then(|p| who.get(p)) {
            Some(Who::External(n)) | Some(Who::Invited(_, n)) => Some(n.clone()),
            _ => None,
        }
    };

    let mut muts: Vec<Mutation> = vec![];
    let mut items: Vec<(&'static str, String, String)> = vec![]; // (entity, source id, tangent id)
    let mut summary = Map::new();

    // 4. Contributors who are members join the team.
    let members: Vec<String> = store
        .with_conn(|c| {
            let mut s = c.prepare("SELECT user_id FROM team_members WHERE team_id = ?1")?;
            let rows = s.query_map([team], |r| r.get::<_, Option<String>>(0))?;
            rows.filter_map(|r| r.transpose()).collect::<rusqlite::Result<Vec<String>>>()
        })
        .map_err(internal)?;
    let mut joined = vec![];
    for pid in &referenced {
        if let Some(Who::Member(u)) = who.get(*pid)
            && !members.contains(u)
            && !joined.contains(u)
        {
            joined.push(u.clone());
            muts.push(m("team_members", &uuid(), "create", json!({ "team_id": team, "user_id": u })));
        }
    }

    // 5. Estimates: switched on (Fibonacci, extended) when the source has them and the team does not.
    let new_templates = || b.templates.iter().filter(|t| !prev.contains_key(&(t.entity().to_string(), t.id.clone())));
    let has_estimates = chosen.iter().any(|i| i.estimate.is_some()) || new_templates().any(|t| t.estimates);
    let estimates_on: bool = store.with_conn(|c| c.query_row("SELECT estimates_enabled FROM teams WHERE id = ?1", [team], |r| r.get(0))).map_err(internal)?;
    let allowed = store.with_conn(|c| allowed_estimates(c, team, has_estimates)).map_err(internal)?;
    if has_estimates && !estimates_on {
        muts.push(m("teams", team, "update", json!({ "estimates_enabled": true, "estimate_scale": "fibonacci", "estimate_extended": true, "estimate_allow_zero": true })));
    }

    // 6. Prefer a prior import's label even when nesting renamed it.
    // Otherwise look up local, inherited and workspace names, in that order.
    let by_name = store.with_conn(|c| -> rusqlite::Result<HashMap<String, String>> {
        let mut labels = HashMap::new();
        let mut local = HashSet::new();
        let mut stmt = c.prepare_cached("SELECT name,id FROM labels WHERE team_id IS ?1 AND archived_at IS NULL AND is_group=0")?;
        let lineage = crate::subteams::self_and_ancestors(c, team)?;
        for owner in lineage.iter().map(Some).chain(std::iter::once(None)) {
            let rows = stmt.query_map([owner], |r| Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?)))?;
            for row in rows {
                let (name, id) = row?;
                if owner.map(String::as_str) == Some(team) { local.insert(id.clone()); }
                labels.entry(name.to_lowercase()).or_insert(id);
            }
        }
        let prefix = format!("{team}/");
        for ((entity, ext), id) in &prev {
            if entity == "labels" && local.contains(id) && let Some(key) = ext.strip_prefix(&prefix) {
                labels.insert(key.to_owned(), id.clone());
            }
        }
        Ok(labels)
    }).map_err(internal)?;
    let shared = std::mem::take(&mut workspace.labels);
    let source: Vec<&model::Label> = b.labels.iter().filter(|l| !l.workspace).chain(&shared).collect();
    let earlier: HashSet<String> = prev.iter().filter(|((e, _), _)| e == "labels").map(|(_, id)| id.clone()).collect();
    let mut plan = store.with_conn(|c| labels::Plan::new(c, Some(team), source, by_name, chosen.iter().copied(), &earlier, workspace.several)).map_err(internal)?;
    let color = |name: &str| b.label_colors.get(name).map(String::as_str);
    for name in chosen.iter().flat_map(|i| &i.labels) {
        plan.want(name, color(name), true);
    }
    for name in new_templates().flat_map(|t| &t.labels) {
        plan.want(name, color(name), false);
    }
    if opts.migration_label && !chosen.is_empty() {
        plan.want(MIGRATION_LABEL, Some(MIGRATION_COLOR), true);
    }
    plan.want_all();
    plan.note(&mut outcome);
    muts.append(&mut plan.muts);
    items.extend(plan.items.drain(..).map(|(ext, id)| ("labels", ext, id)));
    workspace.retire.append(&mut plan.archive);
    let (created_labels, labels) = (plan.created, std::mem::take(&mut plan.by_name));
    drop(plan);
    workspace.labels = shared;

    // 7. Projects, initiatives, cycles: reused from an earlier import of this scope, else created.
    let mut ids: HashMap<(&str, String), String> = HashMap::new();
    let mut skipped_lead = false;
    let mut archived_hosts = Archive::default();
    let receives_issue: HashSet<&str> = chosen.iter().filter_map(|i| i.project.as_deref()).collect();
    for p in &b.projects {
        if let Some(existing) = prev.get(&("projects".to_string(), p.id.clone())) {
            outcome.kept("projects", &p.id);
            let usable = if receives_issue.contains(p.id.as_str()) {
                store.with_conn(|c| archived_hosts.open(c, &crate::schema::PROJECTS, existing, &mut muts)).map_err(internal)?
            } else {
                true
            };
            if usable {
                ids.insert(("projects", p.id.clone()), existing.clone());
            }
            continue;
        }
        outcome.brought("projects", &p.id);
        let pid = uuid();
        let mut data = json!({ "name": p.name, "description": p.description, "team_ids": [team], "lead_team_id": team });
        if let Some(priority) = p.priority {
            data["priority"] = json!(priority);
        }
        if let Some(line) = &p.summary {
            data["summary"] = json!(line);
        }
        if let Some(at) = &p.archived_at {
            archived_hosts.created(&crate::schema::PROJECTS, &pid, at);
        }
        match p.lead.as_ref().and_then(|id| who.get(id)) {
            Some(Who::Member(lead)) => data["lead_id"] = json!(lead),
            Some(Who::Invited(email, _)) if invite_ids.contains_key(email) => {
                data["pending_lead_email"] = json!(email);
            }
            Some(Who::Invited(_, _)) => skipped_lead = true,
            _ => {}
        }
        if let Some(s) = p.status.as_deref().filter(|s| crate::schema::PROJECT_STATUSES.contains(s)) {
            data["status"] = json!(s);
        }
        if let Some(d) = &p.start_date {
            data["start_date"] = json!(d);
        }
        if let Some(d) = &p.target_date {
            data["target_date"] = json!(d);
        }
        muts.push(m("projects", &pid, "create", data));
        items.push(("projects", p.id.clone(), pid.clone()));
        for (i, ms) in p.milestones.iter().enumerate() {
            let mid = uuid();
            let mut data = json!({ "project_id": pid, "name": ms.name, "sort_order": i as f64 });
            if let Some(d) = &ms.description {
                data["description"] = json!(d);
            }
            if let Some(d) = &ms.target_date {
                data["target_date"] = json!(d);
            }
            muts.push(m("milestones", &mid, "create", data));
            items.push(("milestones", ms.id.clone(), mid.clone()));
            ids.insert(("milestones", ms.id.clone()), mid);
        }
        ids.insert(("projects", p.id.clone()), pid);
    }
    // Issues an earlier import brought in without their project, because it left that project
    // out: they join it now. Archived issues refuse edits, so nobody could do this by hand.
    let rejoin: Vec<(String, String, Option<String>)> = b.issues.iter()
        .filter_map(|i| {
            let source = i.project.as_ref().filter(|p| !prev.contains_key(&("projects".to_string(), (*p).clone())))?;
            let issue = prev.get(&("issues".to_string(), i.id.clone()))?;
            let milestone = i.milestone.as_ref().and_then(|x| ids.get(&("milestones", x.clone()))).cloned();
            Some((issue.clone(), ids.get(&("projects", source.clone()))?.clone(), milestone))
        })
        .collect();
    if (!b.initiatives.is_empty() || b.views.iter().any(|v| v.initiative_view)) && !initiatives_on {
        summary.insert("warning".into(), json!("Initiatives are turned off in this workspace, so the source's initiatives and initiative views were not imported."));
    }
    if skipped_lead {
        let old = summary.get("warning").and_then(Json::as_str).unwrap_or_default();
        let message = format!("{old} A project was left without a lead because the pending invitation does not include its team.");
        summary.insert("warning".into(), json!(message.trim()));
    }
    // Owners must be active members. Never assign a pending invite, guest,
    // or someone who cannot access an initiative's private lead team.
    let mut skipped_owner = false;
    let mut deferred_owners = Vec::new();
    let mut pending_owners = Vec::new();
    let initiative_owner = |source: &str| match who.get(source) {
        Some(Who::Member(id)) if eligible_owners.contains(id) => Some(id.clone()),
        _ => None,
    };
    for i in b.initiatives.iter().filter(|_| !initiatives_on) {
        outcome.leave("initiatives", INITIATIVES_OFF, &i.id);
    }
    for i in b.initiatives.iter().filter(|_| initiatives_on) {
        if let Some(there) = prev.get(&("initiatives".to_string(), i.id.clone())) {
            outcome.kept("initiatives", &i.id);
            // Projects that come only now still belong to it.
            for p in &i.projects {
                let new = !prev.contains_key(&("projects".to_string(), p.clone()));
                let Some(pid) = ids.get(&("projects", p.clone())).filter(|_| new).cloned().or_else(|| in_this_run("projects", p).then(|| extra_id("projects", p)).flatten()) else { continue };
                let usable = store.with_conn(|c| Ok::<_, rusqlite::Error>(archived_hosts.open(c, &crate::initiatives::INITIATIVES, there, &mut muts)?
                    && archived_hosts.open(c, &crate::schema::PROJECTS, &pid, &mut muts)?)).map_err(internal)?;
                if usable {
                    muts.push(m("initiative_projects", &uuid(), "create", json!({ "initiative_id": there, "project_id": pid })));
                }
            }
            continue;
        }
        outcome.brought("initiatives", &i.id);
        let iid = uuid();
        let mut data = json!({ "name": i.name, "description": i.description });
        if let Some(line) = &i.summary { data["summary"] = json!(line); }
        if let Some(at) = &i.archived_at { archived_hosts.created(&crate::initiatives::INITIATIVES, &iid, at); }
        if let Some(status) = &i.status { data["status"] = json!(status); }
        if let Some(priority) = i.priority { data["priority"] = json!(priority); }
        if let Some(date) = &i.target_date {
            data["target_date"] = json!(date);
            data["target_date_resolution"] = json!(i.target_resolution);
        }
        let mut owner = i.owner.as_deref().and_then(initiative_owner);
        if let Some(key) = i.private_lead_key.as_ref().or(i.public_lead_key.as_ref()) {
            let Some(lead) = workspace.destinations.get(key) else {
                revoke_invites(store, &invites);
                return Err(bad("The lead team of an initiative is missing."));
            };
            data["lead_team_id"] = json!(lead);
            if i.private_lead_key.is_some() && let Some(user) = &owner
                && !(team == lead && joined.contains(user))
                && !store.with_conn(|c| crate::access::is_team_member(c, lead, user)).map_err(internal)?
            {
                owner = None;
            }
        }
        if let Some(source) = i.owner.as_deref() && owner.is_none() {
            if let Some(Who::Invited(email, _)) = who.get(source)
                && let Some(invite) = invite_ids.get(email)
                && private_views::source_email(&b.people, source).as_ref() == Some(email)
            {
                pending_owners.push((invite.clone(), iid.clone(), data["lead_team_id"].as_str().map(str::to_owned)));
            } else {
                skipped_owner = true;
            }
        }
        // Only the owner may post updates by default. Replay history as the
        // creating admin, then transfer ownership in the same transaction.
        if i.updates.is_empty() || owner.as_deref() == Some(actor) {
            data["owner_id"] = json!(owner);
        } else {
            deferred_owners.push(m("initiatives", &iid, "update", json!({ "owner_id": owner })));
        }
        muts.push(m("initiatives", &iid, "create", data));
        items.push(("initiatives", i.id.clone(), iid.clone()));
        for p in &i.projects {
            if let Some(pid) = ids.get(&("projects", p.clone())).cloned().or_else(|| extra_id("projects", p))
                && store.with_conn(|c| archived_hosts.open(c, &crate::schema::PROJECTS, &pid, &mut muts)).map_err(internal)?
            {
                muts.push(m("initiative_projects", &uuid(), "create", json!({ "initiative_id": iid, "project_id": pid })));
            }
        }
        ids.insert(("initiatives", i.id.clone()), iid);
    }
    let mut created_cycles = vec![];
    for cy in &b.cycles {
        if let Some(existing) = prev.get(&("cycles".to_string(), cy.id.clone())) {
            ids.insert(("cycles", cy.id.clone()), existing.clone());
            outcome.kept("cycles", &cy.id);
            continue;
        }
        outcome.brought("cycles", &cy.id);
        let cid = uuid();
        let mut data = json!({ "team_id": team, "name": cy.name, "starts_at": cy.starts_at, "ends_at": cy.ends_at });
        created_cycles.push((cid.clone(), cy));
        data["description"] = json!(cy.description);
        if let Some(n) = cy.number {
            data["number"] = json!(n);
        }
        muts.push(m("cycles", &cid, "create", data));
        items.push(("cycles", cy.id.clone(), cid.clone()));
        ids.insert(("cycles", cy.id.clone()), cid);
    }

    // 8. Match the status inside its category. A namesake in another
    // category must not reopen a completed Linear issue in an existing team.
    let states: Vec<(String, String, String)> = store
        .with_conn(|c| {
            let mut s = c.prepare("SELECT id, name, type FROM workflow_states WHERE team_id = ?1 AND (locked = 0 OR ?2) ORDER BY locked, position, id")?;
            let rows = s.query_map(params![team, b.source == "linear"], |r| Ok((r.get(0)?, r.get::<_, String>(1)?.trim().to_lowercase(), r.get(2)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(internal)?;
    let state_for = |i: &model::Issue| -> Option<String> {
        if let Some(n) = i.state.as_deref().map(|n| n.trim().to_lowercase())
            && let Some((id, _, _)) = states.iter().find(|(_, name, kind)| *name == n && (b.source != "linear" || kind == &i.state_type))
        {
            return Some(id.clone());
        }
        let fallback: &[&str] = match i.state_type.as_str() {
            "triage" => &["triage", "backlog", "unstarted"],
            "backlog" => &["backlog", "unstarted"],
            "started" => &["started", "unstarted"],
            "completed" => &["completed"],
            "canceled" => &["canceled", "completed"],
            _ => &["unstarted", "backlog"],
        };
        fallback.iter().find_map(|t| states.iter().find(|(_, _, ty)| ty == t).map(|(id, _, _)| id.clone()))
    };

    // 9. Issues, parents before their sub-issues.
    let mut issue_ids: HashMap<String, String> = prev.iter().filter(|((e, _), _)| e == "issues").map(|((_, ext), id)| (ext.clone(), id.clone())).collect();
    for i in &chosen {
        issue_ids.insert(i.id.clone(), uuid());
    }
    let mut ordered: Vec<&model::Issue> = vec![];
    let mut placed: HashSet<&str> = HashSet::new();
    let mut pending = chosen.clone();
    while !pending.is_empty() {
        let before = pending.len();
        pending.retain(|i| {
            let ready = i.parent.as_deref().is_none_or(|p| !chosen_ids.contains(p) || placed.contains(p) || p == i.id);
            if ready {
                ordered.push(i);
                placed.insert(i.id.as_str());
            }
            !ready
        });
        if pending.len() == before {
            // A parent cycle in the source: place the rest without parents.
            ordered.extend(pending.drain(..));
        }
    }
    let migration = labels.get(&MIGRATION_LABEL.to_lowercase()).cloned().filter(|_| opts.migration_label);
    let mut stats = (0usize, 0usize, 0usize, 0usize); // comments, files, links, archived
    let mut comment_ids: HashMap<String, String> = HashMap::new();
    let mut parent_set: HashSet<String> = HashSet::new();
    for i in &ordered {
        let tid = issue_ids[&i.id].clone();
        let mut label_ids: Vec<String> = vec![];
        for l in &i.labels {
            if let Some(id) = labels.get(&l.trim().to_lowercase())
                && !label_ids.contains(id)
            {
                label_ids.push(id.clone());
            }
        }
        if let Some(mid) = &migration {
            label_ids.push(mid.clone());
        }
        let mut data = json!({ "team_id": team, "title": if i.title.trim().is_empty() { "Untitled" } else { i.title.trim() }, "description": i.description, "priority": i.priority.clamp(0, 4), "label_ids": label_ids });
        if let Some(s) = state_for(i) {
            data["state_id"] = json!(s);
        }
        if let Some(e) = i.estimate.and_then(|e| snap(e, &allowed)) {
            data["estimate"] = json!(e);
        }
        if let Some(d) = &i.due_date {
            data["due_date"] = json!(d);
        }
        if let Some(p) = i.parent.as_ref().and_then(|p| issue_ids.get(p)).filter(|p| **p != tid)
            && (placed.contains(i.parent.as_deref().unwrap_or_default()) || prev.contains_key(&("issues".to_string(), i.parent.clone().unwrap_or_default())))
        {
            data["parent_id"] = json!(p);
            parent_set.insert(i.id.clone());
        }
        if let Some(p) = i.project.as_ref().and_then(|p| ids.get(&("projects", p.clone()))) {
            data["project_id"] = json!(p);
        }
        // No source cycle is also an explicit choice. Existing destination automations
        // must not put an unassigned issue in the current cycle during a migration.
        if b.source == "linear" {
            data["cycle_id"] = Json::Null;
        }
        if let Some(cy) = i.cycle.as_ref().and_then(|c| ids.get(&("cycles", c.clone()))) {
            data["cycle_id"] = json!(cy);
        }
        if data.get("project_id").is_some()
            && let Some(ms) = i.milestone.as_ref().and_then(|x| ids.get(&("milestones", x.clone())))
        {
            data["milestone_id"] = json!(ms);
        }
        match i.assignee.as_ref().and_then(|p| who.get(p)) {
            Some(Who::Member(u)) => data["assignee_id"] = json!(u),
            Some(Who::Invited(email, _)) if invite_ids.contains_key(email) => data["pending_assignee_email"] = json!(email),
            _ => {}
        }
        if archive.contains(&i.id) {
            data["archived_at"] = json!(crate::time::format_ts(now));
            stats.3 += 1;
        }
        muts.push(m("issues", &tid, "create", data));
        items.push(("issues", i.id.clone(), tid.clone()));
        // Comments: top-level first so replies can point at them.
        let mut comments: Vec<&model::Comment> = i.comments.iter().collect();
        comments.sort_by_key(|c| c.parent.is_some());
        for c in comments {
            let cid = uuid();
            let mut data = json!({ "issue_id": tid, "body": if c.body.trim().is_empty() { "(empty)" } else { c.body.as_str() } });
            if let Some(p) = c.parent.as_ref().and_then(|p| comment_ids.get(p)) {
                data["parent_id"] = json!(p);
            }
            comment_ids.insert(c.id.clone(), cid.clone());
            muts.push(m("comments", &cid, "create", data));
            items.push(("comments", format!("{}/{}", i.id, c.id), cid));
            stats.0 += 1;
        }
        for f in &i.files {
            let aid = uuid();
            let data = match &f.file_id {
                Some(file) => {
                    stats.1 += 1;
                    json!({ "issue_id": tid, "kind": "file", "file_id": file, "title": f.name })
                }
                None if f.url.starts_with("http") => {
                    stats.2 += 1;
                    json!({ "issue_id": tid, "kind": "link", "url": f.url, "title": f.name })
                }
                None => continue,
            };
            muts.push(m("attachments", &aid, "create", data));
        }
        // The backlink to the issue in the source tool.
        if let Some(url) = i.url.as_deref().filter(|u| u.starts_with("http")) {
            let label = SOURCES.iter().find(|(s, _)| *s == b.source || (b.source == "jira_csv" && *s == "jira")).map(|(_, n)| n.trim_end_matches(" CSV")).unwrap_or("Source");
            let title = match &i.key {
                Some(k) => format!("{label} {k}"),
                None => format!("Open in {label}"),
            };
            muts.push(m("attachments", &uuid(), "create", json!({ "issue_id": tid, "kind": "link", "url": url, "title": title })));
        }
    }

    // 10. Relations between issues that are both in Tangent now.
    let mut relations = 0;
    let mut seen_rel = HashSet::new();
    for r in &b.relations {
        let source = coverage::relation_id(r);
        let end = |ext: &str| issue_ids.get(ext).cloned().or_else(|| extra_id("issues", ext));
        let (Some(a), Some(z)) = (end(&r.from), end(&r.to)) else {
            outcome.leave("relations", "One of the two issues is not part of this import", source);
            continue;
        };
        let (a, z) = (&a, &z);
        // Relations between two issues of an earlier import came with it.
        let new = |ext: &str| chosen_ids.contains(ext) || in_this_run("issues", ext);
        if !new(&r.from) && !new(&r.to) {
            outcome.kept("relations", source);
            continue;
        }
        if a == z || !crate::schema::RELATION_TYPES.contains(&r.kind.as_str()) {
            continue;
        }
        if !seen_rel.insert((a.clone(), z.clone())) || seen_rel.contains(&(z.clone(), a.clone())) {
            outcome.leave("relations", "Tangent keeps one relation between two issues", source);
            continue;
        }
        outcome.brought("relations", source);
        muts.push(m("issue_relations", &uuid(), "create", json!({ "issue_id": a, "related_issue_id": z, "type": r.kind })));
        relations += 1;
    }

    // Discussions (pages, projects, initiatives and their updates): threads first so replies
    // can point at them. Authors and dates are stamped with the rest below.
    let mut discussed: Vec<(String, &model::Comment)> = vec![];

    // Project updates, oldest first, once the issues they report on are in.
    let mut update_ids: Vec<(String, &model::ProjectUpdate)> = vec![];
    for p in &b.projects {
        let Some(pid) = ids.get(&("projects", p.id.clone())).cloned() else { continue };
        if prev.contains_key(&("projects".to_string(), p.id.clone())) {
            continue;
        }
        let mut ups: Vec<&model::ProjectUpdate> = p.updates.iter().collect();
        ups.sort_by(|a, c| a.created_at.cmp(&c.created_at));
        for u in ups {
            let uid = uuid();
            let mut data = json!({ "project_id": pid, "body": u.body });
            if let Some(h) = u.health.as_deref().filter(|h| crate::schema::PROJECT_HEALTHS.contains(h)) {
                data["health"] = json!(h);
            }
            muts.push(m("project_updates", &uid, "create", data));
            thread(&mut muts, &mut items, &mut discussed, "project_update_id", &uid, &format!("project_update/{}", u.id), &u.comments);
            update_ids.push((uid, u));
        }
        thread(&mut muts, &mut items, &mut discussed, "project_id", &pid, &format!("project/{}", p.id), &p.comments);
    }
    // Initiative updates (oldest first) and discussions, for initiatives this run created.
    let mut initiative_update_ids: Vec<(String, &model::ProjectUpdate)> = vec![];
    for i in &b.initiatives {
        let Some(iid) = ids.get(&("initiatives", i.id.clone())).cloned() else { continue };
        let mut ups: Vec<&model::ProjectUpdate> = i.updates.iter().collect();
        ups.sort_by(|a, c| a.created_at.cmp(&c.created_at));
        for u in ups {
            let uid = uuid();
            let mut data = json!({ "initiative_id": iid, "body": u.body });
            if let Some(h) = u.health.as_deref().filter(|h| crate::schema::PROJECT_HEALTHS.contains(h)) {
                data["health"] = json!(h);
            }
            muts.push(m("initiative_updates", &uid, "create", data));
            items.push(("initiative_updates", u.id.clone(), uid.clone()));
            thread(&mut muts, &mut items, &mut discussed, "initiative_update_id", &uid, &format!("initiative_update/{}", u.id), &u.comments);
            initiative_update_ids.push((uid, u));
        }
        thread(&mut muts, &mut items, &mut discussed, "initiative_id", &iid, &format!("initiative/{}", i.id), &i.comments);
    }

    muts.extend(deferred_owners);

    // 11. Pages (with their discussions) and views.
    let mut doc_ids: Vec<(String, &model::Doc)> = vec![];
    // Source page -> the page here and how deep it sits, for the pages nested under it.
    let mut placed_docs: HashMap<&str, (String, usize)> = HashMap::new();
    let mut waiting_docs: Vec<&model::Doc> = b.docs.iter().collect();
    while !waiting_docs.is_empty() {
        // Pages before their sub-pages. A loop in the source ends as separate pages.
        let open: HashSet<&str> = waiting_docs.iter().map(|d| d.id.as_str()).collect();
        let (mut ready, later): (Vec<_>, Vec<_>) = waiting_docs.drain(..).partition(|d| d.parent.as_deref().is_none_or(|p| !open.contains(p)));
        waiting_docs = later;
        if ready.is_empty() {
            ready.append(&mut waiting_docs);
        }
        for d in ready {
            let there = prev.get(&("documents".to_string(), d.id.clone())).cloned().or_else(|| extra_id("documents", &d.id));
            if let Some(there) = there {
                outcome.kept("documents", &d.id);
                let depth = store.with_conn(|c| -> rusqlite::Result<Option<usize>> {
                    let Some(row) = crate::store::read_row(c, &crate::documents::DOCUMENTS, &there)? else { return Ok(None) };
                    let (sees, edits) = crate::documents::rights(c, actor, &row)?;
                    Ok(if sees && edits { Some(crate::documents::chain(c, &row)?.ids.len()) } else { None })
                }).map_err(internal)?;
                if let Some(depth) = depth {
                    placed_docs.insert(&d.id, (there, depth));
                }
                continue;
            }
            // A page of the whole workspace comes once, whichever team is imported.
            if d.workspace && store.with_conn(|c| brought_before(c, "documents", &d.id)).map_err(internal)? {
                outcome.kept("documents", &d.id);
                continue;
            }
            let did = uuid();
            let mut data = json!({ "title": d.title, "body": d.body });
            let known = |entity: &'static str, ext: &Option<String>| -> Option<String> {
                let ext = ext.as_ref()?;
                ids.get(&(entity, ext.clone())).cloned().or_else(|| prev.get(&(entity.to_string(), ext.clone())).cloned()).or_else(|| extra_id(entity, ext))
            };
            let mut open = |entity: &'static crate::schema::Entity, id: &str| store.with_conn(|c| archived_hosts.open(c, entity, id, &mut muts)).map_err(internal);
            // A missing host must never move a page to another place: that changes who sees it.
            let mut depth = 1;
            if let Some((parent, above)) = d.parent.as_deref().and_then(|p| placed_docs.get(p)).filter(|(_, n)| *n < crate::documents::MAX_DEPTH) {
                data["parent_id"] = json!(parent);
                depth = above + 1;
            } else if d.issue.is_some() {
                let Some(issue) = d.issue.as_ref().and_then(|i| issue_ids.get(i).cloned().or_else(|| extra_id("issues", i))) else {
                    outcome.leave("documents", "Their issue is not part of this import", &d.id);
                    continue;
                };
                data["issue_id"] = json!(issue);
            } else if d.project.is_some() && (b.source == "linear" || known("projects", &d.project).is_some()) {
                let Some(project) = known("projects", &d.project) else {
                    outcome.leave("documents", "Their project is not part of this import", &d.id);
                    continue;
                };
                if !open(&crate::schema::PROJECTS, &project)? {
                    outcome.leave("documents", "Their project is in Tangent’s trash", &d.id);
                    continue;
                }
                data["project_id"] = json!(project);
            } else if d.initiative.is_some() {
                if let Some(initiative) = known("initiatives", &d.initiative) {
                    if !open(&crate::initiatives::INITIATIVES, &initiative)? {
                        outcome.leave("documents", "Their initiative is in Tangent’s trash", &d.id);
                        continue;
                    }
                    data["initiative_id"] = json!(initiative);
                } else if b.initiatives.iter().any(|i| Some(&i.id) == d.initiative.as_ref() && i.private_lead_key.is_some()) {
                    // An unavailable initiative (for example when initiatives are off)
                    // cannot turn its private documents into ordinary team pages.
                    outcome.leave("documents", "Their private initiative could not be created", &d.id);
                    continue;
                } else {
                    data["team_id"] = json!(team);
                }
            } else if let Some(key) = &d.team {
                let Some(home) = workspace.destinations.get(key) else {
                    outcome.leave("documents", "Their team is not part of this import", &d.id);
                    continue;
                };
                data["team_id"] = json!(home);
                // An archived cycle takes no new pages. The page then stays with the team.
                if let Some(cycle) = known("cycles", &d.cycle)
                    && !store.with_conn(|c| c.query_row("SELECT EXISTS(SELECT 1 FROM cycles WHERE id = ?1 AND archived_at IS NOT NULL)", [&cycle], |r| r.get::<_, bool>(0))).map_err(internal)?
                {
                    data["cycle_id"] = json!(cycle);
                }
            } else if d.workspace {
                data["workspace"] = json!(true);
            } else {
                data["team_id"] = json!(team);
            }
            muts.push(m("documents", &did, "create", data));
            outcome.brought("documents", &d.id);
            items.push(("documents", d.id.clone(), did.clone()));
            thread(&mut muts, &mut items, &mut discussed, "document_id", &did, &format!("document/{}", d.id), &d.comments);
            placed_docs.insert(&d.id, (did.clone(), depth));
            doc_ids.push((did, d));
        }
    }
    use crate::viewfilter::Field;
    let view_id = |field, value: &str| {
        let mapped = |entity: &str| ids.get(&(entity, value.to_owned())).cloned().or_else(|| extra_id(entity, value)).or_else(|| prev.get(&(entity.to_owned(), value.to_owned())).cloned());
        match field {
            Field::Label => labels.get(&value.trim().to_lowercase()).cloned(),
            Field::Status => states.iter().find(|(_, name, _)| *name == value.to_lowercase()).map(|(id, _, _)| id.clone())
                .or_else(|| b.issues.iter().find(|i| i.state.as_deref() == Some(value)).and_then(state_for)),
            Field::Team => Some(team.to_string()),
            Field::Project => mapped("projects"),
            Field::Milestone => mapped("milestones"),
            Field::Cycle => mapped("cycles"),
            Field::Parent => issue_ids.get(value).cloned().or_else(|| extra_id("issues", value)),
            Field::Creator | Field::Assignee | Field::Subscriber => member(&Some(value.to_owned())),
            _ => Some(value.to_owned()),
        }
    };
    workspace.register(b, team, view_id);
    let mut workspace_views = 0;
    let mut shared_boards = Vec::new();
    let mut imported_tabs = Vec::new();
    let mut project_views = Vec::new();
    let mut initiative_views = Vec::new();
    let mut personal = Vec::new();
    let (mut private_count, mut waiting, mut skipped_private) = (0usize, 0usize, 0usize);
    // Check duplicates against the owning team's previous imports before
    // deferring its project views. Only the final batch has every mapping.
    let pending = if extra.is_some() { std::mem::take(&mut workspace.pending_projects) } else { Vec::new() };
    let (there, fresh): (Vec<_>, Vec<_>) = b.views.iter().partition(|v| prev.contains_key(&("views".to_string(), v.id.clone())) || extra_id("views", &v.id).is_some());
    for v in there {
        outcome.kept("views", &v.id);
    }
    let mut deferred = Vec::new();
    let current = fresh.into_iter().map(|v| (team, v, &who, &invite_ids));
    let earlier = pending.iter().flat_map(|part| part.views.iter().map(move |v| (part.team.as_str(), v, &part.people, &part.invites)));
    for (view_team, v, people, invitations) in current.chain(earlier) {
        if v.initiative_view && !initiatives_on {
            skipped_private += usize::from(v.private_owner.is_some());
            outcome.leave("views", INITIATIVES_OFF, &v.id);
            continue;
        }
        if extra.is_none() && v.project_view {
            deferred.push(v.clone());
            continue;
        }
        let vid = uuid();
        let mut data = json!({ "name": v.name, "team_id": (!v.workspace).then_some(view_team), "shared": true });
        if v.display.is_object() {
            data["display"] = v.display.clone();
        }
        if let Some(d) = &v.description {
            data["description"] = json!(d);
        }
        if v.project_view {
            data["kind"] = json!("projects");
        } else if v.initiative_view {
            data["kind"] = json!("initiatives");
        }
        // This view's fresh ID marks the owner until the verified recipient
        // is known, including during the wait for an invite to be accepted.
        let project_filters = || linear::project_views::resolve(&v.filters, &workspace.teams, v.workspace, |field, source| match field {
            "team" => workspace.mapped_team(source),
            "lead" if v.private_owner.as_deref() == Some(source) => Some(vid.clone()),
            "lead" => match people.get(source) { Some(Who::Member(id)) => Some(id.clone()), _ => None },
            "initiative" => ids.get(&("initiatives", source.to_owned())).cloned()
                .or_else(|| prev.get(&("initiatives".to_owned(), source.to_owned())).cloned()),
            _ => None,
        });
        let initiative_filters = || linear::project_views::resolve_initiative(&v.filters, |field, source| match field {
            "team" => workspace.mapped_team(source).filter(|id| workspace.teams.iter().filter(|t| *t == id).count() == 1),
            "owner" if v.private_owner.as_deref() == Some(source) => Some(vid.clone()),
            "owner" => initiative_owner(source),
            _ => None,
        });
        if let Some(owner) = v.private_owner.as_deref() {
            skipped_private += 1;
            // Taken back below for the views that do reach their owner.
            outcome.leave("views", "Their owner cannot receive them, or a filter names something that is not here", &v.id);
            let Some(email) = private_views::source_email(&b.people, owner) else { continue };
            let Some(recipient) = private_views::recipient(&email, people.get(owner), invitations) else { continue };
            let lookup = |field, value: &str| {
                if matches!(field, Field::Creator | Field::Assignee | Field::Subscriber) && value == owner {
                    Some(vid.clone())
                } else {
                    view_id(field, value)
                }
            };
            let filters = if v.project_view {
                project_filters()
            } else if v.initiative_view {
                initiative_filters()
            } else if v.workspace {
                workspace.resolve(&v.filters, lookup)
            } else {
                linear_views::resolve(&v.filters, lookup)
            };
            let Some(filters) = filters else { continue };
            data["filters"] = filters;
            data["shared"] = json!(false);
            // Initiatives are workspace-wide. Only explicit lead-team
            // predicates require access to a particular team.
            let mut teams = if v.initiative_view { vec![] } else if v.workspace { workspace.teams.clone() } else { vec![view_team.to_owned()] };
            // A team view may additionally filter by other teams. Check
            // exactly those teams and the owner team again at delivery.
            if v.initiative_view || (v.project_view && !v.workspace) {
                for c in data["filters"]["conditions"].as_array().into_iter().flatten().filter(|c| c["field"] == "team") {
                    for id in c["values"].as_array().into_iter().flatten().filter_map(Json::as_str) {
                        if !teams.iter().any(|t| t == id) { teams.push(id.to_owned()); }
                    }
                }
            }
            personal.push(private_views::Plan { view_id: vid, external_id: v.id.clone(), data, teams, email, recipient });
            continue;
        }
        if b.source == "linear" {
            let filters = if v.project_view {
                project_filters()
            } else if v.initiative_view {
                initiative_filters()
            } else if v.workspace {
                workspace.resolve(&v.filters, view_id)
            } else {
                linear_views::resolve(&v.filters, view_id)
            };
            let Some(filters) = filters else {
                let old = summary.get("warning").and_then(Json::as_str).unwrap_or_default();
                let warning = format!("{old} Skipped “{}” because a filter refers to something that was not imported.", v.name);
                summary.insert("warning".into(), json!(warning.trim()));
                outcome.leave("views", "A filter names something that is not part of this import", &v.id);
                continue;
            };
            data["filters"] = filters;
        } else if !v.filters.is_null() {
            data["filters"] = v.filters.clone();
        }
        if let Some(target) = opts.tab_targets.get(&v.id) {
            if matches!(target.as_str(), "team" | "team_projects" | "projects") {
                data["pinned"] = json!(true);
            } else {
                let host = if let Some(id) = target.strip_prefix("project:") {
                    workspace.mapped_project(id).map(|pid| ("project_id", pid))
                } else {
                    target.strip_prefix("initiative:").filter(|_| initiatives_on).and_then(|id| {
                        ids.get(&("initiatives", id.to_owned())).or_else(|| prev.get(&("initiatives".into(), id.to_owned()))).cloned()
                    }).map(|iid| ("initiative_id", iid))
                };
                let Some((key, id)) = host else {
                    let old = summary.get("warning").and_then(Json::as_str).unwrap_or_default();
                    let warning = format!("{old} Skipped “{}” because its page was not imported.", v.name);
                    summary.insert("warning".into(), json!(warning.trim()));
                    outcome.leave("views", "Their page is not part of this import", &v.id);
                    continue;
                };
                if key == "project_id" {
                    store.with_conn(|c| archived_hosts.open(c, &crate::schema::PROJECTS, &id, &mut muts)).map_err(internal)?;
                }
                data[key] = json!(id);
            }
            imported_tabs.push(vid.clone());
        } else if v.project_view {
            project_views.push(vid.clone());
        } else if v.initiative_view {
            initiative_views.push(vid.clone());
        } else if v.display["layout"] == "board" {
            shared_boards.push(vid.clone());
        }
        workspace_views += usize::from(v.workspace && !opts.tab_targets.contains_key(&v.id));
        muts.push(m("views", &vid, "create", data));
        outcome.brought("views", &v.id);
        items.push(("views", v.id.clone(), vid));
    }

    // Bind only to this team's imported objects. Never reuse a foreign ID as
    // a local ID, and never grant membership based on a template preset.
    let mut template_count = 0;
    let mut standard = HashMap::new();
    for t in &b.templates {
        if let Some(existing) = prev.get(&(t.entity().to_string(), t.id.clone())) {
            if t.entity() == "templates" && t.data["kind"] != "form" {
                standard.insert(t.id.clone(), existing.clone());
            }
            outcome.kept("templates", &t.id);
            continue;
        }
        let data = t.resolve(team, &allowed, |entity, value| {
            match entity {
                "users" => member(&Some(value.to_owned())).filter(|u| members.contains(u) || joined.contains(u) || u == actor),
                "labels" => labels.get(&value.trim().to_lowercase()).cloned(),
                "workflow_states" => states.iter().find(|(_, name, _)| *name == value.trim().to_lowercase()).map(|(id, _, _)| id.clone()),
                "templates" => standard.get(value).cloned(),
                _ => ids.get(&(entity, value.to_string())).cloned().or_else(|| prev.get(&(entity.to_string(), value.to_string())).cloned()),
            }
        });
        let Some(data) = data else {
            let old = summary.get("warning").and_then(Json::as_str).unwrap_or_default();
            let name = t.data["name"].as_str().unwrap_or_default();
            let message = format!("{old} Skipped the template “{name}” because a preset is unavailable in this team.");
            summary.insert("warning".into(), json!(message.trim()));
            outcome.leave("templates", "A preset is not available in this team", &t.id);
            continue;
        };
        outcome.brought("templates", &t.id);
        let tid = uuid();
        if t.entity() == "templates" && data["kind"] != "form" {
            standard.insert(t.id.clone(), tid.clone());
        }
        muts.push(m(t.entity(), &tid, "create", data));
        items.push((t.entity(), t.id.clone(), tid));
        template_count += 1;
    }
    summary.insert("templates".into(), json!(template_count));

    if created_team && b.workflow.as_ref().and_then(|w| w.schedule.as_ref()).is_some_and(|s| s.enabled) {
        muts.push(m("teams", team, "update", json!({"cycles_enabled": true})));
        summary.insert("scheduled_teams".into(), json!([team]));
    }

    // Write it all in one batch: any refusal writes nothing.
    // Recheck visibility under the write lock. Changing the destination
    // while the review runs must not publish private work or expand access.
    let mut access_changed = false;
    let mut rejoined = 0;
    let result = store.mutate_computed_with(actor, Some(CLIENT_ID), |c| {
        if b.source == "linear" {
            if crate::access::team_is_private(c, team)? != private
                || (private && !crate::access::is_team_member(c, team, actor)?)
            {
                access_changed = true;
                return Ok(vec![]);
            }
            for lead in b.initiatives.iter().filter_map(|i| i.private_lead_key.as_ref()).filter_map(|k| workspace.destinations.get(k)) {
                if !crate::access::team_is_private(c, lead)? {
                    access_changed = true;
                    return Ok(vec![]);
                }
            }
        }
        Ok(muts)
    }, |tx, ctx| {
        linear::cycles::restore(tx, ctx, team, b, &created_cycles)?;
        for (issue, project, milestone) in &rejoin {
            if tx.execute("UPDATE issues SET project_id = ?1, milestone_id = ?2 WHERE id = ?3 AND team_id = ?4 AND project_id IS NULL", params![project, milestone, issue, team])? > 0 {
                record(tx, ctx, &crate::schema::ISSUES, issue, None)?;
                rejoined += 1;
            }
        }
        archived_hosts.close(tx, ctx)
    });
    if access_changed {
        revoke_invites(store, &invites);
        return Err(bad("Team access changed. Review the destinations before trying again."));
    }
    if let Err(e) = result {
        revoke_invites(store, &invites);
        return Err(bad(format!("the import stopped: {}", e.message)));
    }

    // 12. Provenance: source dates, mapped authors, outside authors' names, source numbers.
    let by_ext: HashMap<&str, &model::Issue> = chosen.iter().map(|i| (i.id.as_str(), *i)).collect();
    let stamped = store.write_internal(actor, |tx, ctx| -> rusqlite::Result<()> {
        if opts.keep_numbers {
            for i in &ordered {
                tx.execute("UPDATE issues SET number = -number - 1000000 WHERE id = ?1", [&issue_ids[&i.id]])?;
            }
            for i in &ordered {
                tx.execute("UPDATE issues SET number = ?1 WHERE id = ?2", params![i.number.unwrap_or_default(), issue_ids[&i.id]])?;
            }
            let max = ordered.iter().filter_map(|i| i.number).max().unwrap_or(0);
            tx.execute("UPDATE teams SET issue_seq = MAX(issue_seq, ?1) WHERE id = ?2", params![max, team])?;
            record(tx, ctx, &crate::schema::TEAMS, team, None)?;
        }
        for i in &ordered {
            let tid = &issue_ids[&i.id];
            let created = i.created_at.clone().unwrap_or_else(|| ctx.ts.clone());
            let updated = i.updated_at.clone().filter(|u| *u >= created).unwrap_or_else(|| created.clone());
            let creator = member(&i.creator).or_else(|| (outside_name(&i.creator).is_none()).then(|| actor.to_string()));
            let created_as = outside_name(&i.creator).map(|n| json!({ "name": n, "icon_url": null }).to_string());
            tx.execute(
                "UPDATE issues SET creator_id = ?1, created_as = ?2, created_at = ?3, updated_at = ?4 WHERE id = ?5",
                params![creator, created_as, created, updated, tid],
            )?;
            // Prefer the latest move into this cycle. If it is absent, assume the
            // issue was assigned on creation. Never use migration day as the move.
            if b.source == "linear" && i.cycle.is_some() {
                tx.execute("UPDATE issues SET cycle_added_at = ?1 WHERE id = ?2 AND cycle_id IS NOT NULL",
                    params![i.cycle_added_at.as_ref().or(i.created_at.as_ref()), tid])?;
            }
            record(tx, ctx, &crate::schema::ISSUES, tid, None)?;
            for c in &i.comments {
                let Some(cid) = comment_ids.get(&c.id) else { continue };
                let author = member(&c.author).or_else(|| (outside_name(&c.author).is_none()).then(|| actor.to_string()));
                let created_as = outside_name(&c.author).map(|n| json!({ "name": n, "icon_url": null }).to_string());
                let at = c.created_at.clone().unwrap_or_else(|| created.clone());
                tx.execute("UPDATE comments SET user_id = ?1, created_as = ?2, created_at = ?3, updated_at = ?3 WHERE id = ?4", params![author, created_as, at, cid])?;
                record(tx, ctx, &crate::schema::COMMENTS, cid, None)?;
            }
            for h in &i.history {
                let name = h.actor.as_ref().and_then(|a| b.person(a)).map(|p| p.name.as_str()).or(h.actor_name.as_deref());
                tx.execute("INSERT INTO import_history (issue_id, at, actor_name, text) VALUES (?1, ?2, ?3, ?4)", params![tid, h.at, name, h.text])?;
            }
        }
        for (uid, u) in &update_ids {
            let author = member(&u.author).unwrap_or_else(|| actor.to_string());
            let at = u.created_at.clone().unwrap_or_else(|| ctx.ts.clone());
            tx.execute("UPDATE project_updates SET user_id = ?1, created_at = ?2, updated_at = ?2 WHERE id = ?3", params![author, at, uid])?;
            record(tx, ctx, &crate::schema::PROJECT_UPDATES, uid, None)?;
        }
        for (uid, u) in &initiative_update_ids {
            let author = member(&u.author).unwrap_or_else(|| actor.to_string());
            let at = u.created_at.clone().unwrap_or_else(|| ctx.ts.clone());
            tx.execute("UPDATE initiative_updates SET user_id = ?1, created_at = ?2, updated_at = ?2 WHERE id = ?3", params![author, at, uid])?;
            record(tx, ctx, &crate::initiatives::INITIATIVE_UPDATES, uid, None)?;
        }
        for (cid, c) in &discussed {
            let author = member(&c.author).or_else(|| (outside_name(&c.author).is_none()).then(|| actor.to_string()));
            let created_as = outside_name(&c.author).map(|n| json!({ "name": n, "icon_url": null }).to_string());
            let at = c.created_at.clone().unwrap_or_else(|| ctx.ts.clone());
            tx.execute("UPDATE comments SET user_id = ?1, created_as = ?2, created_at = ?3, updated_at = ?3 WHERE id = ?4", params![author, created_as, at, cid])?;
            record(tx, ctx, &crate::schema::COMMENTS, cid, None)?;
        }
        // Pages: the source's earlier versions, then the body as imported, as the page's
        // revisions (version history), with their authors where they are members.
        for (did, d) in &doc_ids {
            if d.revisions.is_empty() {
                continue;
            }
            tx.execute("DELETE FROM document_revisions WHERE document_id = ?1", [did])?;
            let mut n = 0i64;
            for r in &d.revisions {
                tx.execute(
                    "INSERT INTO document_revisions (document_id, revision, body, submitted, actor_id, actor_kind, client_id, created_at) VALUES (?1, ?2, ?3, NULL, ?4, 'person', ?5, ?6)",
                    params![did, n, r.body, member(&r.author), CLIENT_ID, r.at],
                )?;
                n += 1;
            }
            let first = &d.revisions[0];
            tx.execute(
                "INSERT INTO document_revisions (document_id, revision, body, submitted, actor_id, actor_kind, client_id, created_at) VALUES (?1, ?2, ?3, NULL, ?4, 'person', ?5, ?6)",
                params![did, n, d.body, actor, CLIENT_ID, ctx.ts],
            )?;
            tx.execute("UPDATE documents SET revision = ?1, created_at = ?2 WHERE id = ?3", params![n, first.at, did])?;
            record(tx, ctx, &crate::documents::DOCUMENTS, did, None)?;
        }
        let mut pending_count = 0;
        for (invite, initiative, lead) in &pending_owners {
            // No email on synced initiative rows. Tie the handoff to this
            // invitation and never expand an existing private team roster.
            let inserted = tx.execute(
                "INSERT INTO import_attributions(invite_id,entity,entity_id)
                 SELECT i.id,'initiatives',?2 FROM invites i JOIN initiatives a ON a.id=?2
                 WHERE i.id=?1 AND i.role!='guest' AND i.revoked_at IS NULL AND i.accepted_at IS NULL AND i.expires_ms>?4
                   AND a.owner_id IS NULL AND a.deleted_at IS NULL AND
                   (NOT EXISTS (SELECT 1 FROM teams WHERE id=?3 AND private=1)
                    OR EXISTS (SELECT 1 FROM json_each(i.team_ids) t WHERE t.value=?3))",
                params![invite, initiative, lead, ctx.now_ms],
            )?;
            skipped_owner |= inserted == 0;
            pending_count += inserted;
        }
        if pending_count > 0 {
            summary.insert("pending_initiative_owners".into(), json!(pending_count));
        }
        if skipped_owner {
            let old = summary.get("warning").and_then(Json::as_str).unwrap_or_default();
            let message = format!("{old} Some initiatives have no owner because the mapped people cannot receive them.");
            summary.insert("warning".into(), json!(message.trim()));
        }
        for plan in &personal {
            if !private_views::save(tx, ctx, import_id, plan)? {
                continue;
            }
            skipped_private -= 1;
            outcome.brought("views", &plan.external_id);
            match plan.recipient {
                private_views::Recipient::Member(_) => private_count += 1,
                private_views::Recipient::Invitation(_) => waiting += 1,
            }
            items.push(("private_views", plan.external_id.clone(), plan.view_id.clone()));
        }
        for (entity, ext, tid) in &items {
            tx.execute("INSERT OR REPLACE INTO import_items (import_id, entity, external_id, entity_id) VALUES (?1, ?2, ?3, ?4)", params![import_id, entity, ext, tid])?;
        }
        for (email, iid) in &invites {
            tx.execute("INSERT OR REPLACE INTO import_items (import_id, entity, external_id, entity_id) VALUES (?1, 'invites', ?2, ?3)", params![import_id, email, iid])?;
        }
        // What the invited people wrote becomes theirs when they join (`on_invite_accepted`).
        let invite_of = |pid: &Option<String>| -> Option<&String> {
            match pid.as_ref().and_then(|p| who.get(p)) {
                Some(Who::Invited(email, _)) => invite_ids.get(email),
                _ => None,
            }
        };
        for i in &ordered {
            if let Some(iid) = invite_of(&i.creator) {
                tx.execute("INSERT OR IGNORE INTO import_attributions (invite_id, entity, entity_id) VALUES (?1, 'issues', ?2)", params![iid, issue_ids[&i.id]])?;
            }
            for c in &i.comments {
                if let (Some(iid), Some(cid)) = (invite_of(&c.author), comment_ids.get(&c.id)) {
                    tx.execute("INSERT OR IGNORE INTO import_attributions (invite_id, entity, entity_id) VALUES (?1, 'comments', ?2)", params![iid, cid])?;
                }
            }
        }
        for (cid, c) in &discussed {
            if let Some(iid) = invite_of(&c.author) {
                tx.execute("INSERT OR IGNORE INTO import_attributions (invite_id, entity, entity_id) VALUES (?1, 'comments', ?2)", params![iid, cid])?;
            }
        }
        Ok(())
    });
    stamped.map_err(internal)?;
    if !deferred.is_empty() {
        // Keep only the owners and leads mentioned in these views.
        let mut needed = HashSet::new();
        for view in &deferred {
            needed.extend(view.private_owner.as_deref());
            for c in view.filters["conditions"].as_array().into_iter().flatten().filter(|c| c["field"] == "lead") {
                needed.extend(c["values"].as_array().into_iter().flatten().filter_map(Json::as_str));
            }
        }
        who.retain(|source, _| needed.contains(source.as_str()));
        let emails: HashSet<_> = who.values().filter_map(|w| match w { Who::Invited(email, _) => Some(email), _ => None }).collect();
        invite_ids.retain(|email, _| emails.contains(email));
        workspace.pending_projects.push(linear_views::PendingProjects { team: team.to_owned(), views: deferred, people: who, invites: invite_ids });
    }
    let _ = by_ext;

    summary.insert("issues".into(), json!(ordered.len()));
    summary.insert("comments".into(), json!(stats.0));
    summary.insert("files".into(), json!(stats.1));
    summary.insert("file_links".into(), json!(stats.2));
    summary.insert("archived".into(), json!(stats.3));
    summary.insert("rejoined_projects".into(), json!(rejoined));
    summary.insert("archived_projects".into(), json!(b.projects.iter().filter(|p| p.archived_at.is_some() && !prev.contains_key(&("projects".to_string(), p.id.clone()))).count()));
    summary.insert("sub_issues".into(), json!(parent_set.len()));
    summary.insert("labels".into(), json!(created_labels));
    summary.insert("projects".into(), json!(items.iter().filter(|(e, _, _)| *e == "projects").count()));
    summary.insert("cycles".into(), json!(items.iter().filter(|(e, _, _)| *e == "cycles").count()));
    summary.insert("documents".into(), json!(items.iter().filter(|(e, _, _)| *e == "documents").count()));
    if created_team && let Some(flow) = &b.workflow {
        summary.insert("workflow_statuses".into(), json!(flow.count()));
        summary.insert("workflows".into(), json!(1));
    }
    if !initiative_views.is_empty() {
        summary.insert("initiative_views".into(), json!(initiative_views));
    }
    if !project_views.is_empty() {
        summary.insert("project_views".into(), json!(project_views));
    }
    if !imported_tabs.is_empty() {
        summary.insert("shared_tabs".into(), json!(imported_tabs));
    }
    if !shared_boards.is_empty() {
        summary.insert("shared_boards".into(), json!(shared_boards));
    }
    summary.insert("workspace_views".into(), json!(workspace_views));
    summary.insert("private_views".into(), json!(private_count));
    summary.insert("pending_private_views".into(), json!(waiting));
    summary.insert("skipped_private_views".into(), json!(skipped_private));
    summary.insert("views".into(), json!(private_count + items.iter().filter(|(e, _, _)| *e == "views").count()));
    summary.insert("initiatives".into(), json!(items.iter().filter(|(e, _, _)| *e == "initiatives").count()));
    summary.insert("relations".into(), json!(relations));
    summary.insert("milestones".into(), json!(b.projects.iter().filter(|p| !prev.contains_key(&("projects".to_string(), p.id.clone()))).map(|p| p.milestones.len()).sum::<usize>()));
    summary.insert("project_updates".into(), json!(update_ids.len()));
    summary.insert("initiative_updates".into(), json!(initiative_update_ids.len()));
    summary.insert("discussion_comments".into(), json!(discussed.len()));
    summary.insert("document_versions".into(), json!(doc_ids.iter().map(|(_, d)| d.revisions.len()).sum::<usize>()));
    summary.insert("joined_team".into(), json!(joined.len()));
    summary.insert("invited".into(), json!(invites.iter().map(|(e, _)| e).collect::<Vec<_>>()));
    summary.insert("skipped_existing".into(), json!(skipped_existing));
    summary.insert("skipped_stale".into(), json!(skipped_stale));
    summary.insert("skipped_closed".into(), json!(skipped_closed));
    summary.insert("kept_numbers".into(), json!(opts.keep_numbers));
    workspace.outcome = outcome;
    Ok((Json::Object(summary), new_invites))
}

// ---- undo ----------------------------------------------------------------------------------

/// Remove what an import created, within `UNDO_DAYS` of running it.
pub fn undo(store: &Store, id: &str, actor: &str) -> Result<Json, Refusal> {
    let row = store.with_conn(|c| load(c, id)).map_err(internal)?.ok_or((StatusCode::NOT_FOUND, "no such import".to_string()))?;
    check_reader(&row, actor)?;
    if row.status != "done" {
        return Err((StatusCode::CONFLICT, format!("only a finished import can be undone; this one is {}", row.status)));
    }
    let now = store.now_ms();
    if row.finished_ms.is_none_or(|f| now - f >= UNDO_DAYS * crate::time::DAY_MS) {
        return Err((StatusCode::CONFLICT, format!("imports can be undone for {UNDO_DAYS} days; this one is older")));
    }
    let issues = remove_items(store, id, actor)?;
    let ts = crate::time::format_ts(now);
    store
        .with_conn(|c| -> rusqlite::Result<()> {
            c.execute("UPDATE imports SET status = 'undone', undone_at = ?1 WHERE id = ?2", params![ts, id])?;
            crate::audit::log(c, &crate::audit::Origin::default(), now, "workspace.import_undone", Some(actor), Some(("import", id)), json!({ "issues": issues }))
        })
        .map_err(internal)?;
    review(store, id, None)
}

/// Remove every row an import created (all its teams), and revoke its unaccepted invites.
/// Returns how many issues went.
fn remove_items(store: &Store, id: &str, actor: &str) -> Result<usize, Refusal> {
    let items: Vec<(String, String)> = store
        .with_conn(|c| {
            let mut s = c.prepare("SELECT entity, entity_id FROM import_items WHERE import_id = ?1")?;
            let rows = s.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(internal)?;
    let of = |e: &str| items.iter().filter(|(x, _)| x == e).map(|(_, id)| id.clone()).collect::<Vec<_>>();
    let now = store.now_ms();
    let ts = crate::time::format_ts(now);
    // Views and pages first (they may point at projects), then issues (their comments, files
    // and relations go with them), then what only they used.
    let mut muts = vec![];
    // Shared views were created by the person who ran the import.
    let owner = store.with_conn(|c| c.query_row("SELECT actor_id FROM imports WHERE id = ?1", [id], |r| r.get::<_, Option<String>>(0))).ok().flatten().unwrap_or_else(|| actor.to_string());
    // If an imported host was archived since import, restore it in the same
    // transaction before removing the discussions and updates it owns.
    for entity in ["initiatives", "projects", "cycles"] {
        let archived = store.with_conn(|c| -> rusqlite::Result<Vec<String>> {
            let mut query = c.prepare(&format!(
                "SELECT r.id FROM {entity} r JOIN import_items x ON x.entity_id = r.id
                 WHERE x.import_id = ?1 AND x.entity = ?2 AND r.archived_at IS NOT NULL"
            ))?;
            query.query_map(params![id, entity], |r| r.get(0))?.collect()
        }).map_err(internal)?;
        for host in archived {
            muts.push(m(entity, &host, "update", json!({ "archived_at": null })));
        }
    }
    // Discussions and initiative updates go before what they hang on.
    for c in of("comments") {
        muts.push(m("comments", &c, "delete", json!({})));
    }
    for u in of("initiative_updates") {
        muts.push(m("initiative_updates", &u, "delete", json!({})));
    }
    for entity in ["project_templates", "templates", "document_templates"] {
        for tid in of(entity) {
            muts.push(m(entity, &tid, "delete", json!({})));
        }
    }
    for v in of("views") {
        muts.push(m("views", &v, "delete", json!({})));
    }
    // Sub-pages before the page above them, which would take them along.
    let mut docs: Vec<(usize, String)> = store.with_conn(|c| {
        of("documents").into_iter().map(|d| {
            let depth = crate::store::read_row(c, &crate::documents::DOCUMENTS, &d)?.map(|row| crate::documents::chain(c, &row)).transpose()?.map_or(0, |chain| chain.ids.len());
            Ok((depth, d))
        }).collect::<rusqlite::Result<_>>()
    }).map_err(internal)?;
    docs.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, d) in docs {
        muts.push(m("documents", &d, "delete", json!({})));
    }
    let issues = of("issues");
    for i in &issues {
        muts.push(m("issues", i, "delete", json!({})));
    }
    for c in of("cycles") {
        muts.push(m("cycles", &c, "delete", json!({})));
    }
    for i in of("initiatives") {
        muts.push(m("initiatives", &i, "update", json!({ "deleted_at": ts })));
        muts.push(m("initiatives", &i, "delete", json!({})));
    }
    for p in of("projects") {
        muts.push(m("projects", &p, "update", json!({ "deleted_at": ts })));
        muts.push(m("projects", &p, "delete", json!({})));
    }
    // Labels the import created go unless issues it did not bring in use them.
    let removed: HashSet<&String> = issues.iter().collect();
    for l in of("labels") {
        let used: Vec<String> = store
            .with_conn(|c| {
                let mut s = c.prepare("SELECT i.id FROM issues i, json_each(i.label_ids) j WHERE j.value = ?1")?;
                let rows = s.query_map([&l], |r| r.get(0))?;
                rows.collect::<rusqlite::Result<Vec<String>>>()
            })
            .map_err(internal)?;
        if used.iter().all(|i| removed.contains(i)) {
            muts.push(m("labels", &l, "delete", json!({})));
        }
    }
    // Keep only rows that still exist (people may have deleted some by hand).
    let muts: Vec<Mutation> = muts
        .into_iter()
        .filter(|x| store.with_conn(|c| c.query_row(&format!("SELECT COUNT(*) > 0 FROM {} WHERE id = ?1", x.entity), [&x.id], |r| r.get::<_, bool>(0))).unwrap_or(false))
        .collect();
    store.mutate_connector(&owner, CLIENT_ID, &muts).map_err(|e| bad(format!("the import could not be undone: {}", e.message)))?;
    // Remove only registered personal views. Their deletion ops must target
    // the original audience even when another admin performs the undo.
    store.write_internal(actor, |tx, ctx| {
        tx.execute("DELETE FROM import_pending_views WHERE import_id=?1", [id])?;
        for view in of("private_views") {
            crate::store::delete_cascading(tx, ctx, &crate::schema::VIEWS, &view, None)?;
        }
        Ok(())
    }).map_err(internal)?;
    store
        .with_conn(|c| -> rusqlite::Result<()> {
            for i in of("invites") {
                c.execute("UPDATE invites SET revoked_at = ?1 WHERE id = ?2 AND accepted_at IS NULL", params![ts, i])?;
            }
            for i in &issues {
                c.execute("DELETE FROM import_history WHERE issue_id = ?1", [i])?;
            }
            Ok(())
        })
        .map_err(internal)?;
    Ok(issues.len())
}

/// Lines of source history an import brought in for an issue, oldest first.
pub fn history(store: &Store, issue: &str) -> Result<Vec<Json>, Refusal> {
    store
        .with_conn(|c| {
            let mut s = c.prepare("SELECT at, actor_name, text FROM import_history WHERE issue_id = ?1 ORDER BY at, rowid")?;
            let rows = s.query_map([issue], |r| Ok(json!({ "at": r.get::<_, String>(0)?, "actor": r.get::<_, Option<String>>(1)?, "text": r.get::<_, String>(2)? })))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(internal)
}

// ---- CLI -----------------------------------------------------------------------------------

/// `tangent-server import-csv`: read Tangent's CSV template into a team, mapping people to
/// members by email or name (others are kept as outside authors).
pub fn import_csv(store: &Store, actor: &str, team_key: &str, text: &str, filename: &str, keep_numbers: bool) -> Result<Json, Refusal> {
    let bundle = csv::generic(text, Some(filename)).map_err(bad)?;
    let team: Option<String> = store.with_conn(|c| c.query_row("SELECT id FROM teams WHERE upper(key) = upper(?1) AND deleted_at IS NULL", [team_key], |r| r.get(0)).optional()).map_err(internal)?;
    let id = save(store, actor, &bundle)?;
    let mut opts = Options { include: "all".into(), stale: "keep".into(), closed: "keep".into(), keep_numbers, migration_label: true, ..Default::default() };
    match team {
        Some(t) => opts.team_id = Some(t),
        None => opts.new_team = Some((team_key.to_string(), team_key.to_uppercase())),
    }
    run(store, &id, actor, &opts)
}

// ---- HTTP ----------------------------------------------------------------------------------

/// Routes. `auth` gives the run route the mailer and the base for invite links.
pub fn router(store: Arc<Store>, auth: Arc<crate::auth::AuthConfig>) -> Router {
    Router::new()
        .route("/api/imports", get(list_route).post(create_route))
        .route("/api/imports/linear/teams", post(linear_teams_route))
        .route("/api/imports/template.csv", get(template_route))
        .route("/api/imports/{id}", get(get_route))
        .route("/api/imports/{id}/run", post(run_route).layer(axum::Extension(auth)))
        .route("/api/imports/{id}/undo", post(undo_route))
        .route("/api/issues/{id}/imported-history", get(history_route))
        .layer(axum::extract::DefaultBodyLimit::max(64 << 20))
        .with_state(store)
}

fn refusal(r: Refusal) -> Response {
    crate::auth::error(r.0, r.1)
}

async fn list_route(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    let actor = match crate::auth::admin(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    match list_for(&store, Some(&actor)) {
        Ok(j) => AxJson(j).into_response(),
        Err(e) => refusal(e),
    }
}

async fn template_route() -> Response {
    ([("content-type", "text/csv; charset=utf-8"), ("content-disposition", "attachment; filename=\"tangent-import-template.csv\"")], csv::template()).into_response()
}

async fn linear_teams_route(State(store): State<Arc<Store>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(r) = crate::auth::admin(&store, &headers) {
        return r;
    }
    let input = match crate::auth::json_body(&body, "send the Linear connection details") {
        Ok(i) => i,
        Err(r) => return r,
    };
    match linear::discover(&store, &input).await {
        Ok(teams) => ([("cache-control", "no-store")], AxJson(teams)).into_response(),
        Err(message) => refusal((StatusCode::BAD_GATEWAY, message)),
    }
}

async fn create_route(State(store): State<Arc<Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match crate::auth::admin(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match crate::auth::json_body(&body, "send a JSON object with `source` and that source's connection details") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let bundle = match fetch(&store, &actor, &input).await {
        Ok(b) => b,
        Err(e) => return refusal(e),
    };
    let id = match save(&store, &actor, &bundle) {
        Ok(id) => id,
        Err(e) => return refusal(e),
    };
    match review(&store, &id, input.get("team_id").and_then(Json::as_str)) {
        Ok(j) => (StatusCode::CREATED, AxJson(j)).into_response(),
        Err(e) => refusal(e),
    }
}

async fn get_route(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>, axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>) -> Response {
    let actor = match crate::auth::admin(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    // `more_teams=WEB:<team id>,API:<team id>`
    let more = q.get("more_teams").map(|v| v.split(',').filter_map(|p| p.split_once(':')).map(|(k, t)| (k.trim().to_uppercase(), t.trim().to_string())).collect()).unwrap_or_default();
    match review_for(&store, &id, q.get("team_id").map(String::as_str), &more, Some(&actor)) {
        Ok(j) => AxJson(j).into_response(),
        Err(e) => refusal(e),
    }
}

async fn run_route(State(store): State<Arc<Store>>, axum::Extension(auth): axum::Extension<Arc<crate::auth::AuthConfig>>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let actor = match crate::auth::admin(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match crate::auth::json_body(&body, "send a JSON object with the team and the choices") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let opts = match Options::parse(&input) {
        Ok(o) => o,
        Err(e) => return refusal(e),
    };
    let (s, who) = (store.clone(), actor.clone());
    let (mut out, created) = match tokio::task::spawn_blocking(move || run_inviting(&s, &id, &who, &opts)).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return refusal(e),
        Err(e) => return refusal(internal(e)),
    };
    // The invites are real invites: emailed like any other (the link is also in this response,
    // once), listed under pending invites, accepted at /invite/<code>.
    let base = auth.base_for(&headers);
    let inviter: String = store.with_conn(|c| c.query_row("SELECT name FROM users WHERE id = ?1", [&actor], |r| r.get(0))).unwrap_or_else(|_| "An admin".into());
    let mut sent = vec![];
    for inv in created {
        let link = format!("{base}/invite/{}", inv.code);
        let (ok, problem) = if auth.mailer.is_configured() {
            match auth.mailer.send(&crate::auth::invites::invite_email(&auth.server_name, &inviter, "member", &link, &inv.email)).await {
                Ok(()) => (true, None),
                Err(e) => (false, Some(e)),
            }
        } else {
            (false, None)
        };
        let mut v = json!({ "email": inv.email, "link": link, "email_sent": ok });
        if let Some(p) = problem {
            v["email_error"] = json!(p);
        }
        sent.push(v);
    }
    out["invites"] = json!(sent);
    AxJson(out).into_response()
}

async fn undo_route(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let actor = match crate::auth::admin(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let s = store.clone();
    match tokio::task::spawn_blocking(move || undo(&s, &id, &actor)).await {
        Ok(Ok(j)) => AxJson(j).into_response(),
        Ok(Err(e)) => refusal(e),
        Err(e) => refusal(internal(e)),
    }
}

async fn history_route(State(store): State<Arc<Store>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let viewer = match crate::auth::signed_in(&store, &headers) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let seen = store.with_conn(|c| -> rusqlite::Result<bool> {
        let Some(row) = crate::store::read_row(c, &crate::schema::ISSUES, &id)? else { return Ok(false) };
        crate::access::Access::for_user(c, &viewer)?.sees_row(c, "issues", &row)
    });
    match seen {
        Ok(true) => {}
        Ok(false) => return crate::auth::error(StatusCode::NOT_FOUND, "no such issue"),
        Err(e) => return crate::auth::internal(e),
    }
    match history(&store, &id) {
        Ok(entries) => AxJson(json!({ "entries": entries })).into_response(),
        Err(e) => refusal(e),
    }
}
