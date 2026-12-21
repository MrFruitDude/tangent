//! Releases (RLS-01 to RLS-03, RLS-06 to RLS-09, RLS-12, RLS-14): release pipelines, their
//! stages, releases, the issues in each release, and release notes, which make up each
//! pipeline's changelog.
//!
//! - **Pipelines** (`release_pipelines`) model one product/environment build flow. `type` is
//!   `continuous` (each deploy is a release that is already completed) or `scheduled` (planned
//!   releases with dates, collecting issues until someone completes them); it never changes.
//!   `is_production` (default on) marks a production environment; `auto_changelog` writes a
//!   release note each time a production release completes. `team_ids` names the teams closest
//!   to the pipeline; `branch` (and `repository`) the code-host branch it follows.
//! - **Who manages pipelines** (RLS-04): admins create, edit, delete and restore pipelines and
//!   their stages; the workspace permission [`MANAGE_PERMISSION`] can let members too. Releases,
//!   issue links and notes are open to every non-guest.
//! - **Delete and restore** (RLS-06): deleting is an update setting `deleted_at` (any value: the
//!   server stamps now); clearing it restores the pipeline. Nothing in a deleted pipeline
//!   changes. After [`PURGE_DAYS`] the tick removes the pipeline with its stages, releases,
//!   issue links and notes. Removing one for good by hand works only once it is deleted.
//! - **Limit** (RLS-07): the self-hosted stand-in for a plan cap. An admin sets the most
//!   pipelines that may be active at once (`PUT /api/releases/settings {"pipeline_limit": n}`,
//!   `null` for no limit, the default). Deleted pipelines don't count; restoring one needs room.
//! - **Stages** (`release_stages`, RLS-03): every pipeline starts with Planned (planned), In
//!   progress (started), Released (completed) and Canceled (canceled). Scheduled pipelines add,
//!   rename, recolor, reorder, freeze and remove *started* stages; the other three are fixed, and
//!   continuous pipelines keep the defaults. Only started stages freeze, and one started stage
//!   stays unfrozen. A frozen stage's releases take no automatic adds ([`sync`] skips them); an
//!   explicit version, or a person, can still add to them.
//! - **Releases** (`releases`, RLS-08): name, version (unique within the pipeline), commit SHA,
//!   description, planned start and target dates, and a stage of their own pipeline (default:
//!   the first completed stage for continuous pipelines, the first started one for scheduled).
//!   `status` mirrors the stage's type; entering a started stage stamps `started_at` (and the
//!   start date when it has none), a completed or canceled stage `completed_at`/`canceled_at`,
//!   cleared again when the release leaves it. A release never moves between pipelines.
//! - **Issues in releases** (`issue_releases`): an issue may sit in several releases, once each.
//!   People add them by hand (`source` manual); [`sync`] adds them for CI and code-host events
//!   (`source` sync). They go with the issue or the release.
//! - **Release notes** (`release_notes`, RLS-12) are hand-written markdown covering one or more
//!   releases of their pipeline (`release_ids`). The changelog (RLS-14) is a pipeline's notes in
//!   date order (clients sort by the newest covered release). With `auto_changelog` on a
//!   production pipeline, a release reaching a completed stage gets a note made from its
//!   description and issues (`generated`), refreshed while issues are added until a person
//!   edits it. Its issues are kept by reference (`issues: [{id, team_id}]`), never as text, and
//!   each reader gets the entries of the teams they see (`Access::redact`): a private team's
//!   titles never reach people outside it.
//! - **Code-host events** ([`on_pull_request_merged`], [`on_code_event`]): a merged pull request
//!   joins the releases carrying its merge commit; a push or production deployment of a
//!   pipeline's branch records the commit on its release with the issues it ships.
//! - **Recently deleted pipelines** take their releases off issues: issue-facing reads use
//!   [`live_release_ids`] / [`issue_release_rows`].

use crate::schema::{Entity, Kind::*, OnDelete, req, ro, w};
use crate::store::{Ctx, Mutation, MutationError, Store, fail, read_row, record};
use crate::time::{format_ts, parse_ts};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

pub static RELEASE_PIPELINES: Entity = Entity {
    name: "release_pipelines",
    fields: &[
        req("name", Text),
        w("type", Text),
        w("is_production", Bool),
        w("auto_changelog", Bool),
        w("team_ids", Json),
        w("deleted_at", Text),
        w("branch", Text),
        w("repository", Text),
        // RLS-05: scheduled pipelines carry unfinished work forward when a release completes.
        w("carry_over", Bool),
        // RLS-16: glob patterns; only commits touching matching files count (empty: every commit).
        w("path_filters", Json),
        // RLS-13: the template AI-written notes follow, and whether a completed release gets one.
        w("notes_template", Text),
        w("ai_notes", Bool),
        ro("slug_id", Text),
        ro("creator_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

pub static RELEASE_STAGES: Entity = Entity {
    name: "release_stages",
    fields: &[req("pipeline_id", Text), req("name", Text), req("type", Text), w("color", Text), w("position", Real), w("frozen", Bool), ro("created_at", Text)],
};

pub static RELEASES: Entity = Entity {
    name: "releases",
    fields: &[
        req("pipeline_id", Text),
        req("name", Text),
        w("version", Text),
        w("commit_sha", Text),
        w("description", Text),
        w("stage_id", Text),
        w("start_date", Text),
        w("target_date", Text),
        ro("status", Text),
        ro("started_at", Text),
        ro("completed_at", Text),
        ro("canceled_at", Text),
        ro("creator_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

pub static ISSUE_RELEASES: Entity = Entity {
    name: "issue_releases",
    fields: &[req("issue_id", Text), req("release_id", Text), ro("source", Text), ro("creator_id", Text), ro("created_at", Text)],
};

pub static RELEASE_NOTES: Entity = Entity {
    name: "release_notes",
    fields: &[
        req("pipeline_id", Text),
        w("title", Text),
        w("content", Text),
        w("release_ids", Json),
        ro("issues", Json),
        ro("generated", Bool),
        // RLS-13: {model, at, by} while the note is the agent's (ai_writing/release_notes.rs).
        ro("ai", Json),
        ro("creator_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

/// RLS-10: a team's rule moving its issues to `state_id` when a release completes, in any
/// pipeline (`pipeline_ids` empty) or only the listed ones.
pub static RELEASE_STATUS_RULES: Entity = Entity {
    name: "release_status_rules",
    fields: &[
        req("team_id", Text),
        req("state_id", Text),
        w("pipeline_ids", Json),
        w("enabled", Bool),
        ro("creator_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

/// A pipeline takes its notes, releases (and their issue links) and stages with it.
pub static PIPELINE_DEPS: [(&Entity, &str, OnDelete); 3] =
    [(&RELEASE_NOTES, "pipeline_id", OnDelete::Cascade), (&RELEASES, "pipeline_id", OnDelete::Cascade), (&RELEASE_STAGES, "pipeline_id", OnDelete::Cascade)];
/// A release takes its issue links; notes drop it from `release_ids` (`schema::id_list_refs`).
pub static RELEASE_DEPS: [(&Entity, &str, OnDelete); 1] = [(&ISSUE_RELEASES, "release_id", OnDelete::Cascade)];

pub const PIPELINE_TYPES: &[&str] = &["continuous", "scheduled"];
pub const STAGE_TYPES: &[&str] = &["planned", "started", "completed", "canceled"];
/// Days a deleted pipeline can be restored before the tick removes it.
pub const PURGE_DAYS: i64 = 30;
pub const NAME_MAX: usize = 80;
const LIMIT_KEY: &str = "releases.pipeline_limit";
const DAY_MS: i64 = 86_400_000;

/// Every pipeline's starting stages: (name, type, color).
pub const DEFAULT_STAGES: &[(&str, &str, &str)] =
    &[("Planned", "planned", "#A0A4AD"), ("In progress", "started", "#E8B33A"), ("Released", "completed", "#3E9B6B"), ("Canceled", "canceled", "#8C8F96")];

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS release_pipelines (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  type TEXT NOT NULL DEFAULT 'continuous',
  is_production INTEGER NOT NULL DEFAULT 1,
  auto_changelog INTEGER NOT NULL DEFAULT 0,
  team_ids TEXT NOT NULL DEFAULT '[]',
  deleted_at TEXT,
  slug_id TEXT,
  creator_id TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT
);
CREATE TABLE IF NOT EXISTS release_stages (
  id TEXT PRIMARY KEY,
  pipeline_id TEXT NOT NULL REFERENCES release_pipelines(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  type TEXT NOT NULL,
  color TEXT,
  position REAL NOT NULL DEFAULT 0,
  frozen INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS release_stages_pipeline ON release_stages(pipeline_id);
CREATE TABLE IF NOT EXISTS releases (
  id TEXT PRIMARY KEY,
  pipeline_id TEXT NOT NULL REFERENCES release_pipelines(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  version TEXT,
  commit_sha TEXT,
  description TEXT,
  stage_id TEXT REFERENCES release_stages(id),
  start_date TEXT,
  target_date TEXT,
  status TEXT,
  started_at TEXT,
  completed_at TEXT,
  canceled_at TEXT,
  creator_id TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT
);
CREATE INDEX IF NOT EXISTS releases_pipeline ON releases(pipeline_id);
CREATE TABLE IF NOT EXISTS issue_releases (
  id TEXT PRIMARY KEY,
  issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
  release_id TEXT NOT NULL REFERENCES releases(id) ON DELETE CASCADE,
  source TEXT NOT NULL DEFAULT 'manual',
  creator_id TEXT,
  created_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS issue_releases_pair ON issue_releases(issue_id, release_id);
CREATE INDEX IF NOT EXISTS issue_releases_release ON issue_releases(release_id);
CREATE TABLE IF NOT EXISTS release_notes (
  id TEXT PRIMARY KEY,
  pipeline_id TEXT NOT NULL REFERENCES release_pipelines(id) ON DELETE CASCADE,
  title TEXT,
  content TEXT,
  release_ids TEXT NOT NULL DEFAULT '[]',
  generated INTEGER NOT NULL DEFAULT 0,
  creator_id TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT
);
CREATE INDEX IF NOT EXISTS release_notes_pipeline ON release_notes(pipeline_id);
CREATE TABLE IF NOT EXISTS release_status_rules (
  id TEXT PRIMARY KEY,
  team_id TEXT NOT NULL,
  state_id TEXT NOT NULL,
  pipeline_ids TEXT NOT NULL DEFAULT '[]',
  enabled INTEGER NOT NULL DEFAULT 1,
  creator_id TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT
);
CREATE INDEX IF NOT EXISTS release_status_rules_team ON release_status_rules(team_id);
CREATE TABLE IF NOT EXISTS release_pipeline_keys (
  id TEXT PRIMARY KEY,
  pipeline_id TEXT NOT NULL REFERENCES release_pipelines(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  token_hash TEXT NOT NULL UNIQUE,
  prefix TEXT NOT NULL,
  creator_id TEXT,
  created_at TEXT NOT NULL,
  last_used_at TEXT
);
CREATE INDEX IF NOT EXISTS release_pipeline_keys_pipeline ON release_pipeline_keys(pipeline_id);
-- Server-only, never synced: pull request and commit attachments a code-host connector wrote
-- (GitHub, GitLab, Origin, Bitbucket) and nobody has rewritten since. Release rules trust only
-- these (`trusted_code_attachment`).
CREATE TABLE IF NOT EXISTS release_code_attachments (
  attachment_id TEXT PRIMARY KEY,
  connector TEXT NOT NULL,
  recorded_at TEXT NOT NULL
);
"#;

/// Columns added after the first release (wave 12 fixes).
const ADDED: &[(&str, &str, &str)] = &[
    ("release_pipelines", "branch", "TEXT"),
    ("release_pipelines", "repository", "TEXT"),
    ("release_notes", "issues", "TEXT NOT NULL DEFAULT '[]'"),
    // Wave 26 (releases-automation): pipelines made before carry-over keep their old behaviour.
    ("release_pipelines", "carry_over", "INTEGER NOT NULL DEFAULT 0"),
    ("release_pipelines", "path_filters", "TEXT NOT NULL DEFAULT '[]'"),
    // Wave 32 (ai-writing, RLS-13).
    ("release_pipelines", "notes_template", "TEXT"),
    ("release_pipelines", "ai_notes", "INTEGER NOT NULL DEFAULT 0"),
    ("release_notes", "ai", "TEXT"),
];

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)?;
    for (table, column, decl) in ADDED {
        let has: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| r.get(0))?;
        if has == 0 {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))?;
            if *column == "issues" {
                // Generated notes used to spell out every issue's identifier and title in their
                // content, for every reader: keep the description there and the issues by reference.
                let notes: Vec<(String, String)> = conn
                    .prepare("SELECT n.id, value FROM release_notes n, json_each(n.release_ids) WHERE n.generated = 1 GROUP BY n.id")?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<_, _>>()?;
                for (note, release) in notes {
                    let Some(rel) = read_row(conn, &RELEASES, &release)? else { continue };
                    conn.execute("UPDATE release_notes SET content = ?2, issues = ?3 WHERE id = ?1", params![note, note_body(&rel), note_issues(conn, &release)?.to_string()])?;
                }
            }
        }
    }
    Ok(())
}

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn s<'a>(data: &'a Map<String, Json>, k: &str) -> Option<&'a str> {
    data.get(k).and_then(Json::as_str)
}

/// The value after this write: the new one if sent, else the old one.
fn after<'a>(data: &'a Map<String, Json>, before: Option<&'a Json>, k: &str) -> Option<&'a Json> {
    data.get(k).or_else(|| before.and_then(|b| b.get(k))).filter(|v| !v.is_null())
}

fn flag(v: Option<&Json>) -> bool {
    v.is_some_and(|v| v.as_bool().unwrap_or_else(|| v.as_i64() == Some(1)))
}

fn valid_date(d: &str) -> bool {
    d.len() == 10 && jiff::civil::Date::strptime("%Y-%m-%d", d).is_ok()
}

// MARK: limit (RLS-07)

/// The most pipelines that may be active at once, if an admin set one.
pub fn pipeline_limit(store: &Store) -> anyhow::Result<Option<i64>> {
    Ok(store.with_conn(limit_of)?)
}

fn limit_of(c: &Connection) -> rusqlite::Result<Option<i64>> {
    Ok(crate::audit::setting(c, LIMIT_KEY)?.and_then(|v| v.parse().ok()))
}

pub fn set_pipeline_limit(store: &Store, limit: Option<i64>) -> anyhow::Result<()> {
    store.with_conn(|c| crate::audit::set_setting(c, LIMIT_KEY, limit.map(|n| n.to_string()).as_deref()))?;
    Ok(())
}

fn active_count(c: &Connection) -> rusqlite::Result<i64> {
    c.query_row("SELECT COUNT(*) FROM release_pipelines WHERE deleted_at IS NULL", [], |r| r.get(0))
}

fn check_room(tx: &Transaction<'_>, m: &Mutation) -> Result<(), MutationError> {
    if let Some(limit) = limit_of(tx).map_err(db(m))?
        && active_count(tx).map_err(db(m))? >= limit
    {
        return fail(m, format!("this workspace has reached its limit of {limit} release pipelines; delete one or ask an admin to raise the limit"));
    }
    Ok(())
}

// MARK: lookups

/// (type, deleted) of a pipeline, or None when it doesn't exist.
fn pipeline_of(c: &Connection, id: &str) -> rusqlite::Result<Option<(String, bool)>> {
    c.query_row("SELECT type, deleted_at IS NOT NULL FROM release_pipelines WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()
}

fn live_pipeline(tx: &Transaction<'_>, m: &Mutation, id: Option<&str>) -> Result<String, MutationError> {
    let Some(id) = id else { return fail(m, "pipeline_id is required") };
    match pipeline_of(tx, id).map_err(db(m))? {
        None => fail(m, format!("release pipeline '{id}' does not exist")),
        Some((_, true)) => fail(m, "that release pipeline is in Recently deleted; restore it first"),
        Some((kind, false)) => Ok(kind),
    }
}

/// (pipeline, type, frozen) of a stage.
fn stage_of(c: &Connection, id: &str) -> rusqlite::Result<Option<(String, String, bool)>> {
    c.query_row("SELECT pipeline_id, type, frozen FROM release_stages WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()
}

/// The first stage of `kind` in a pipeline (unfrozen ones only when `open`).
fn first_stage(c: &Connection, pipeline: &str, kind: &str, open: bool) -> rusqlite::Result<Option<String>> {
    c.query_row(
        "SELECT id FROM release_stages WHERE pipeline_id = ?1 AND type = ?2 AND (?3 = 0 OR frozen = 0) ORDER BY position, created_at, id LIMIT 1",
        params![pipeline, kind, open],
        |r| r.get(0),
    )
    .optional()
}

fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-').chars().take(40).collect::<String>();
    if out.is_empty() { "pipeline".into() } else { out }
}

fn unique_slug(c: &Connection, name: &str) -> rusqlite::Result<String> {
    let base = slug(name);
    let taken = |s: &str| -> rusqlite::Result<bool> { c.query_row("SELECT COUNT(*) > 0 FROM release_pipelines WHERE slug_id = ?1", [s], |r| r.get(0)) };
    if !taken(&base)? {
        return Ok(base);
    }
    let mut n = 2;
    loop {
        let s = format!("{base}-{n}");
        if !taken(&s)? {
            return Ok(s);
        }
        n += 1;
    }
}

// MARK: writes

/// RLS-04: who creates, edits and deletes a pipeline (and its stages). A pipeline linked to
/// teams is edited by workspace admins and by people who own *every* linked team; one with no
/// teams by admins, or by whoever the workspace permission `manage_release_pipelines` lets
/// (members.rs). Releases, issue links and notes stay open to every non-guest.
pub fn may_edit_pipeline(c: &Connection, actor: &str, teams: &[String]) -> rusqlite::Result<bool> {
    if actor.is_empty() {
        return Ok(true);
    }
    let Some(role) = crate::auth::role_of(c, actor)? else { return Ok(false) };
    if role == "guest" {
        return Ok(false);
    }
    if crate::access::is_admin_role(&role) {
        return Ok(true);
    }
    if teams.is_empty() {
        return crate::members::allowed(c, MANAGE_PERMISSION, actor);
    }
    for t in teams {
        if !crate::teams::is_team_owner(c, t, actor)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A pipeline's linked teams.
pub fn pipeline_teams(c: &Connection, id: &str) -> rusqlite::Result<Vec<String>> {
    let raw: Option<String> = c.query_row("SELECT team_ids FROM release_pipelines WHERE id = ?1", [id], |r| r.get(0)).optional()?;
    Ok(team_list(&raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Json::Null)))
}

fn team_list(v: &Json) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect()
}

fn check_manager(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>, data: Option<&Map<String, Json>>) -> Result<(), MutationError> {
    if ctx.actor_id.is_empty() || !matches!(entity.name, "release_pipelines" | "release_stages") {
        return Ok(());
    }
    let mut lists: Vec<Vec<String>> = vec![];
    if entity.name == "release_pipelines" {
        if let Some(b) = before {
            lists.push(team_list(&b["team_ids"]));
        }
        if let Some(new) = data.and_then(|d| d.get("team_ids")) {
            lists.push(team_list(new));
        } else if before.is_none() {
            lists.push(vec![]);
        }
    } else {
        let pipeline = before.and_then(|b| b["pipeline_id"].as_str()).or_else(|| data.and_then(|d| s(d, "pipeline_id"))).unwrap_or_default();
        lists.push(pipeline_teams(tx, pipeline).map_err(db(m))?);
    }
    for teams in &lists {
        if !may_edit_pipeline(tx, ctx.actor_id, teams).map_err(db(m))? {
            return fail(
                m,
                if teams.is_empty() {
                    "only admins can create, edit or delete release pipelines in this workspace (workspace permission manage_release_pipelines)"
                } else {
                    "only admins and owners of every team linked to this pipeline can edit it"
                },
            );
        }
    }
    Ok(())
}

/// The workspace permission that says who manages release pipelines.
pub const MANAGE_PERMISSION: &str = "manage_release_pipelines";

pub(crate) fn before_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    check_manager(tx, ctx, m, entity, None, Some(data))?;
    let ts = Json::String(ctx.ts.clone());
    match entity.name {
        "release_pipelines" => {
            check_pipeline(tx, m, data, None)?;
            if data.get("deleted_at").is_some_and(|v| !v.is_null()) {
                return fail(m, "a new pipeline can't start deleted");
            }
            check_room(tx, m)?;
            let kind = s(data, "type").unwrap_or("continuous").to_string();
            data.insert("type".into(), json!(kind));
            data.entry("is_production").or_insert(json!(true));
            data.entry("auto_changelog").or_insert(json!(false));
            data.entry("team_ids").or_insert(json!([]));
            // RLS-05: on by default for scheduled pipelines; continuous ones have no next release.
            data.entry("carry_over").or_insert(json!(kind == "scheduled"));
            data.entry("path_filters").or_insert(json!([]));
            if kind != "scheduled" && flag(data.get("carry_over")) {
                return fail(m, "only scheduled pipelines carry unfinished work forward");
            }
            let name = s(data, "name").unwrap_or_default().to_string();
            data.insert("slug_id".into(), json!(unique_slug(tx, &name).map_err(db(m))?));
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        "release_stages" => {
            let pipeline = s(data, "pipeline_id").map(str::to_string);
            let kind = live_pipeline(tx, m, pipeline.as_deref())?;
            let pipeline = pipeline.unwrap_or_default();
            if kind != "scheduled" {
                return fail(m, "only scheduled pipelines add stages; continuous pipelines keep theirs");
            }
            if s(data, "type") != Some("started") {
                return fail(m, "only started stages can be added");
            }
            check_stage_name(m, data)?;
            if data.get("position").is_none_or(Json::is_null) {
                // After the last started stage, before the completed ones.
                let last: f64 = tx
                    .query_row("SELECT COALESCE(MAX(position), 0) FROM release_stages WHERE pipeline_id = ?1 AND type IN ('planned', 'started')", [&pipeline], |r| r.get(0))
                    .map_err(db(m))?;
                let next: Option<f64> = tx
                    .query_row("SELECT MIN(position) FROM release_stages WHERE pipeline_id = ?1 AND position > ?2", params![pipeline, last], |r| r.get(0))
                    .map_err(db(m))?;
                data.insert("position".into(), json!(next.map(|n| (last + n) / 2.0).unwrap_or(last + 1.0)));
            }
            data.entry("frozen").or_insert(json!(false));
            data.insert("created_at".into(), ts);
        }
        "releases" => {
            let pipeline = s(data, "pipeline_id").map(str::to_string);
            let kind = live_pipeline(tx, m, pipeline.as_deref())?;
            let pipeline = pipeline.unwrap_or_default();
            if data.get("stage_id").is_none_or(Json::is_null) {
                let want = if kind == "continuous" { "completed" } else { "started" };
                let st = first_stage(tx, &pipeline, want, false).map_err(db(m))?;
                data.insert("stage_id".into(), json!(st));
            }
            check_release(tx, ctx, m, &pipeline, data, None)?;
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        "issue_releases" => {
            let issue = s(data, "issue_id").unwrap_or_default().to_string();
            let release = s(data, "release_id").unwrap_or_default().to_string();
            let exists: bool = tx.query_row("SELECT COUNT(*) > 0 FROM issues WHERE id = ?1", [&issue], |r| r.get(0)).map_err(db(m))?;
            if !exists {
                return fail(m, format!("issue '{issue}' does not exist"));
            }
            let pipeline: Option<String> = tx.query_row("SELECT pipeline_id FROM releases WHERE id = ?1", [&release], |r| r.get(0)).optional().map_err(db(m))?;
            let Some(pipeline) = pipeline else { return fail(m, format!("release '{release}' does not exist")) };
            live_pipeline(tx, m, Some(&pipeline))?;
            let dup: bool = tx.query_row("SELECT COUNT(*) > 0 FROM issue_releases WHERE issue_id = ?1 AND release_id = ?2", [&issue, &release], |r| r.get(0)).map_err(db(m))?;
            if dup {
                return fail(m, "that issue is already in this release");
            }
            if !data.contains_key("source") {
                data.insert("source".into(), json!("manual"));
            }
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts);
        }
        "release_status_rules" => {
            check_status_rule(tx, ctx, m, None, data)?;
            data.entry("pipeline_ids").or_insert(json!([]));
            data.entry("enabled").or_insert(json!(true));
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        "release_notes" => {
            let pipeline = s(data, "pipeline_id").map(str::to_string);
            live_pipeline(tx, m, pipeline.as_deref())?;
            check_note(tx, m, pipeline.as_deref().unwrap_or_default(), data)?;
            data.entry("release_ids").or_insert(json!([]));
            data.insert("issues".into(), json!([]));
            if !data.contains_key("generated") {
                data.insert("generated".into(), json!(false));
            }
            data.insert("creator_id".into(), json!(ctx.actor_id));
            data.insert("created_at".into(), ts.clone());
            data.insert("updated_at".into(), ts);
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn before_update(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    check_manager(tx, ctx, m, entity, Some(before), Some(data))?;
    let ts = Json::String(ctx.ts.clone());
    let pid = |b: &Json| b["pipeline_id"].as_str().unwrap_or_default().to_string();
    match entity.name {
        "release_pipelines" => {
            if data.get("type").is_some_and(|t| t.as_str() != before["type"].as_str()) {
                return fail(m, "a pipeline's type cannot change");
            }
            let deleted = before["deleted_at"].is_string();
            match data.get("deleted_at") {
                Some(Json::Null) if deleted => {
                    if data.len() > 1 {
                        return fail(m, "restore the pipeline before changing it");
                    }
                    check_room(tx, m)?;
                }
                Some(Json::Null) => {
                    data.remove("deleted_at");
                }
                Some(_) if deleted => {
                    data.remove("deleted_at");
                }
                Some(_) => {
                    data.insert("deleted_at".into(), ts.clone());
                }
                None if deleted => return fail(m, "that release pipeline is in Recently deleted; restore it first"),
                None => {}
            }
            check_pipeline(tx, m, data, Some(before))?;
            if before["type"] != "scheduled" && data.get("carry_over").is_some_and(|v| flag(Some(v))) {
                return fail(m, "only scheduled pipelines carry unfinished work forward");
            }
            if !data.is_empty() {
                data.insert("updated_at".into(), ts);
            }
        }
        "release_stages" => {
            live_pipeline(tx, m, Some(&pid(before)))?;
            if before["type"] != "started" {
                return fail(m, "only started stages can be edited");
            }
            for k in ["pipeline_id", "type"] {
                if data.get(k).is_some_and(|v| v != &before[k]) {
                    return fail(m, format!("a stage's {} cannot change", k.trim_end_matches("_id")));
                }
            }
            if data.contains_key("name") {
                check_stage_name(m, data)?;
            }
            if data.get("frozen").is_some_and(|v| flag(Some(v))) && !flag(before.get("frozen")) {
                let open: i64 = tx
                    .query_row("SELECT COUNT(*) FROM release_stages WHERE pipeline_id = ?1 AND type = 'started' AND frozen = 0 AND id != ?2", [&pid(before), &m.id], |r| r.get(0))
                    .map_err(db(m))?;
                if open == 0 {
                    return fail(m, "at least one started stage must stay unfrozen");
                }
            }
        }
        "releases" => {
            let pipeline = pid(before);
            live_pipeline(tx, m, Some(&pipeline))?;
            if data.get("pipeline_id").is_some_and(|v| v.as_str() != Some(pipeline.as_str())) {
                return fail(m, "a release cannot move to another pipeline");
            }
            check_release(tx, ctx, m, &pipeline, data, Some(before))?;
            if !data.is_empty() {
                data.insert("updated_at".into(), ts);
            }
        }
        "issue_releases" => return fail(m, "an issue's place in a release cannot change; remove it and add it again"),
        "release_status_rules" => {
            if data.get("team_id").is_some_and(|v| v != &before["team_id"]) {
                return fail(m, "a release automation stays with its team");
            }
            check_status_rule(tx, ctx, m, Some(before), data)?;
            if !data.is_empty() {
                data.insert("updated_at".into(), ts);
            }
        }
        "release_notes" => {
            let pipeline = pid(before);
            live_pipeline(tx, m, Some(&pipeline))?;
            if data.get("pipeline_id").is_some_and(|v| v.as_str() != Some(pipeline.as_str())) {
                return fail(m, "a release note cannot move to another pipeline");
            }
            check_note(tx, m, &pipeline, data)?;
            // A person's edit makes a generated note theirs: it stops refreshing.
            if !ctx.actor_id.is_empty() && (data.contains_key("content") || data.contains_key("title")) {
                data.insert("generated".into(), json!(false));
                data.insert("ai".into(), Json::Null);
            }
            if !data.is_empty() {
                data.insert("updated_at".into(), ts);
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn before_delete(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, before: &Json) -> Result<(), MutationError> {
    check_manager(tx, ctx, m, entity, Some(before), None)?;
    let pid = before["pipeline_id"].as_str().unwrap_or_default();
    match entity.name {
        "release_pipelines" if before["deleted_at"].is_null() => fail(m, "delete a pipeline by moving it to Recently deleted (set deleted_at) first"),
        "release_status_rules" => check_status_rule(tx, ctx, m, Some(before), &mut Map::new()),
        "release_stages" => {
            if before["type"] != "started" {
                return fail(m, "only started stages can be removed");
            }
            let used: i64 = tx.query_row("SELECT COUNT(*) FROM releases WHERE stage_id = ?1", [&m.id], |r| r.get(0)).map_err(db(m))?;
            if used > 0 {
                return fail(m, "move this stage's releases to another stage first");
            }
            let open: i64 = tx
                .query_row("SELECT COUNT(*) FROM release_stages WHERE pipeline_id = ?1 AND type = 'started' AND frozen = 0 AND id != ?2", [pid, &m.id], |r| r.get(0))
                .map_err(db(m))?;
            if open == 0 {
                return fail(m, "a pipeline keeps at least one unfrozen started stage");
            }
            Ok(())
        }
        "releases" | "issue_releases" | "release_notes" => {
            let pipeline = match entity.name {
                "issue_releases" => tx
                    .query_row("SELECT pipeline_id FROM releases WHERE id = ?1", [before["release_id"].as_str().unwrap_or_default()], |r| r.get::<_, String>(0))
                    .optional()
                    .map_err(db(m))?,
                _ => Some(pid.to_string()),
            };
            match pipeline {
                Some(p) if pipeline_of(tx, &p).map_err(db(m))?.is_some_and(|(_, d)| d) => fail(m, "that release pipeline is in Recently deleted; restore it first"),
                _ => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

fn check_pipeline(tx: &Transaction<'_>, m: &Mutation, data: &mut Map<String, Json>, _before: Option<&Json>) -> Result<(), MutationError> {
    if let Some(name) = data.get("name") {
        let name = name.as_str().unwrap_or_default().trim().to_string();
        if name.is_empty() || name.chars().count() > NAME_MAX {
            return fail(m, format!("a pipeline needs a name of 1 to {NAME_MAX} characters"));
        }
        data.insert("name".into(), json!(name));
    }
    if let Some(t) = data.get("type")
        && !PIPELINE_TYPES.contains(&t.as_str().unwrap_or_default())
    {
        return fail(m, "a pipeline is continuous or scheduled");
    }
    for k in ["branch", "repository"] {
        match data.get(k) {
            None | Some(Json::Null) => {}
            Some(Json::String(v)) => {
                let v = v.trim().to_string();
                if k == "repository" && !v.is_empty() && v.split('/').filter(|p| !p.is_empty()).count() != 2 {
                    return fail(m, "repository is owner/name, such as tangent-dev/tangent");
                }
                data.insert(k.into(), if v.is_empty() { Json::Null } else { json!(v) });
            }
            Some(_) => return fail(m, format!("{k} must be text")),
        }
    }
    if let Some(v) = data.get("path_filters") {
        let list = match v {
            Json::Null => vec![],
            Json::Array(a) => a.clone(),
            _ => return fail(m, "path_filters must be a list of glob patterns"),
        };
        let mut out = vec![];
        for p in list {
            let Some(p) = p.as_str().map(str::trim) else { return fail(m, "path_filters must be a list of glob patterns") };
            if p.is_empty() || p == "!" {
                continue;
            }
            if p.chars().count() > 200 {
                return fail(m, "a path filter is at most 200 characters");
            }
            if !out.contains(&json!(p)) {
                out.push(json!(p));
            }
        }
        if out.len() > 50 {
            return fail(m, "a pipeline has at most 50 path filters");
        }
        data.insert("path_filters".into(), Json::Array(out));
    }
    if let Some(t) = data.get("notes_template")
        && !t.is_null()
        && t.as_str().is_none_or(|t| t.chars().count() > crate::ai_writing::release_notes::MAX_TEMPLATE)
    {
        return fail(m, format!("notes_template is text of at most {} characters", crate::ai_writing::release_notes::MAX_TEMPLATE));
    }
    if let Some(teams) = data.get("team_ids") {
        let Some(list) = teams.as_array() else { return fail(m, "team_ids must be a list") };
        for t in list {
            let t = t.as_str().unwrap_or_default();
            let ok: bool = tx.query_row("SELECT COUNT(*) > 0 FROM teams WHERE id = ?1", [t], |r| r.get(0)).map_err(db(m))?;
            if !ok {
                return fail(m, format!("team '{t}' does not exist"));
            }
        }
    }
    Ok(())
}

/// RLS-10: a team's release automation is team configuration, like its statuses (MEM-11):
/// anyone but guests who sees the team sets it (members or not, as the apps show), only owners
/// and admins when the team keeps its settings with owners; a private team's stay inside it. The status is one
/// of the team's; pipelines must exist.
fn check_status_rule(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, before: Option<&Json>, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let team = data.get("team_id").or_else(|| before.map(|b| &b["team_id"])).and_then(Json::as_str).unwrap_or_default().to_string();
    let exists: bool = tx.query_row("SELECT COUNT(*) > 0 FROM teams WHERE id = ?1", [&team], |r| r.get(0)).map_err(db(m))?;
    if !exists {
        return fail(m, format!("team '{team}' does not exist"));
    }
    if !ctx.actor_id.is_empty() {
        let role = crate::auth::role_of(tx, ctx.actor_id).map_err(db(m))?;
        if role.as_deref().is_none_or(|r| r == "guest") {
            return fail(m, "guests can't change release automations");
        }
        let owner_only: bool = tx.query_row("SELECT COALESCE(owner_only_config, 0) = 1 FROM teams WHERE id = ?1", [&team], |r| r.get(0)).map_err(db(m))?;
        if owner_only && !crate::teams::manages(tx, &team, ctx.actor_id).map_err(db(m))? {
            return fail(m, "only admins and team owners change this team's settings");
        }
    }
    if let Some(state) = data.get("state_id") {
        let state = state.as_str().unwrap_or_default();
        let ok: bool = tx.query_row("SELECT COUNT(*) > 0 FROM workflow_states WHERE id = ?1 AND team_id = ?2", [state, &team], |r| r.get(0)).map_err(db(m))?;
        if !ok {
            return fail(m, "a release automation moves issues to one of its team's statuses");
        }
    }
    if let Some(v) = data.get("pipeline_ids") {
        let list = match v {
            Json::Null => vec![],
            Json::Array(a) => a.clone(),
            _ => return fail(m, "pipeline_ids must be a list"),
        };
        let mut out: Vec<Json> = vec![];
        for p in list {
            let p = p.as_str().unwrap_or_default();
            if pipeline_of(tx, p).map_err(db(m))?.is_none() {
                return fail(m, format!("release pipeline '{p}' does not exist"));
            }
            if !out.contains(&json!(p)) {
                out.push(json!(p));
            }
        }
        data.insert("pipeline_ids".into(), Json::Array(out));
    }
    Ok(())
}

fn check_stage_name(m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let name = s(data, "name").unwrap_or_default().trim().to_string();
    if name.is_empty() || name.chars().count() > NAME_MAX {
        return fail(m, format!("a stage needs a name of 1 to {NAME_MAX} characters"));
    }
    data.insert("name".into(), json!(name));
    Ok(())
}

/// Name, version, dates and stage; the stage decides status and the lifecycle times.
fn check_release(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, pipeline: &str, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    if let Some(name) = data.get("name") {
        let name = name.as_str().unwrap_or_default().trim().to_string();
        if name.is_empty() || name.chars().count() > NAME_MAX {
            return fail(m, format!("a release needs a name of 1 to {NAME_MAX} characters"));
        }
        data.insert("name".into(), json!(name));
    }
    if let Some(v) = data.get("version").and_then(Json::as_str).map(|v| v.trim().to_string()) {
        if v.is_empty() {
            data.insert("version".into(), Json::Null);
        } else {
            let taken: bool = tx
                .query_row("SELECT COUNT(*) > 0 FROM releases WHERE pipeline_id = ?1 AND version = ?2 AND id != ?3", params![pipeline, v, m.id], |r| r.get(0))
                .map_err(db(m))?;
            if taken {
                return fail(m, format!("another release in this pipeline already has version {v}"));
            }
            data.insert("version".into(), json!(v));
        }
    }
    for k in ["start_date", "target_date"] {
        if let Some(d) = data.get(k).and_then(Json::as_str)
            && !valid_date(d)
        {
            return fail(m, format!("{k} must be a date (YYYY-MM-DD)"));
        }
    }
    if let Some(stage) = data.get("stage_id") {
        let Some(sid) = stage.as_str() else { return fail(m, "a release needs a stage") };
        let Some((sp, kind, _)) = stage_of(tx, sid).map_err(db(m))? else { return fail(m, format!("stage '{sid}' does not exist")) };
        if sp != pipeline {
            return fail(m, "that stage belongs to another pipeline");
        }
        let old_kind = before.and_then(|b| b["status"].as_str());
        if old_kind != Some(kind.as_str()) {
            data.insert("status".into(), json!(kind));
            let now = json!(ctx.ts);
            let had_start = after(data, before, "started_at").is_some();
            let had_date = after(data, before, "start_date").is_some();
            match kind.as_str() {
                "started" => {
                    if !had_start {
                        data.insert("started_at".into(), now.clone());
                    }
                    if !had_date {
                        data.insert("start_date".into(), json!(&ctx.ts[..10]));
                    }
                }
                "completed" => {
                    data.insert("completed_at".into(), now.clone());
                }
                "canceled" => {
                    data.insert("canceled_at".into(), now.clone());
                }
                _ => {}
            }
            if kind != "completed" && before.is_some_and(|b| b["completed_at"].is_string()) {
                data.insert("completed_at".into(), Json::Null);
            }
            if kind != "canceled" && before.is_some_and(|b| b["canceled_at"].is_string()) {
                data.insert("canceled_at".into(), Json::Null);
            }
        }
    } else if before.is_none() {
        return fail(m, "this pipeline has no stage for a new release");
    }
    Ok(())
}

fn check_note(tx: &Transaction<'_>, m: &Mutation, pipeline: &str, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if let Some(ids) = data.get("release_ids") {
        let Some(list) = ids.as_array() else { return fail(m, "release_ids must be a list") };
        if list.is_empty() {
            return fail(m, "a release note covers at least one release");
        }
        let mut seen = vec![];
        for r in list {
            let r = r.as_str().unwrap_or_default();
            let p: Option<String> = tx.query_row("SELECT pipeline_id FROM releases WHERE id = ?1", [r], |x| x.get(0)).optional().map_err(db(m))?;
            match p {
                None => return fail(m, format!("release '{r}' does not exist")),
                Some(p) if p != pipeline => return fail(m, "a note covers releases of its own pipeline"),
                _ => {}
            }
            if !seen.contains(&r) {
                seen.push(r);
            }
        }
        data.insert("release_ids".into(), json!(seen));
    }
    if let Some(t) = data.get("title").and_then(Json::as_str).map(|t| t.trim().to_string()) {
        data.insert("title".into(), if t.is_empty() { Json::Null } else { json!(t) });
    }
    Ok(())
}

/// After a write applied: a new pipeline gets its stages; a production release that reached a
/// completed stage, or an issue added to or removed from one, refreshes its changelog note.
pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> Result<(), MutationError> {
    let mid = m.mutation_id.as_deref();
    match entity.name {
        "release_pipelines" if before.is_none() => {
            for (i, (name, kind, color)) in DEFAULT_STAGES.iter().enumerate() {
                let id = new_id();
                tx.execute(
                    "INSERT INTO release_stages (id, pipeline_id, name, type, color, position, frozen, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
                    params![id, m.id, name, kind, color, i as f64, ctx.ts],
                )
                .map_err(db(m))?;
                record(tx, ctx, &RELEASE_STAGES, &id, mid).map_err(db(m))?;
            }
        }
        "releases" => {
            let was = before.and_then(|b| b["status"].as_str());
            let now: Option<String> = tx.query_row("SELECT status FROM releases WHERE id = ?1", [&m.id], |r| r.get(0)).optional().map_err(db(m))?.flatten();
            if now.as_deref() == Some("completed") && was != Some("completed") {
                // RLS-10 first (merged work turns done), then RLS-05 moves what is still open.
                apply_status_rules(tx, ctx, &m.id, None).map_err(db(m))?;
                carry_over(tx, ctx, &m.id).map_err(db(m))?;
                refresh_auto_note(tx, ctx, &m.id, true).map_err(db(m))?;
                crate::ai_writing::release_notes::queue(tx, ctx, &m.id).map_err(db(m))?;
            }
        }
        // RLS-11: a pull request linked to another issue brings it into the PR's releases.
        "attachments" => {
            let linked_now = |row: &Json| row["kind"] == "pull_request" && pr_link_counts(&row["metadata"]);
            let row = read_row(tx, &crate::schema::ATTACHMENTS, &m.id).map_err(db(m))?;
            let was_trusted = before.is_some() && trusted_code_attachment(tx, &m.id).map_err(db(m))?;
            let trusted = record_code_provenance(tx, ctx, &m.id, before, row.as_ref()).map_err(db(m))?;
            if let Some(row) = row
                && trusted
                && linked_now(&row)
                && (!was_trusted || before.is_none_or(|b| !linked_now(b)))
            {
                pull_into_pr_releases(tx, ctx, &row).map_err(db(m))?;
            }
        }
        // An issue moved team: notes listing it carry its new team, so each reader's list follows.
        "issues" => {
            let team: Option<String> = tx.query_row("SELECT team_id FROM issues WHERE id = ?1", [&m.id], |r| r.get(0)).optional().map_err(db(m))?;
            if let (Some(b), Some(team)) = (before, team)
                && b["team_id"].as_str() != Some(team.as_str())
            {
                retag_issue(tx, ctx, &m.id, &team).map_err(db(m))?;
            }
        }
        "issue_releases" => {
            let release = match before {
                Some(b) => b["release_id"].as_str().map(str::to_string),
                None => tx.query_row("SELECT release_id FROM issue_releases WHERE id = ?1", [&m.id], |r| r.get(0)).optional().map_err(db(m))?,
            };
            if let Some(r) = release {
                refresh_auto_note(tx, ctx, &r, false).map_err(db(m))?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Write the changelog note of a completed release in a production pipeline with
/// `auto_changelog` on: make it (`create`) or rewrite a generated one nobody edited.
///
/// RLS-14: the note's `content` is the release's description; its issues are kept by reference
/// in `issues` (`[{id, team_id}]`), never spelled out. Each reader gets the entries of the teams
/// they see (`Access::redact`), and apps draw each listed issue from their own replica, so a
/// private team's titles reach only its members.
fn refresh_auto_note(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, release: &str, create: bool) -> rusqlite::Result<()> {
    let Some(rel) = read_row(tx, &RELEASES, release)? else { return Ok(()) };
    if rel["status"] != "completed" {
        return Ok(());
    }
    let pipeline = rel["pipeline_id"].as_str().unwrap_or_default().to_string();
    let Some(p) = read_row(tx, &RELEASE_PIPELINES, &pipeline)? else { return Ok(()) };
    if !flag(p.get("is_production")) || !flag(p.get("auto_changelog")) || p["deleted_at"].is_string() {
        return Ok(());
    }
    let existing: Vec<(String, bool)> = tx
        .prepare("SELECT id, generated FROM release_notes WHERE pipeline_id = ?1 AND EXISTS (SELECT 1 FROM json_each(release_notes.release_ids) WHERE value = ?2)")?
        .query_map([&pipeline, release], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let content = note_body(&rel);
    let issues = note_issues(tx, release)?.to_string();
    match existing.first() {
        Some((id, true)) => {
            let same: bool = tx.query_row("SELECT content IS ?2 AND issues IS ?3 FROM release_notes WHERE id = ?1", params![id, content, issues], |r| r.get(0))?;
            if !same {
                tx.execute("UPDATE release_notes SET content = ?2, issues = ?3, updated_at = ?4 WHERE id = ?1", params![id, content, issues, ctx.ts])?;
                record(tx, ctx, &RELEASE_NOTES, id, None)?;
            }
        }
        Some((_, false)) => {}
        None if create => {
            let id = new_id();
            tx.execute(
                "INSERT INTO release_notes (id, pipeline_id, title, content, release_ids, issues, generated, creator_id, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, NULL, ?7, ?7)",
                params![id, pipeline, rel["name"].as_str(), content, json!([release]).to_string(), issues, ctx.ts],
            )?;
            record(tx, ctx, &RELEASE_NOTES, &id, None)?;
        }
        None => {}
    }
    Ok(())
}

/// A generated note's text: the release's description (its issues are listed by reference).
fn note_body(rel: &Json) -> String {
    rel["description"].as_str().map(str::trim).unwrap_or_default().to_string()
}

/// A release's issues for its note, in the order they joined: `[{id, team_id}]`.
fn note_issues(c: &Connection, release: &str) -> rusqlite::Result<Json> {
    let issues: Vec<Json> = c
        .prepare("SELECT i.id, i.team_id FROM issue_releases r JOIN issues i ON i.id = r.issue_id WHERE r.release_id = ?1 AND i.trashed_at IS NULL ORDER BY r.created_at, i.number")?
        .query_map([release], |r| Ok(json!({ "id": r.get::<_, String>(0)?, "team_id": r.get::<_, Option<String>>(1)? })))?
        .collect::<Result<_, _>>()?;
    Ok(Json::Array(issues))
}

/// The entries of a note's `issues` a reader may see: those of teams they see.
pub fn issues_for(access: &crate::access::Access, issues: &Json) -> Json {
    Json::Array(issues.as_array().into_iter().flatten().filter(|i| i["team_id"].as_str().is_some_and(|t| access.sees_team(t))).cloned().collect())
}

/// Issue `issue` now lives in `team`: rewrite the team of its entries in release notes.
fn retag_issue(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue: &str, team: &str) -> rusqlite::Result<()> {
    let notes: Vec<(String, String)> = tx
        .prepare("SELECT id, issues FROM release_notes WHERE EXISTS (SELECT 1 FROM json_each(release_notes.issues) WHERE json_extract(value, '$.id') = ?1)")?
        .query_map([issue], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, list) in notes {
        let mut list: Json = serde_json::from_str(&list).unwrap_or(json!([]));
        for e in list.as_array_mut().into_iter().flatten() {
            if e["id"] == issue {
                e["team_id"] = json!(team);
            }
        }
        tx.execute("UPDATE release_notes SET issues = ?2 WHERE id = ?1", params![id, list.to_string()])?;
        record(tx, ctx, &RELEASE_NOTES, &id, None)?;
    }
    Ok(())
}

/// Release rows and issue links an issue-facing read may use: those of live pipelines. A
/// pipeline in Recently deleted takes its releases off issues (filters, rules, alerts, the
/// APIs) until it is restored.
pub fn live_release_ids(c: &Connection) -> rusqlite::Result<std::collections::HashSet<String>> {
    c.prepare_cached("SELECT r.id FROM releases r JOIN release_pipelines p ON p.id = r.pipeline_id WHERE p.deleted_at IS NULL")?.query_map([], |r| r.get(0))?.collect()
}

/// The releases (of live pipelines) and links of the given issues, for view evaluators.
pub(crate) fn issue_release_rows(c: &Connection, issues: &[&str]) -> rusqlite::Result<(Vec<Json>, Vec<Json>)> {
    let ids = Json::Array(issues.iter().map(|i| json!(i)).collect()).to_string();
    let links = crate::compat::db::rows(
        c,
        &ISSUE_RELEASES,
        "WHERE issue_id IN (SELECT value FROM json_each(?1)) AND release_id IN (SELECT r.id FROM releases r JOIN release_pipelines p ON p.id = r.pipeline_id WHERE p.deleted_at IS NULL)",
        [&ids],
    )?;
    let rel_ids = Json::Array(links.iter().map(|l| l["release_id"].clone()).collect()).to_string();
    let releases = crate::compat::db::rows(c, &RELEASES, "WHERE id IN (SELECT value FROM json_each(?1))", [&rel_ids])?;
    Ok((links, releases))
}

// MARK: automatic adds (CI and code-host events)

/// Add issues to a pipeline's release automatically, as CI or a code-host event would. With a
/// `version`, the release carrying it (made when missing) takes them, frozen or not. Without
/// one, continuous pipelines reuse the release with the same commit SHA or make a completed
/// release named after it; scheduled pipelines pick the earliest release in an unfrozen started
/// stage, starting one when every started release is frozen. Issues already in the release are
/// skipped. Returns the release's id.
pub(crate) fn sync(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, pipeline: &str, version: Option<&str>, sha: Option<&str>, issue_ids: &[String]) -> rusqlite::Result<Result<String, String>> {
    sync_named(tx, ctx, pipeline, None, version, sha, issue_ids)
}

/// [`sync`], naming a release it makes `name` (CI: `--name`); otherwise the version or short SHA.
pub(crate) fn sync_named(
    tx: &Transaction<'_>,
    ctx: &mut Ctx<'_>,
    pipeline: &str,
    name: Option<&str>,
    version: Option<&str>,
    sha: Option<&str>,
    issue_ids: &[String],
) -> rusqlite::Result<Result<String, String>> {
    let name = name.map(str::trim).filter(|v| !v.is_empty());
    let version = version.map(str::trim).filter(|v| !v.is_empty());
    let sha = sha.map(str::trim).filter(|v| !v.is_empty());
    let kind = match pipeline_of(tx, pipeline)? {
        None => return Ok(Err(format!("release pipeline '{pipeline}' does not exist"))),
        Some((_, true)) => return Ok(Err("that release pipeline is in Recently deleted".into())),
        Some((k, false)) => k,
    };
    let find = |sql: &str, p: &dyn rusqlite::ToSql| -> rusqlite::Result<Option<String>> { tx.query_row(sql, params![pipeline, p], |r| r.get(0)).optional() };
    let by_sha = match sha {
        Some(h) => find("SELECT id FROM releases WHERE pipeline_id = ?1 AND commit_sha = ?2 ORDER BY created_at LIMIT 1", &h)?,
        None => None,
    };
    let mut target = match (version, kind.as_str()) {
        (Some(v), _) => find("SELECT id FROM releases WHERE pipeline_id = ?1 AND version = ?2", &v)?,
        // The release already built from this commit takes it (continuous: one per deploy).
        (None, _) if by_sha.is_some() => by_sha,
        (None, "continuous") => None,
        _ => tx
            .query_row(
                "SELECT r.id FROM releases r JOIN release_stages s ON s.id = r.stage_id WHERE r.pipeline_id = ?1 AND s.type = 'started' AND s.frozen = 0
                 ORDER BY COALESCE(r.start_date, '9999'), r.created_at, r.id LIMIT 1",
                [pipeline],
                |r| r.get(0),
            )
            .optional()?,
    };
    let mut created = false;
    if target.is_none() {
        let (stage_kind, open) = if kind == "continuous" { ("completed", false) } else { ("started", true) };
        let Some(stage) = first_stage(tx, pipeline, stage_kind, open)? else { return Ok(Err("this pipeline has no stage to put a release in".into())) };
        let name = name
            .map(str::to_string)
            .or_else(|| version.map(str::to_string))
            .or_else(|| sha.map(|h| h.chars().take(7).collect()))
            .unwrap_or_else(|| format!("Release {}", &ctx.ts[..10]));
        let id = new_id();
        let mut data = Map::new();
        data.insert("pipeline_id".into(), json!(pipeline));
        data.insert("name".into(), json!(name));
        data.insert("stage_id".into(), json!(stage));
        if let Some(v) = version.or(if kind == "continuous" { sha } else { None }) {
            data.insert("version".into(), json!(v));
        }
        if let Some(h) = sha {
            data.insert("commit_sha".into(), json!(h));
        }
        let m = Mutation { mutation_id: None, entity: "releases".into(), id: id.clone(), kind: "create".into(), data };
        if let Err(e) = crate::store::apply_internal(tx, ctx, &m) {
            return Ok(Err(e.message));
        }
        target = Some(id);
        created = true;
    }
    let release = target.unwrap_or_default();
    if !created && let Some(h) = sha {
        let had: Option<String> = tx.query_row("SELECT commit_sha FROM releases WHERE id = ?1", [&release], |r| r.get(0))?;
        if had.as_deref() != Some(h) {
            tx.execute("UPDATE releases SET commit_sha = ?2, updated_at = ?3 WHERE id = ?1", params![release, h, ctx.ts])?;
            record(tx, ctx, &RELEASES, &release, None)?;
        }
    }
    let added = add_issues(tx, ctx, &release, issue_ids)?;
    joined(tx, ctx, &release, &added)?;
    if !added.is_empty() || created {
        refresh_auto_note(tx, ctx, &release, true)?;
    }
    Ok(Ok(release))
}

/// Add issues to a release as an automatic add (`source` sync), skipping trashed issues and
/// ones already in it. The issues added.
fn add_issues(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, release: &str, issue_ids: &[String]) -> rusqlite::Result<Vec<String>> {
    let mut added = vec![];
    for issue in issue_ids {
        let exists: bool = tx.query_row("SELECT COUNT(*) > 0 FROM issues WHERE id = ?1 AND trashed_at IS NULL", [issue], |r| r.get(0))?;
        let dup: bool = tx.query_row("SELECT COUNT(*) > 0 FROM issue_releases WHERE issue_id = ?1 AND release_id = ?2", [issue, release], |r| r.get(0))?;
        if !exists || dup {
            continue;
        }
        let id = new_id();
        let creator = (!ctx.actor_id.is_empty()).then_some(ctx.actor_id);
        tx.execute(
            "INSERT INTO issue_releases (id, issue_id, release_id, source, creator_id, created_at) VALUES (?1, ?2, ?3, 'sync', ?4, ?5)",
            params![id, issue, release, creator, ctx.ts],
        )?;
        record(tx, ctx, &ISSUE_RELEASES, &id, None)?;
        added.push(issue.clone());
    }
    Ok(added)
}

/// Issues that joined a release automatically: when it has already shipped, its status
/// automations run for them (RLS-10, RLS-11).
fn joined(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, release: &str, added: &[String]) -> rusqlite::Result<()> {
    if added.is_empty() {
        return Ok(());
    }
    let status: Option<String> = tx.query_row("SELECT status FROM releases WHERE id = ?1", [release], |r| r.get(0)).optional()?.flatten();
    if status.as_deref() == Some("completed") {
        apply_status_rules(tx, ctx, release, Some(added))?;
    }
    Ok(())
}

// MARK: trusted code-host links

/// Connectors whose pull request and commit attachments release rules trust: the code hosts.
const CODE_HOST_CONNECTORS: &[&str] = &[crate::github_app::PROVIDER, crate::gitlab::PROVIDER, crate::origin::PROVIDER, "bitbucket", "codehost"];

/// Attachment fields that carry what a code host reported. A person rewriting any of them
/// (through `/api/mutate`, the GraphQL API or MCP) makes the attachment untrusted.
const CODE_FIELDS: &[&str] = &["issue_id", "kind", "url", "metadata"];

/// Keep `release_code_attachments` in step after an attachment write, and say whether the row
/// is now trusted: a pull request or commit a code-host connector wrote (`Store::mutate_connector`)
/// and nobody else has rewritten since. Release rules ignore every other pull request and commit
/// attachment, so a faked "merged closing pull request" moves nothing.
fn record_code_provenance(tx: &Transaction<'_>, ctx: &Ctx<'_>, id: &str, before: Option<&Json>, row: Option<&Json>) -> rusqlite::Result<bool> {
    let Some(row) = row else {
        tx.execute("DELETE FROM release_code_attachments WHERE attachment_id = ?1", [id])?;
        return Ok(false);
    };
    let code_kind = matches!(row["kind"].as_str(), Some("pull_request" | "commit"));
    if let Some(connector) = ctx.connector.filter(|c| CODE_HOST_CONNECTORS.contains(c))
        && code_kind
    {
        tx.execute(
            "INSERT INTO release_code_attachments (attachment_id, connector, recorded_at) VALUES (?1, ?2, ?3) \
             ON CONFLICT(attachment_id) DO UPDATE SET connector = excluded.connector, recorded_at = excluded.recorded_at",
            params![id, connector, ctx.ts],
        )?;
        return Ok(true);
    }
    let rewritten = !code_kind || before.is_none_or(|b| CODE_FIELDS.iter().any(|f| b[*f] != row[*f]));
    if rewritten {
        tx.execute("DELETE FROM release_code_attachments WHERE attachment_id = ?1", [id])?;
        return Ok(false);
    }
    trusted_code_attachment(tx, id)
}

/// Whether release rules may act on this pull request or commit attachment.
pub fn trusted_code_attachment(c: &Connection, id: &str) -> rusqlite::Result<bool> {
    c.query_row("SELECT COUNT(*) > 0 FROM release_code_attachments WHERE attachment_id = ?1", [id], |r| r.get(0))
}

// MARK: status automations (RLS-10)

/// Whether a pull request attachment's link takes part in release automations: closing and
/// contributing links (and identifiers in the branch or title);
/// references and suggestions don't.
fn pr_link_counts(meta: &Json) -> bool {
    matches!(meta["link"].as_str().unwrap_or("mentions"), "closes" | "contributes" | "mentions")
}

/// RLS-10: whether an issue's pull requests let a release automation move it. Only pull
/// requests a code host reported count ([`record_code_provenance`]). No linked pull
/// requests: yes. Otherwise only when a merged pull request closes it and none of its closing or
/// contributing pull requests is still open; issues linked only through contributing pull
/// requests stay where they are.
fn prs_allow_move(c: &Connection, issue: &str) -> rusqlite::Result<bool> {
    let metas: Vec<String> = c
        .prepare(
            "SELECT COALESCE(a.metadata, '{}') FROM attachments a JOIN release_code_attachments t ON t.attachment_id = a.id \
             WHERE a.issue_id = ?1 AND a.kind = 'pull_request'",
        )?
        .query_map([issue], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let prs: Vec<Json> = metas.iter().filter_map(|m| serde_json::from_str::<Json>(m).ok()).filter(pr_link_counts).collect();
    if prs.is_empty() {
        return Ok(true);
    }
    let open = prs.iter().any(|p| !matches!(p["state"].as_str(), Some("merged" | "closed")));
    let closing_merged = prs.iter().any(|p| p["state"] == "merged" && matches!(p["link"].as_str().unwrap_or("mentions"), "closes" | "mentions"));
    Ok(!open && closing_merged)
}

/// RLS-10: a completed release moves its issues (or `only` those) to the status their team's
/// release automation names: a rule listing the release's pipeline wins over one for every
/// pipeline. Finished and canceled issues stay put, and so do issues their pull requests hold
/// back ([`prs_allow_move`]) and issues of retired or deleted teams. Rules go with their team
/// and their status (`schema::dependents`), and freeze with a retired team (`teams::TEAM_WORK`). Moves are made by the "Tangent" system user, like other rules.
pub(crate) fn apply_status_rules(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, release: &str, only: Option<&[String]>) -> rusqlite::Result<usize> {
    let Some(pipeline) = tx.query_row("SELECT pipeline_id FROM releases WHERE id = ?1", [release], |r| r.get::<_, String>(0)).optional()? else { return Ok(0) };
    let issues: Vec<(String, String, String, String)> = tx
        .prepare(
            "SELECT i.id, i.team_id, i.state_id, COALESCE(s.type, '') FROM issue_releases l JOIN issues i ON i.id = l.issue_id \
             LEFT JOIN workflow_states s ON s.id = i.state_id WHERE l.release_id = ?1 AND i.trashed_at IS NULL ORDER BY l.created_at",
        )?
        .query_map([release], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_default(), r.get(3)?)))?
        .collect::<Result<_, _>>()?;
    let mut moved = 0;
    for (issue, team, state, kind) in issues {
        if only.is_some_and(|o| !o.contains(&issue)) || matches!(kind.as_str(), "completed" | "canceled") {
            continue;
        }
        // A retired or deleted team's work is read-only (teams.rs): its rules don't run.
        let frozen: bool = tx.query_row("SELECT retired_at IS NOT NULL OR deleted_at IS NOT NULL FROM teams WHERE id = ?1", [&team], |r| r.get(0)).optional()?.unwrap_or(true);
        if frozen {
            continue;
        }
        let rules: Vec<(String, String)> = tx
            .prepare("SELECT state_id, pipeline_ids FROM release_status_rules WHERE team_id = ?1 AND enabled = 1 ORDER BY pipeline_ids = '[]', created_at, id")?
            .query_map([&team], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let target = rules.into_iter().find(|(_, ps)| {
            let ps: Vec<String> = serde_json::from_str(ps).unwrap_or_default();
            ps.is_empty() || ps.contains(&pipeline)
        });
        let Some((target, _)) = target else { continue };
        if target == state || !prs_allow_move(tx, &issue)? {
            continue;
        }
        let ok: bool = tx.query_row("SELECT COUNT(*) > 0 FROM workflow_states WHERE id = ?1 AND team_id = ?2", [&target, &team], |r| r.get(0))?;
        if !ok {
            continue;
        }
        let mut data = Map::new();
        data.insert("state_id".into(), json!(target));
        let m = Mutation { mutation_id: None, entity: "issues".into(), id: issue.clone(), kind: "update".into(), data };
        if crate::store::apply_as_system(tx, ctx, &m)? {
            moved += 1;
        }
    }
    Ok(moved)
}

// MARK: carrying open issues forward (RLS-05)

/// RLS-05: a scheduled pipeline with `carry_over` moves a completed release's open issues
/// (neither completed nor canceled) to its next release: the earliest open release in an
/// unfrozen stage, else a new one made in the first unfrozen started stage. Returns the release
/// they went to.
pub(crate) fn carry_over(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, release: &str) -> rusqlite::Result<Option<String>> {
    let Some(rel) = read_row(tx, &RELEASES, release)? else { return Ok(None) };
    let pipeline = rel["pipeline_id"].as_str().unwrap_or_default().to_string();
    let Some(p) = read_row(tx, &RELEASE_PIPELINES, &pipeline)? else { return Ok(None) };
    if p["type"] != "scheduled" || !flag(p.get("carry_over")) || p["deleted_at"].is_string() {
        return Ok(None);
    }
    let open: Vec<(String, String)> = tx
        .prepare(
            "SELECT l.id, i.id FROM issue_releases l JOIN issues i ON i.id = l.issue_id LEFT JOIN workflow_states s ON s.id = i.state_id \
             WHERE l.release_id = ?1 AND i.trashed_at IS NULL AND COALESCE(s.type, '') NOT IN ('completed', 'canceled') ORDER BY l.created_at",
        )?
        .query_map([release], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    if open.is_empty() {
        return Ok(None);
    }
    let next: Option<String> = tx
        .query_row(
            "SELECT r.id FROM releases r JOIN release_stages s ON s.id = r.stage_id WHERE r.pipeline_id = ?1 AND r.id != ?2 \
               AND s.type IN ('planned', 'started') AND s.frozen = 0 \
             ORDER BY COALESCE(r.target_date, '9999'), COALESCE(r.start_date, '9999'), r.created_at, r.id LIMIT 1",
            params![pipeline, release],
            |r| r.get(0),
        )
        .optional()?;
    let next = match next {
        Some(n) => n,
        None => {
            let Some(stage) = first_stage(tx, &pipeline, "started", true)? else { return Ok(None) };
            let name = next_name(tx, &pipeline, rel["name"].as_str().unwrap_or("Release"))?;
            let id = new_id();
            let mut data = Map::new();
            data.insert("pipeline_id".into(), json!(pipeline));
            data.insert("name".into(), json!(name));
            data.insert("stage_id".into(), json!(stage));
            let m = Mutation { mutation_id: None, entity: "releases".into(), id: id.clone(), kind: "create".into(), data };
            if crate::store::apply_internal(tx, ctx, &m).is_err() {
                return Ok(None);
            }
            id
        }
    };
    let ids: Vec<String> = open.iter().map(|(_, i)| i.clone()).collect();
    for (link, _) in &open {
        crate::store::delete_cascading(tx, ctx, &ISSUE_RELEASES, link, None)?;
    }
    add_issues(tx, ctx, &next, &ids)?;
    refresh_auto_note(tx, ctx, &next, false)?;
    Ok(Some(next))
}

/// The name of the release made to carry issues forward: the finished release's name with its
/// last number one higher ("4.2" → "4.3", "Sprint 7" → "Sprint 8"), else "<name> (next)",
/// kept unique in the pipeline.
fn next_name(c: &Connection, pipeline: &str, name: &str) -> rusqlite::Result<String> {
    let digits = name.chars().rev().take_while(char::is_ascii_digit).count();
    let mut candidate = if digits > 0 {
        let (head, tail) = name.split_at(name.len() - digits);
        let n: u64 = tail.parse().unwrap_or(0);
        format!("{head}{}", n + 1)
    } else {
        format!("{name} (next)")
    };
    let taken = |n: &str| -> rusqlite::Result<bool> { c.query_row("SELECT COUNT(*) > 0 FROM releases WHERE pipeline_id = ?1 AND name = ?2", params![pipeline, n], |r| r.get(0)) };
    let base = candidate.clone();
    let mut i = 2;
    while taken(&candidate)? {
        candidate = format!("{base} ({i})");
        i += 1;
    }
    Ok(candidate)
}

// MARK: pull-request membership (RLS-11)

/// RLS-11: a pull request already in a release that isn't canceled (of a live pipeline) now
/// links one more issue (closing, contributing or by identifier): that issue joins the release
/// too, and the release's automations run for it when it has shipped. A pull request is in a
/// release when the release carries its merge or head commit, or took another issue it links
/// automatically (CI or code-host events).
fn pull_into_pr_releases(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, att: &Json) -> rusqlite::Result<()> {
    let (Some(url), Some(issue)) = (att["url"].as_str(), att["issue_id"].as_str()) else { return Ok(()) };
    let meta = &att["metadata"];
    let shas: Vec<String> = ["merge_sha", "head_sha"].iter().filter_map(|k| meta[*k].as_str()).filter(|s| !s.is_empty()).map(str::to_string).collect();
    let shas = Json::Array(shas.into_iter().map(Json::String).collect()).to_string();
    let releases: Vec<String> = tx
        .prepare(
            "SELECT r.id FROM releases r JOIN release_pipelines p ON p.id = r.pipeline_id \
             WHERE p.deleted_at IS NULL AND COALESCE(r.status, '') != 'canceled' AND ( \
               r.commit_sha IN (SELECT value FROM json_each(?1)) \
               OR r.id IN (SELECT l.release_id FROM issue_releases l JOIN attachments a ON a.issue_id = l.issue_id \
                           JOIN release_code_attachments t ON t.attachment_id = a.id \
                           WHERE l.source = 'sync' AND a.kind = 'pull_request' AND a.url = ?2 AND a.issue_id != ?3 \
                             AND COALESCE(json_extract(a.metadata, '$.link'), 'mentions') IN ('closes', 'contributes', 'mentions'))) \
             ORDER BY r.created_at",
        )?
        .query_map(params![shas, url, issue], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for release in releases {
        let added = add_issues(tx, ctx, &release, &[issue.to_string()])?;
        if !added.is_empty() {
            joined(tx, ctx, &release, &added)?;
            refresh_auto_note(tx, ctx, &release, false)?;
        }
    }
    Ok(())
}

/// [`sync`] in its own transaction, as `actor` (tests and the HTTP endpoint).
pub fn sync_as(store: &Store, actor: &str, pipeline: &str, version: Option<&str>, sha: Option<&str>, issue_ids: &[String]) -> anyhow::Result<Result<String, String>> {
    store.write_internal_try(actor, |tx, ctx| sync(tx, ctx, pipeline, version, sha, issue_ids))
}

/// [`sync`] for a person or their API key (`POST /api/releases/sync`): the write checks every
/// mutation gets (`access::check_write`) run for the pipeline and for each issue's link, as
/// `actor`; issues they refuse are skipped, like issues the caller cannot see.
fn sync_checked(store: &Store, actor: &str, pipeline: &str, version: Option<&str>, sha: Option<&str>, issue_ids: &[String]) -> anyhow::Result<Result<String, String>> {
    store.write_internal_try(actor, |tx, ctx| {
        let probe = |entity: &str, id: &str, kind: &str, data: Map<String, Json>| Mutation { mutation_id: None, entity: entity.into(), id: id.into(), kind: kind.into(), data };
        if let Err(e) = crate::access::check_write(tx, ctx, &probe("release_pipelines", pipeline, "update", Map::new()), &RELEASE_PIPELINES, &Map::new()) {
            return Ok(Err(e.message));
        }
        let mut allowed = vec![];
        for issue in issue_ids {
            let mut data = Map::new();
            data.insert("issue_id".into(), json!(issue));
            if crate::access::check_write(tx, ctx, &probe("issue_releases", &new_id(), "create", data.clone()), &ISSUE_RELEASES, &data).is_ok() {
                allowed.push(issue.clone());
            }
        }
        sync(tx, ctx, pipeline, version, sha, &allowed)
    })
}

// MARK: code-host events (pull requests merged, pushes, deployments)

/// The issues a code-host event ships: those that `commits` close or contribute to (commit
/// attachments, codehost.rs), and those of pull requests into `repo` merged as one of them (the
/// merge commit, or the head commit of a fast-forward). Only attachments a code host wrote count.
fn shipped_issues(c: &Connection, repo: &str, commits: &[String]) -> rusqlite::Result<Vec<String>> {
    let shas = Json::Array(commits.iter().map(|s| json!(s)).collect()).to_string();
    c.prepare(
        "SELECT DISTINCT issue_id FROM attachments a JOIN release_code_attachments t ON t.attachment_id = a.id WHERE \
           (a.kind = 'commit' AND json_extract(a.metadata, '$.sha') IN (SELECT value FROM json_each(?1)) \
             AND json_extract(a.metadata, '$.link') IN ('closes', 'contributes')) \
        OR (a.kind = 'pull_request' AND json_extract(a.metadata, '$.state') = 'merged' AND json_extract(a.metadata, '$.repo') = ?2 \
             AND (json_extract(a.metadata, '$.merge_sha') IN (SELECT value FROM json_each(?1)) OR json_extract(a.metadata, '$.head_sha') IN (SELECT value FROM json_each(?1))) \
             AND COALESCE(json_extract(a.metadata, '$.link'), '') NOT IN ('references', 'suggested'))",
    )?
    .query_map(params![shas, repo], |r| r.get(0))?
    .collect()
}

/// A pull request into `repo` merged as `merge_sha`: every release (of a live pipeline) carrying
/// that commit SHA takes the issues the pull request closes or contributes to. Returns how many
/// releases took issues.
pub fn on_pull_request_merged(store: &Store, actor: &str, repo: &str, merge_sha: &str) -> anyhow::Result<usize> {
    let merge_sha = merge_sha.trim();
    if merge_sha.is_empty() {
        return Ok(0);
    }
    store.write_internal(actor, |tx, ctx| {
        let issues = shipped_issues(tx, repo, &[merge_sha.to_string()])?;
        let releases: Vec<String> = tx
            .prepare("SELECT r.id FROM releases r JOIN release_pipelines p ON p.id = r.pipeline_id WHERE p.deleted_at IS NULL AND r.commit_sha = ?1 ORDER BY r.created_at")?
            .query_map([merge_sha], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let mut n = 0;
        for release in releases {
            let added = add_issues(tx, ctx, &release, &issues)?;
            if !added.is_empty() {
                joined(tx, ctx, &release, &added)?;
                refresh_auto_note(tx, ctx, &release, false)?;
                n += 1;
            }
        }
        Ok(n)
    })
}

/// A push of `commits` to `branch` of `repo` (head `sha`), or a production deployment of `sha`
/// from `branch`: releases already carrying `sha` take what it ships ([`shipped_issues`]), and
/// every live pipeline following that branch (`branch`, and `repository` when set) syncs it:
/// the release built from `sha` (continuous: made, completed, named after it) or the current
/// scheduled release records the SHA and takes the issues. Returns the releases touched.
pub fn on_code_event(store: &Store, actor: &str, repo: &str, branch: &str, sha: &str, commits: &[String]) -> anyhow::Result<Vec<String>> {
    on_code_event_files(store, actor, repo, branch, sha, commits, &std::collections::HashMap::new())
}

/// [`on_code_event`] knowing the files each pushed commit touched (`files`, by SHA): a pipeline
/// with path filters (RLS-16) counts only the commits touching matching files, and skips the
/// push when none does. Commits whose files are unknown count as before.
pub fn on_code_event_files(
    store: &Store,
    actor: &str,
    repo: &str,
    branch: &str,
    sha: &str,
    commits: &[String],
    files: &std::collections::HashMap<String, Vec<String>>,
) -> anyhow::Result<Vec<String>> {
    let sha = sha.trim();
    if sha.is_empty() || sha.chars().all(|c| c == '0') {
        return Ok(vec![]); // a deleted branch
    }
    let mut all: Vec<String> = commits.to_vec();
    if !all.iter().any(|c| c == sha) {
        all.push(sha.to_string());
    }
    store.write_internal(actor, |tx, ctx| {
        let issues = shipped_issues(tx, repo, &all)?;
        let mut touched: Vec<String> = vec![];
        let carrying: Vec<(String, String)> = tx
            .prepare("SELECT r.id, r.pipeline_id FROM releases r JOIN release_pipelines p ON p.id = r.pipeline_id WHERE p.deleted_at IS NULL AND r.commit_sha = ?1 ORDER BY r.created_at")?
            .query_map([sha], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let mut done_pipelines: Vec<String> = vec![];
        for (release, pipeline) in carrying {
            let added = add_issues(tx, ctx, &release, &issues)?;
            if !added.is_empty() {
                joined(tx, ctx, &release, &added)?;
                refresh_auto_note(tx, ctx, &release, false)?;
            }
            touched.push(release);
            done_pipelines.push(pipeline);
        }
        let following: Vec<(String, String)> = tx
            .prepare("SELECT id, COALESCE(path_filters, '[]') FROM release_pipelines WHERE deleted_at IS NULL AND branch = ?1 AND (repository IS NULL OR repository = ?2 COLLATE NOCASE) ORDER BY created_at")?
            .query_map(params![branch, repo], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (pipeline, filters) in following.into_iter().filter(|(p, _)| !done_pipelines.contains(p)) {
            let filters: Vec<String> = serde_json::from_str(&filters).unwrap_or_default();
            let issues = if filters.is_empty() || files.is_empty() {
                issues.clone()
            } else {
                let kept: Vec<String> = all.iter().filter(|c| files.get(*c).is_none_or(|f| crate::release_ci::commit_counts(&filters, f))).cloned().collect();
                if kept.is_empty() {
                    continue;
                }
                shipped_issues(tx, repo, &kept)?
            };
            if let Ok(release) = sync(tx, ctx, &pipeline, None, Some(sha), &issues)? {
                touched.push(release);
            }
        }
        Ok(touched)
    })
}

// MARK: purge (RLS-06)

/// Remove pipelines deleted more than [`PURGE_DAYS`] ago, with everything in them.
pub(crate) fn purge(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let cutoff = format_ts(ctx.now_ms - PURGE_DAYS * DAY_MS);
    let ids: Vec<String> = tx
        .prepare("SELECT id FROM release_pipelines WHERE deleted_at IS NOT NULL AND deleted_at <= ?1")?
        .query_map([cutoff], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in ids {
        crate::store::delete_cascading(tx, ctx, &RELEASE_PIPELINES, &id, None)?;
    }
    Ok(())
}

/// When a deleted pipeline goes for good (epoch ms), for clients' "Recently deleted".
pub fn purge_at(deleted_at: &str) -> Option<i64> {
    parse_ts(deleted_at).map(|t| t + PURGE_DAYS * DAY_MS)
}

// MARK: HTTP

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use std::sync::Arc;

pub fn router(store: Arc<Store>) -> Router {
    Router::new()
        .route("/api/releases/settings", get(get_settings).put(put_settings))
        .route("/api/releases/sync", post(post_sync))
        .with_state(store.clone())
        .merge(crate::release_ci::router(store))
}

fn settings_json(c: &Connection) -> rusqlite::Result<Json> {
    Ok(json!({ "pipeline_limit": limit_of(c)?, "active_pipelines": active_count(c)? }))
}

/// `GET /api/releases/settings`: `{pipeline_limit, active_pipelines}` for anyone signed in.
async fn get_settings(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    if let Err(r) = crate::auth::signed_in(&store, &headers) {
        return r;
    }
    match store.with_conn(settings_json) {
        Ok(j) => crate::auth::reply(StatusCode::OK, j),
        Err(e) => crate::auth::internal(e),
    }
}

/// `PUT /api/releases/settings {"pipeline_limit": n | null}`: admins only.
async fn put_settings(State(store): State<Arc<Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match crate::auth::admin(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input = match crate::auth::json_body(&body, "send {\"pipeline_limit\": a number of pipelines, or null for no limit}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    if let Some(k) = input.keys().find(|k| *k != "pipeline_limit") {
        return crate::auth::error(StatusCode::BAD_REQUEST, format!("unknown setting '{k}'"));
    }
    let limit = match input.get("pipeline_limit") {
        None | Some(Json::Null) => None,
        Some(v) => match v.as_i64().filter(|n| (1..=10_000).contains(n)) {
            Some(n) => Some(n),
            None => return crate::auth::error(StatusCode::BAD_REQUEST, "pipeline_limit must be a whole number from 1 to 10000, or null"),
        },
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    let result = store.write_internal(&user, |tx, ctx| {
        let before = limit_of(tx)?;
        if before != limit {
            crate::audit::set_setting(tx, LIMIT_KEY, limit.map(|n| n.to_string()).as_deref())?;
            crate::audit::log(tx, &origin, ctx.now_ms, "workspace.release_limit_changed", Some(&user), None, json!({ "from": before, "to": limit }))?;
        }
        settings_json(tx)
    });
    match result {
        Ok(j) => crate::auth::reply(StatusCode::OK, j),
        Err(e) => crate::auth::internal(e),
    }
}

/// `POST /api/releases/sync {"pipeline": id or slug, "version"?, "commit_sha"?, "issues": ["ENG-1", …]}`:
/// add issues to the pipeline's current release as an automatic add ([`sync`]); answers
/// `{release_id, issues}`, how many issues of the release the caller can see.
///
/// Who: a member (never a guest) with a native token, a full API key or a key with the `write`
/// level (scoped keys work here, so CI needs no full-access key). A team-limited key adds only
/// issues of its teams. Issues the caller can't see, or may not change, are skipped.
async fn post_sync(State(store): State<Arc<Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(caller) = crate::compat::authenticate(&store, &headers) else {
        return crate::auth::error(StatusCode::UNAUTHORIZED, "send a Tangent token or API key as `Authorization: Bearer <token>`");
    };
    if !caller.can_write(None) {
        return crate::auth::error(StatusCode::FORBIDDEN, "this API key can only read; syncing releases needs the `write` level");
    }
    let user = caller.user_id.clone();
    match store.with_conn(|c| crate::auth::role_of(c, &user)) {
        Ok(Some(r)) if r != "guest" => {}
        Ok(_) => return crate::auth::error(StatusCode::FORBIDDEN, "guests can't add issues to releases"),
        Err(e) => return crate::auth::internal(e),
    }
    let access = match caller.access(&store) {
        Ok(a) => a,
        Err(e) => return crate::auth::internal(e),
    };
    let input = match crate::auth::json_body(&body, "send {\"pipeline\", \"version\"?, \"commit_sha\"?, \"issues\": [identifiers]}") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let pipeline_ref = s(&input, "pipeline").unwrap_or_default().to_string();
    let found = store.with_conn(|c| -> rusqlite::Result<(Option<String>, Vec<String>)> {
        let p: Option<String> =
            c.query_row("SELECT id FROM release_pipelines WHERE id = ?1 OR slug_id = ?1 ORDER BY id = ?1 DESC LIMIT 1", [&pipeline_ref], |r| r.get(0)).optional()?;
        let mut ids = vec![];
        for r in input.get("issues").and_then(Json::as_array).into_iter().flatten().filter_map(Json::as_str) {
            if let Ok(issue) = crate::lookup::issue(c, r)
                && access.sees_row(c, "issues", &issue)?
            {
                ids.push(issue["id"].as_str().unwrap_or_default().to_string());
            }
        }
        Ok((p, ids))
    });
    let (pipeline, ids) = match found {
        Ok(f) => f,
        Err(e) => return crate::auth::internal(e),
    };
    let Some(pipeline) = pipeline else { return crate::auth::error(StatusCode::NOT_FOUND, format!("no release pipeline matches '{pipeline_ref}'")) };
    match sync_checked(&store, &user, &pipeline, s(&input, "version"), s(&input, "commit_sha"), &ids) {
        Ok(Ok(release)) => {
            let count = store.with_conn(|c| -> rusqlite::Result<usize> {
                let links = crate::compat::db::rows(c, &ISSUE_RELEASES, "WHERE release_id = ?1", [&release])?;
                Ok(access.filter_rows(c, "issue_releases", links)?.len())
            });
            match count {
                Ok(n) => crate::auth::reply(StatusCode::OK, json!({ "release_id": release, "issues": n })),
                Err(e) => crate::auth::internal(e),
            }
        }
        Ok(Err(msg)) => crate::auth::error(StatusCode::UNPROCESSABLE_ENTITY, msg),
        Err(e) => crate::auth::internal(e),
    }
}
