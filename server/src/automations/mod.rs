//! Automations: background agent workflows a trigger starts (AUTO-01 and the rows below).
//!
//! - **Records.** `automations` and `automation_runs` are sync entities. An automation lives in
//!   the workspace (`team_id` null) or in one team, which never changes. It has a trigger,
//!   instructions for the agent, access (read only, or read and write; which teams it may change)
//!   and switches: `draft` (unpublished, never runs), `enabled` (AUTO-30) and `deleted_at`
//!   (Recently deleted, restorable; deleting cancels its runs, AUTO-31). Runs are written by the
//!   server only: what started them, every tool call, the agent's answer and a summary of the
//!   records changed and messages posted (AUTO-26, AUTO-48).
//! - **Triggers** (`trigger.type`): `schedule` (hourly to yearly, `schedule.rs`, AUTO-11),
//!   `event` (created, updated, commented, update posted or "starts matching" on issues,
//!   projects, initiatives, cycles and releases, with up to eight conditions, AUTO-12), `triage` (an issue
//!   entering a team's triage that matches, AUTO-13), `webhook` (POST with a bearer secret,
//!   AUTO-16), `pull_request` (chosen pull request activity in repositories an admin allows,
//!   GIT-32, AUTO-14, with filters on the pull request after the change, AUTO-15; `pr_facts.rs`)
//!   and `slack` (messages and reactions, AUTO-19, AUTO-20; `slack.rs`). Event triggers also watch
//!   customers and documents (AUTO-46) and teams (AUTO-47). `runs.rs` follows the op log, the
//!   code-host event log and the Slack event log and starts runs. Hand-offs to outside agents by
//!   rule or automation use a teammate's identity (AUTO-43, `handoff.rs`).
//! - **Runs** are agent turns (`agent::automation_turn`) as the automation's owner, through the AI
//!   gateway as feature `automation`, billed to the automation; a spend limit pauses it until the
//!   limit allows again (AUTO-44). Dry runs read live data but answer every write with "not saved"
//!   (AUTO-45); they run as the person who starts them, never as the owner, are refused while a
//!   spend limit blocks that person or the automation, and never pause it. Run now (AUTO-29) and
//!   follow-up chats about a run (AUTO-26) are HTTP calls.
//! - **Ownership.** An automation runs as its owner (`owner_id`). Whoever changes what it does (its
//!   instructions, trigger or access) becomes its owner (`owner_transferred_from`/`_at`, audit
//!   `automation.owner_changed`), so nobody gets work done with someone else's access. Switching it
//!   on or off, renaming, deleting and restoring keep the owner. An admin may keep the owner on
//!   purpose (`keep_owner: true`, audit `automation.edited_keeping_owner`).
//! - **Run visibility.** A run records whom it ran as (`run_as`). Its details (trigger data, steps,
//!   summary, answer, error, session) reach that person and admins; everyone else who sees the
//!   automation gets a redacted run (`access.rs`: status, timing and the trigger's kind and label,
//!   `redacted: true`). A dry run is private to whoever started it (audience `started_by`).
//! - **Who.** The workspace switch (`automations_enabled`, admins; optionally only selected
//!   teams, AUTO-33). Workspace automations: the `manage_automations` workspace permission. Team
//!   automations: the team's `automation_management` setting, `members` or `owners` (MEM-12; its
//!   sibling `skill_management` governs shared agent skills). Guests never manage automations.
//! - **Limits** (AUTO-32): 100 per team, 500 workspace-level, 100 drafts per person, names up to
//!   64 characters, descriptions up to 255, eight conditions.
//! - **Authoring** (`authoring.rs`): drafts from a prompt or an agent chat (AUTO-03, AUTO-04),
//!   starter and workspace templates (AUTO-05, AUTO-08..10), duplicate (AUTO-07) and published
//!   versions (AUTO-28). Moving between the workspace and a team is a `team_id` update, checked
//!   here (AUTO-07). Webhooks also take Standard Webhooks signatures (`signing.rs`, AUTO-18), and
//!   an event id runs once even when retries race (AUTO-17). A failed run notifies its owner and
//!   whoever started it (`runs.rs`, AUTO-27).

pub mod authoring;
pub mod capabilities;
pub mod conditions;
pub mod handoff;
pub mod pr_facts;
pub mod runs;
pub mod schedule;
pub mod signing;
pub mod slack;

use crate::Store;
use crate::auth::{error, internal};
use crate::schema::{Entity, Kind::*, req, ro, w};
use crate::store::{Ctx, Mutation, MutationError, fail, read_row, record};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;

pub use runs::{CLIENT, FEATURE, pump, spawn};

pub static AUTOMATIONS: Entity = Entity {
    name: "automations",
    fields: &[
        req("name", Text),
        w("description", Text),
        w("team_id", Text),
        w("icon", Text),
        w("enabled", Bool),
        w("draft", Bool),
        w("trigger", Json),
        w("instructions", Text),
        w("access", Json),
        // Who may edit it (AUTO-34) and what its runs may do (AUTO-36..42, AUTO-49): see
        // `capabilities.rs`.
        w("editors", Text),
        w("capabilities", Json),
        w("deleted_at", Text),
        // Write-only: an admin's edit keeps the owner (never stored).
        w("keep_owner", Bool),
        ro("owner_id", Text),
        ro("owner_transferred_from", Text),
        ro("owner_transferred_at", Text),
        ro("next_run_at", Text),
        ro("last_run_at", Text),
        ro("run_count", Int),
        ro("paused_reason", Text),
        ro("paused_until", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
        ro("updated_by", Text),
    ],
};

pub static AUTOMATION_RUNS: Entity = Entity {
    name: "automation_runs",
    fields: &[
        ro("automation_id", Text),
        ro("team_id", Text),
        ro("trigger_kind", Text),
        ro("trigger", Json),
        ro("target_kind", Text),
        ro("target_id", Text),
        ro("dry_run", Bool),
        ro("status", Text),
        ro("actions", Json),
        ro("summary", Json),
        ro("outcome", Text),
        ro("error", Text),
        ro("session_id", Text),
        ro("started_by", Text),
        // Whom the run acts as: the owner, or for a dry run whoever started it.
        ro("run_as", Text),
        ro("created_at", Text),
        ro("started_at", Text),
        ro("finished_at", Text),
    ],
};

/// An automation's runs go with it.
pub static AUTOMATION_DEPS: [(&Entity, &str, crate::schema::OnDelete); 1] = [(&AUTOMATION_RUNS, "automation_id", crate::schema::OnDelete::Cascade)];

/// Remove an automation's server-only rows (secret, matches, webhook ids) before it is deleted.
pub(crate) fn forget_server_rows(tx: &Connection, automation: &str) -> rusqlite::Result<()> {
    for t in ["automation_secrets", "automation_matches", "automation_webhook_events", "automation_versions", "automation_fired"] {
        tx.execute(&format!("DELETE FROM {t} WHERE automation_id = ?1"), [automation])?;
    }
    Ok(())
}

pub const TRIGGERS: &[&str] = &["schedule", "event", "triage", "webhook", "pull_request", "slack"];
/// Entities an event trigger watches, and the events each has.
/// Customers and documents (AUTO-46) and teams (AUTO-47) take no conditions.
pub const EVENT_ENTITIES: &[&str] = &["issues", "projects", "initiatives", "cycles", "releases", "customers", "documents", "teams"];
pub fn events_of(entity: &str) -> &'static [&'static str] {
    match entity {
        "issues" => &["created", "updated", "matches", "commented"],
        "projects" | "initiatives" => &["created", "updated", "matches", "update_posted"],
        "cycles" | "releases" => &["created", "updated", "matches"],
        "customers" => &["created", "updated"],
        "documents" => &["content_changed"],
        "teams" => &["created", "member_joined", "member_left", "issue_moved_in"],
        _ => &[],
    }
}
/// Pull request activity an automation can fire on (GIT-32, AUTO-14), as recorded in
/// `codehost_events`: created, ready for review, status changes (draft, closed, reopened, merged),
/// reviewers and GitHub team reviewers added or removed, labels added or removed, commits pushed,
/// checks passed or failed, reviews submitted, new comments and resolved comments.
pub const PR_EVENTS: &[&str] = &[
    "opened",
    "ready_for_review",
    "converted_to_draft",
    "closed",
    "reopened",
    "merged",
    "reviewers_added",
    "reviewers_removed",
    "team_reviewers_added",
    "team_reviewers_removed",
    "label_added",
    "label_removed",
    "commits_pushed",
    "checks_passed",
    "checks_failed",
    "review_approved",
    "review_changes_requested",
    "review_commented",
    "comment_added",
    "comment_resolved",
];
/// Filters that narrow which pull request events run (AUTO-15): labels present after the change,
/// authors (GitHub logins) and base branches. Each lists alternatives; all given must match.
pub const PR_FILTERS: &[&str] = &["labels", "authors", "base_branches"];

pub const MAX_PER_TEAM: i64 = 100;
pub const MAX_WORKSPACE: i64 = 500;
pub const MAX_DRAFTS_PER_PERSON: i64 = 100;
pub const MAX_NAME: usize = 64;
pub const MAX_DESCRIPTION: usize = 255;
pub const MAX_INSTRUCTIONS: usize = 20_000;
/// Days a deleted automation stays in Recently deleted.
pub const PURGE_DAYS: i64 = 30;
pub const MANAGEMENT: &[&str] = &["members", "owners"];

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS automations (
            id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT, team_id TEXT REFERENCES teams(id) ON DELETE CASCADE, icon TEXT,
            enabled INTEGER NOT NULL DEFAULT 0, draft INTEGER NOT NULL DEFAULT 1, trigger TEXT NOT NULL DEFAULT '{}',
            instructions TEXT NOT NULL DEFAULT '', access TEXT NOT NULL DEFAULT '{}', deleted_at TEXT, owner_id TEXT,
            next_run_at TEXT, last_run_at TEXT, run_count INTEGER NOT NULL DEFAULT 0, paused_reason TEXT, paused_until TEXT,
            created_at TEXT, updated_at TEXT, updated_by TEXT, owner_transferred_from TEXT, owner_transferred_at TEXT);
         CREATE INDEX IF NOT EXISTS automations_team ON automations (team_id);
         CREATE TABLE IF NOT EXISTS automation_runs (
            id TEXT PRIMARY KEY, automation_id TEXT NOT NULL REFERENCES automations(id) ON DELETE CASCADE, team_id TEXT,
            trigger_kind TEXT NOT NULL, trigger TEXT NOT NULL DEFAULT '{}', target_kind TEXT, target_id TEXT,
            dry_run INTEGER NOT NULL DEFAULT 0, status TEXT NOT NULL DEFAULT 'queued', actions TEXT NOT NULL DEFAULT '[]',
            summary TEXT NOT NULL DEFAULT '{}', outcome TEXT, error TEXT, session_id TEXT, started_by TEXT,
            created_at TEXT, started_at TEXT, finished_at TEXT, run_as TEXT);
         CREATE INDEX IF NOT EXISTS automation_runs_automation ON automation_runs (automation_id, created_at);
         -- Server-only: webhook secrets (sealed), items each automation currently matches (fire
         -- once on starting to match), webhook event ids seen (retries don't run twice) and cursors.
         CREATE TABLE IF NOT EXISTS automation_secrets (automation_id TEXT PRIMARY KEY, sealed TEXT NOT NULL, created_ms INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS automation_matches (automation_id TEXT NOT NULL, entity_id TEXT NOT NULL, PRIMARY KEY (automation_id, entity_id));
         CREATE TABLE IF NOT EXISTS automation_webhook_events (automation_id TEXT NOT NULL, event_id TEXT NOT NULL, run_id TEXT NOT NULL, created_ms INTEGER NOT NULL, PRIMARY KEY (automation_id, event_id));
         CREATE TABLE IF NOT EXISTS automation_state (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )?;
    authoring::migrate(conn)?;
    pr_facts::migrate(conn)?;
    slack::migrate(conn)?;
    // Triggers that fire once per item (a merged pull request, a Slack message): what fired.
    conn.execute_batch("CREATE TABLE IF NOT EXISTS automation_fired (automation_id TEXT NOT NULL, key TEXT NOT NULL, created_at TEXT NOT NULL, PRIMARY KEY (automation_id, key))")?;
    // Columns added after the first release of automations.
    for (table, column) in [("automations", "owner_transferred_from"), ("automations", "owner_transferred_at"), ("automation_runs", "run_as"), ("automations", "editors"), ("automations", "capabilities")] {
        let has: bool = conn.query_row(&format!("SELECT COUNT(*) > 0 FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| r.get(0))?;
        if !has {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} TEXT"))?;
            if column == "run_as" {
                // Older runs acted as their automation's owner; dry runs as the owner too.
                conn.execute_batch("UPDATE automation_runs SET run_as = (SELECT owner_id FROM automations a WHERE a.id = automation_runs.automation_id)")?;
            }
        }
    }
    Ok(())
}

// ---- the workspace switch (AUTO-33) -------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    /// `Some`: only these teams may have automations (and workspace automations are off).
    pub teams: Option<Vec<String>>,
}

impl Settings {
    pub fn read(c: &Connection) -> Settings {
        let s = |k: &str| crate::audit::setting(c, k).ok().flatten();
        Settings { enabled: s("automations_enabled").as_deref() == Some("1"), teams: s("automations_teams").and_then(|t| serde_json::from_str(&t).ok()) }
    }

    /// Whether automations may exist and run in `team` (`None`: the workspace).
    pub fn allows(&self, team: Option<&str>) -> bool {
        self.enabled
            && match (&self.teams, team) {
                (None, _) => true,
                (Some(list), Some(t)) => list.iter().any(|x| x == t),
                (Some(_), None) => false,
            }
    }
}

// ---- who may change automations (MEM-12) -------------------------------------------------------

/// A team's `automation_management` (or `skill_management`): `members` (default) or `owners`.
pub fn team_rule(c: &Connection, team: &str, key: &str) -> rusqlite::Result<String> {
    let col = if key == "skill_management" { "skill_management" } else { "automation_management" };
    Ok(c.query_row(&format!("SELECT COALESCE({col}, 'members') FROM teams WHERE id = ?1"), [team], |r| r.get::<_, String>(0)).optional()?.unwrap_or_else(|| "members".into()))
}

/// Why `user` may not create, change or delete automations in `team` (`None`: the workspace), if
/// they may not.
pub fn edit_refusal(c: &Connection, user: &str, team: Option<&str>) -> rusqlite::Result<Option<String>> {
    if user.is_empty() {
        return Ok(None);
    }
    let role = crate::auth::role_of(c, user)?;
    let Some(role) = role else { return Ok(Some("only active people can manage automations".into())) };
    if role == "guest" {
        return Ok(Some("guests can't manage automations".into()));
    }
    let admin = crate::access::is_admin_role(&role);
    match team {
        None => Ok((!crate::members::allowed(c, "manage_automations", user)?).then(|| "your role can't manage workspace automations".into())),
        Some(t) if admin => {
            let _ = t;
            Ok(None)
        }
        Some(t) => {
            if team_rule(c, t, "automation_management")? == "owners" {
                if crate::teams::is_team_owner(c, t, user)? {
                    return Ok(None);
                }
                return Ok(Some("only this team's owners can create, change or delete its automations".into()));
            }
            if crate::access::is_team_member(c, t, user)? {
                Ok(None)
            } else {
                Ok(Some("join the team to manage its automations".into()))
            }
        }
    }
}

/// Validate a team's `automation_management` / `skill_management` (teams.rs calls this).
pub fn check_team_rules(m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    for k in ["automation_management", "skill_management"] {
        match data.get(k) {
            None => {}
            Some(Json::String(v)) if MANAGEMENT.contains(&v.as_str()) => {}
            Some(_) => return fail(m, format!("{k} must be members or owners")),
        }
    }
    Ok(())
}

// ---- writes through Store::mutate ----------------------------------------------------------------

/// A field as it will be: the new value when sent, else the saved one.
fn getv(data: &Map<String, Json>, before: Option<&Json>, k: &str) -> Json {
    data.get(k).or_else(|| before.and_then(|b| b.get(k))).cloned().unwrap_or(Json::Null)
}

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

/// Check and complete an automation create or update (store.rs calls this for both entities).
pub(crate) fn before_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    if entity.name == "automation_runs" {
        return if ctx.actor_id.is_empty() { Ok(()) } else { fail(m, "automation runs are recorded by the server") };
    }
    let actor = ctx.actor_id.to_string();
    let keep_owner = match data.remove("keep_owner") {
        None | Some(Json::Null) => false,
        Some(Json::Bool(b)) => b,
        Some(_) => return fail(m, "keep_owner must be true or false"),
    };
    // Moving between the workspace and a team (AUTO-07): checked below like a create in the new
    // place, plus the right to manage automations where it was.
    let moved_from: Option<Option<String>> = match before {
        Some(b) if data.contains_key("team_id") && data["team_id"] != b["team_id"] => Some(b["team_id"].as_str().map(str::to_string)),
        _ => None,
    };
    if moved_from.is_some() && before.is_some_and(|b| b["deleted_at"].is_string()) {
        return fail(m, "that automation was deleted; restore it first");
    }
    let team = getv(data, before, "team_id").as_str().map(str::to_string);
    if let Some(t) = &team {
        let exists: bool = tx.query_row("SELECT COUNT(*) > 0 FROM teams WHERE id = ?1 AND deleted_at IS NULL", [t], |r| r.get(0)).map_err(db(m))?;
        if !exists {
            return fail(m, "that team doesn't exist");
        }
    }
    if !actor.is_empty() {
        let settings = Settings::read(tx);
        if !settings.enabled {
            return fail(m, "automations are switched off for this workspace; an admin can switch them on in Settings › Automations");
        }
        if !settings.allows(team.as_deref()) {
            return fail(m, if team.is_some() { "automations aren't switched on for this team" } else { "only selected teams have automations in this workspace" });
        }
        if let Some(why) = edit_refusal(tx, &actor, team.as_deref()).map_err(db(m))? {
            return fail(m, why);
        }
        if let Some(from) = &moved_from
            && let Some(why) = edit_refusal(tx, &actor, from.as_deref()).map_err(db(m))?
        {
            return fail(m, why);
        }
        // Who can edit this automation (AUTO-34).
        if let Some(b) = before
            && let Some(why) = capabilities::editors_refusal(tx, &actor, b).map_err(db(m))?
        {
            return fail(m, why);
        }
    }
    // Name and description (AUTO-32).
    if data.contains_key("name") || before.is_none() {
        let name = getv(data, before, "name").as_str().map(str::trim).unwrap_or_default().to_string();
        if name.is_empty() {
            return fail(m, "an automation needs a name");
        }
        if name.chars().count() > MAX_NAME {
            return fail(m, format!("names are limited to {MAX_NAME} characters"));
        }
        data.insert("name".into(), json!(name));
    }
    if let Some(Json::String(d)) = data.get("description")
        && d.chars().count() > MAX_DESCRIPTION
    {
        return fail(m, format!("descriptions are limited to {MAX_DESCRIPTION} characters"));
    }
    if let Some(Json::String(i)) = data.get("instructions")
        && i.chars().count() > MAX_INSTRUCTIONS
    {
        return fail(m, format!("instructions are limited to {MAX_INSTRUCTIONS} characters"));
    }
    if data.get("instructions").is_some_and(Json::is_null) {
        data.insert("instructions".into(), json!(""));
    }
    let trigger_changed = before.is_none() || data.contains_key("trigger") || moved_from.is_some();
    if trigger_changed {
        let check_past = (before.is_none() || data.contains_key("trigger")).then_some(ctx.now_ms);
        let t = normalize_trigger_at(tx, check_past, team.as_deref(), &getv(data, before, "trigger")).map_err(|e| MutationError { mutation_id: m.mutation_id.clone(), message: e })?;
        data.insert("trigger".into(), t);
    }
    if data.contains_key("access") || before.is_none() {
        let a = normalize_access(tx, &actor, &getv(data, before, "access")).map_err(|e| MutationError { mutation_id: m.mutation_id.clone(), message: e })?;
        data.insert("access".into(), a);
    }
    if data.contains_key("editors") || before.is_none() {
        let e = capabilities::normalize_editors(&getv(data, before, "editors")).map_err(|e| MutationError { mutation_id: m.mutation_id.clone(), message: e })?;
        // Who can edit it is the owner's, admins' and team owners' call (AUTO-34): another editor
        // could otherwise lock them out.
        if let Some(b) = before
            && !actor.is_empty()
            && b["editors"].as_str().unwrap_or("everyone") != e.as_str().unwrap_or_default()
            && let Some(why) = capabilities::editors_change_refusal(tx, &actor, b).map_err(db(m))?
        {
            return fail(m, why);
        }
        data.insert("editors".into(), e);
    }
    if data.contains_key("capabilities") || before.is_none() || trigger_changed {
        let trig = data.get("trigger").cloned().unwrap_or_else(|| getv(data, before, "trigger"));
        let saved = before.map(|b| &b["capabilities"]).filter(|v| !v.is_null());
        let c = capabilities::normalize(tx, data.get("capabilities"), saved, &trig).map_err(|e| MutationError { mutation_id: m.mutation_id.clone(), message: e })?;
        if saved != Some(&c) || before.is_none() {
            data.insert("capabilities".into(), c);
        } else {
            data.remove("capabilities");
        }
    }
    // Workspace administration (AUTO-49): only admins give it, or change what such an
    // automation does (they would become the owner it runs as).
    if !actor.is_empty() && capabilities::Caps::of(&getv(data, before, "capabilities")).admin {
        let behaviour = before.is_none() || ["instructions", "trigger", "access", "capabilities"].iter().any(|k| data.get(*k).is_some_and(|v| before.is_none_or(|b| *v != b[*k])));
        let role = crate::auth::role_of(tx, &actor).map_err(db(m))?.unwrap_or_default();
        if behaviour && !crate::access::is_admin_role(&role) {
            return fail(m, "only workspace admins can give an automation workspace administration, or change one that has it");
        }
    }
    for k in ["enabled", "draft"] {
        if data.get(k).is_some_and(Json::is_null) {
            return fail(m, format!("field '{k}' cannot be cleared"));
        }
    }
    // Whoever changes what it does becomes its owner (it runs as its owner), unless an admin keeps
    // the owner on purpose.
    if let Some(b) = before
        && !actor.is_empty()
    {
        let owner = b["owner_id"].as_str().unwrap_or_default().to_string();
        let changes = ["instructions", "trigger", "access", "capabilities"].iter().any(|k| data.get(*k).is_some_and(|v| *v != b[*k]));
        if changes && owner != actor {
            let role = crate::auth::role_of(tx, &actor).map_err(db(m))?.unwrap_or_default();
            if keep_owner {
                if !crate::access::is_admin_role(&role) {
                    return fail(m, "only admins can keep the owner when they change what an automation does");
                }
                crate::audit::log(tx, &ctx.origin, ctx.now_ms, "automation.edited_keeping_owner", Some(&actor), Some(("automation", &m.id)), json!({ "owner": owner, "fields": changed_fields(data, b) }))
                    .map_err(db(m))?;
            } else {
                data.insert("owner_id".into(), json!(actor));
                data.insert("owner_transferred_from".into(), if owner.is_empty() { Json::Null } else { json!(owner) });
                data.insert("owner_transferred_at".into(), json!(ctx.ts));
                crate::audit::log(tx, &ctx.origin, ctx.now_ms, "automation.owner_changed", Some(&actor), Some(("automation", &m.id)), json!({ "from": owner, "to": actor, "fields": changed_fields(data, b) }))
                    .map_err(db(m))?;
            }
        }
    }
    // MCP connectors run with the owner's own account (AUTO-23): whoever it will run as must
    // have each attached connector available and their account connected.
    if !actor.is_empty() {
        let caps_now = data.get("capabilities").cloned().unwrap_or_else(|| getv(data, before, "capabilities"));
        let connectors_changed = before.is_none_or(|b| data.get("capabilities").is_some_and(|c| c["connectors"] != b["capabilities"]["connectors"]));
        let owner_now = data.get("owner_id").and_then(Json::as_str).or_else(|| before.and_then(|b| b["owner_id"].as_str())).unwrap_or(&actor).to_string();
        if (connectors_changed || data.contains_key("owner_id"))
            && let Some(why) = crate::agent::connectors::attach_refusal(tx, &owner_now, &caps_now).map_err(db(m))?
        {
            return fail(m, why);
        }
    }
    // Slack triggers and the Slack connector (slack.rs): whoever it runs as linked their Slack
    // account in that workspace.
    if !actor.is_empty() && (data.contains_key("trigger") || data.contains_key("capabilities") || data.contains_key("owner_id")) {
        let owner_now = data.get("owner_id").and_then(Json::as_str).or_else(|| before.and_then(|b| b["owner_id"].as_str())).unwrap_or(&actor).to_string();
        let trig = data.get("trigger").cloned().unwrap_or_else(|| getv(data, before, "trigger"));
        let caps_now = data.get("capabilities").cloned().unwrap_or_else(|| getv(data, before, "capabilities"));
        if let Some(why) = slack::owner_refusal(tx, &owner_now, &trig, &caps_now) {
            return fail(m, why);
        }
    }
    let draft = getv(data, before, "draft").as_bool().unwrap_or(true);
    let enabled = getv(data, before, "enabled").as_bool().unwrap_or(false);
    if !draft {
        let trigger = data.get("trigger").cloned().unwrap_or_else(|| getv(data, before, "trigger"));
        if trigger["type"].as_str().is_none() {
            return fail(m, "choose a trigger before creating the automation");
        }
        if getv(data, before, "instructions").as_str().is_none_or(|i| i.trim().is_empty()) {
            return fail(m, "write instructions before creating the automation");
        }
    }
    // Delete and restore (AUTO-31): the server stamps the time.
    let was_deleted = before.is_some_and(|b| b["deleted_at"].is_string());
    let deleting = matches!(data.get("deleted_at"), Some(Json::String(_))) && !was_deleted;
    let restoring = data.get("deleted_at").is_some_and(Json::is_null) && was_deleted;
    match data.get("deleted_at") {
        Some(Json::String(_)) if was_deleted => {
            data.remove("deleted_at");
        }
        Some(Json::String(_)) => {
            data.insert("deleted_at".into(), json!(ctx.ts));
        }
        _ => {}
    }
    let deleted = if data.contains_key("deleted_at") { data["deleted_at"].is_string() } else { was_deleted };
    if before.is_some() && was_deleted && !restoring && data.keys().any(|k| k != "deleted_at") {
        return fail(m, "that automation was deleted; restore it first");
    }
    // Limits (AUTO-32): on create, on restore and when it moves.
    if before.is_none() || restoring || moved_from.is_some() {
        let count = |sql: &str, p: &dyn rusqlite::ToSql| -> Result<i64, MutationError> { tx.query_row(sql, [p], |r| r.get(0)).map_err(db(m)) };
        match &team {
            Some(t) => {
                if count("SELECT COUNT(*) FROM automations WHERE team_id = ?1 AND deleted_at IS NULL", t)? >= MAX_PER_TEAM {
                    return fail(m, format!("a team can have at most {MAX_PER_TEAM} automations"));
                }
            }
            None => {
                if tx.query_row("SELECT COUNT(*) FROM automations WHERE team_id IS NULL AND deleted_at IS NULL", [], |r| r.get::<_, i64>(0)).map_err(db(m))? >= MAX_WORKSPACE {
                    return fail(m, format!("a workspace can have at most {MAX_WORKSPACE} workspace-level automations"));
                }
            }
        }
    }
    let becomes_draft = before.is_none() && draft || restoring && draft || before.is_some_and(|b| b["draft"] != json!(true)) && data.get("draft") == Some(&json!(true));
    if becomes_draft && !actor.is_empty() {
        let owner = before.and_then(|b| b["owner_id"].as_str()).unwrap_or(&actor).to_string();
        let drafts: i64 = tx.query_row("SELECT COUNT(*) FROM automations WHERE owner_id = ?1 AND draft = 1 AND deleted_at IS NULL", [&owner], |r| r.get(0)).map_err(db(m))?;
        if drafts >= MAX_DRAFTS_PER_PERSON {
            return fail(m, format!("you can have at most {MAX_DRAFTS_PER_PERSON} unpublished drafts"));
        }
    }
    // Derived fields.
    if before.is_none() {
        data.insert("owner_id".into(), json!(if actor.is_empty() { Json::Null } else { json!(actor) }));
        data.insert("created_at".into(), json!(ctx.ts));
        data.entry("draft").or_insert(json!(true));
        data.entry("enabled").or_insert(json!(false));
        data.entry("instructions").or_insert(json!(""));
    }
    data.insert("updated_at".into(), json!(ctx.ts));
    data.insert("updated_by".into(), if actor.is_empty() { Json::Null } else { json!(actor) });
    let trigger = data.get("trigger").cloned().unwrap_or_else(|| getv(data, before, "trigger"));
    let next = (enabled && !draft && !deleted).then(|| trigger_next(&trigger, ctx.now_ms)).flatten();
    if trigger_changed || data.contains_key("enabled") || data.contains_key("draft") || data.contains_key("deleted_at") {
        data.insert("next_run_at".into(), next.map(|n| json!(crate::time::format_ts(n))).unwrap_or(Json::Null));
    }
    // Deleting stops its runs at once: their next tool call sees the cancellation.
    if deleting {
        runs::cancel_open_runs(tx, ctx, &m.id, "The automation was deleted.").map_err(db(m))?;
    }
    if let Some(from) = moved_from {
        authoring::moved(tx, ctx, &m.id, from.as_deref(), team.as_deref()).map_err(db(m))?;
    }
    // Every published version is kept (AUTO-28).
    authoring::record_version(tx, ctx, &m.id, before, data).map_err(db(m))?;
    Ok(())
}

/// The behaviour fields an update changes.
fn changed_fields(data: &Map<String, Json>, before: &Json) -> Vec<&'static str> {
    ["instructions", "trigger", "access", "capabilities"].into_iter().filter(|k| data.get(*k).is_some_and(|v| *v != before[*k])).collect()
}

/// Client deletes go through Recently deleted (`deleted_at`); the server purges.
pub(crate) fn before_delete(ctx: &Ctx<'_>, m: &Mutation, entity: &Entity) -> Result<(), MutationError> {
    if ctx.actor_id.is_empty() {
        return Ok(());
    }
    match entity.name {
        "automation_runs" => fail(m, "automation runs are recorded by the server"),
        _ => fail(m, "delete an automation by moving it to Recently deleted (set deleted_at)"),
    }
}

/// The next scheduled run of a schedule trigger after `now_ms`.
pub fn trigger_next(trigger: &Json, now_ms: i64) -> Option<i64> {
    if trigger["type"] != "schedule" {
        return None;
    }
    let s: schedule::Schedule = serde_json::from_value(trigger["schedule"].clone()).ok()?;
    s.next_after(now_ms)
}

fn strings(v: &Json) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)).collect()
}

/// Check a trigger and return it normalized. A trigger may be empty (`{}`) while drafting.
pub fn normalize_trigger(c: &Connection, now_ms: i64, team: Option<&str>, t: &Json) -> Result<Json, String> {
    normalize_trigger_at(c, Some(now_ms), team, t)
}

/// `normalize_trigger`; `None`: don't refuse a schedule that started in the past (an automation
/// moving to another place keeps its schedule).
fn normalize_trigger_at(c: &Connection, now_ms: Option<i64>, team: Option<&str>, t: &Json) -> Result<Json, String> {
    let Some(kind) = t["type"].as_str() else {
        return if t.is_null() || t.as_object().is_some_and(Map::is_empty) { Ok(json!({})) } else { Err("trigger.type must be one of schedule, event, triage, webhook, pull_request, slack".into()) };
    };
    match kind {
        "schedule" => {
            let mut s: schedule::Schedule = serde_json::from_value(t["schedule"].clone()).map_err(|_| "a schedule needs frequency, start_date, time and timezone".to_string())?;
            s.validate(now_ms)?;
            Ok(json!({ "type": "schedule", "schedule": s }))
        }
        "event" => {
            let entity = t["entity"].as_str().unwrap_or_default();
            if !EVENT_ENTITIES.contains(&entity) {
                return Err(format!("event triggers watch {}", EVENT_ENTITIES.join(", ")));
            }
            if team.is_some() && matches!(entity, "initiatives" | "releases" | "customers") {
                return Err(format!("{entity} belong to the workspace: use a workspace automation"));
            }
            let event = t["event"].as_str().unwrap_or_default();
            if !events_of(entity).contains(&event) {
                return Err(format!("{entity} events are {}", events_of(entity).join(", ")));
            }
            if team.is_some() && entity == "teams" && event == "created" {
                return Err("a new team is never in this team: watch team creation from a workspace automation".into());
            }
            let cond = conditions::validate(entity, &t["conditions"])?;
            if event == "matches" && cond.as_array().is_none_or(Vec::is_empty) {
                return Err("a “starts matching” trigger needs at least one condition".into());
            }
            Ok(json!({ "type": "event", "entity": entity, "event": event, "conditions": cond }))
        }
        "triage" => {
            let Some(team) = team else { return Err("triage automations belong to a team".into()) };
            let on: bool = c.query_row("SELECT COALESCE(triage_enabled, 1) FROM teams WHERE id = ?1", [team], |r| r.get(0)).map_err(|e| e.to_string())?;
            if !on {
                return Err("turn on triage for this team first".into());
            }
            let cond = conditions::validate("issues", &t["conditions"])?;
            Ok(json!({ "type": "triage", "conditions": cond }))
        }
        "webhook" => Ok(json!({ "type": "webhook" })),
        "pull_request" => {
            let events = strings(&t["events"]);
            if events.is_empty() || events.iter().any(|e| !PR_EVENTS.contains(&e.as_str())) {
                return Err(format!("choose pull request events from {}", PR_EVENTS.join(", ")));
            }
            let allowed = crate::codehost::Settings::read(c).map_err(|e| e.to_string())?;
            if allowed.automation_repos.is_empty() {
                return Err("an admin must allow repositories for automations first (Settings › Integrations › GitHub)".into());
            }
            let repos = strings(&t["repos"]);
            if let Some(r) = repos.iter().find(|r| !allowed.automation_repos.iter().any(|a| a == "*" || a.eq_ignore_ascii_case(r))) {
                return Err(format!("{r} isn't a repository automations may use"));
            }
            let mut filters = Map::new();
            match &t["filters"] {
                Json::Null => {}
                Json::Object(f) => {
                    for (k, v) in f {
                        if !PR_FILTERS.contains(&k.as_str()) {
                            return Err(format!("pull request filters are {}", PR_FILTERS.join(", ")));
                        }
                        if !v.is_array() && !v.is_null() {
                            return Err(format!("filters.{k} is a list"));
                        }
                        let list = strings(v);
                        if !list.is_empty() {
                            filters.insert(k.clone(), json!(list));
                        }
                    }
                }
                _ => return Err("filters is an object".into()),
            }
            Ok(json!({ "type": "pull_request", "events": events, "repos": repos, "labels": strings(&t["labels"]), "filters": filters }))
        }
        // Slack messages and reactions (AUTO-19, AUTO-20; slack.rs).
        "slack" => slack::normalize_trigger(c, t),
        other => Err(format!("unknown trigger type '{other}'")),
    }
}

/// `{write, teams}`: whether the automation may change anything, and which teams it may change
/// (`null`: every team its owner can).
fn normalize_access(c: &Connection, actor: &str, a: &Json) -> Result<Json, String> {
    let write = a["write"].as_bool().unwrap_or(true);
    let teams = match &a["teams"] {
        Json::Null => Json::Null,
        Json::Array(_) => {
            let ids = strings(&a["teams"]);
            let visible = if actor.is_empty() { None } else { Some(crate::access::visible_team_ids(c, actor).map_err(|e| e.to_string())?) };
            for t in &ids {
                let exists: bool = c.query_row("SELECT COUNT(*) > 0 FROM teams WHERE id = ?1", [t], |r| r.get(0)).map_err(|e| e.to_string())?;
                if !exists || visible.as_ref().is_some_and(|v| !v.contains(t)) {
                    return Err("access.teams lists a team you can't see".into());
                }
            }
            json!(ids)
        }
        _ => return Err("access.teams is a list of team ids, or null for all".into()),
    };
    Ok(json!({ "write": write, "teams": teams }))
}

// ---- HTTP ------------------------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct St {
    pub store: Arc<Store>,
    pub public_url: Arc<str>,
}

pub fn router(store: Arc<Store>, public_url: &str) -> Router {
    Router::new()
        .route("/api/automations/settings", get(get_settings).put(put_settings))
        .route("/api/automations/slack", get(get_slack).put(put_slack))
        .route("/api/automations/slack/channels", get(slack_channels))
        .route("/api/automations/{id}/webhook", get(get_webhook).post(receive_webhook))
        .route("/api/automations/{id}/webhook/rotate", post(rotate_webhook))
        .route("/api/automations/{id}/webhook/secret", axum::routing::delete(revoke_webhook))
        .route("/api/automations/{id}/run", post(run_now))
        .route("/api/automations/{id}/dry-run", post(dry_run))
        .route("/api/automation-runs/{id}/cancel", post(cancel_run))
        .route("/api/automation-runs/{id}/chat", post(follow_up))
        .route("/api/automation-runs/{id}/approvals/{approval}", post(decide_approval))
        .merge(authoring::routes())
        .with_state(St { store, public_url: public_url.trim_end_matches('/').into() })
}

fn body_json(bytes: &Bytes) -> Result<Json, Response> {
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(bytes).map_err(|e| error(StatusCode::BAD_REQUEST, format!("body must be JSON: {e}")))
}

macro_rules! tryr {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(r) => return r,
        }
    };
}

fn settings_json(c: &Connection, user: &str) -> rusqlite::Result<Json> {
    let s = Settings::read(c);
    let role = crate::auth::role_of(c, user)?.unwrap_or_default();
    Ok(json!({
        "enabled": s.enabled, "teams": s.teams,
        "can_manage_settings": crate::access::is_admin_role(&role),
        "can_create_workspace": s.allows(None) && edit_refusal(c, user, None)?.is_none(),
        "limits": { "per_team": MAX_PER_TEAM, "workspace": MAX_WORKSPACE, "drafts_per_person": MAX_DRAFTS_PER_PERSON, "name": MAX_NAME, "description": MAX_DESCRIPTION, "conditions": conditions::MAX_CONDITIONS },
        "pr_repos": crate::codehost::Settings::read(c)?.automation_repos,
        // AUTO-39 (the same list: code access and pull request triggers) and AUTO-41.
        "code_repos": capabilities::repos(c),
        "coding_repos": crate::ai::automation_repositories(c, Some(user))?,
        "trusted_sources": capabilities::trusted_sources(c),
        "external_sources": capabilities::EXTERNAL_SOURCES.iter().map(|(k, n)| json!({ "id": k, "name": n })).collect::<Vec<_>>(),
        "can_manage_sources": role == "owner",
    }))
}

/// `GET /api/automations/settings`: the switch, its teams, limits and what the caller may do.
async fn get_settings(State(st): State<St>, headers: HeaderMap) -> Response {
    let user = tryr!(crate::auth::signed_in(&st.store, &headers));
    match st.store.with_conn(|c| settings_json(c, &user)) {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => internal(e),
    }
}

/// `PUT /api/automations/settings {enabled?, teams?: null | [team ids], code_repos?: [owner/name |
/// "*"], trusted_sources?: [source]}` (admins; AUTO-33, AUTO-39; trusted sources: owners, AUTO-41).
async fn put_settings(State(st): State<St>, headers: HeaderMap, bytes: Bytes) -> Response {
    let user = tryr!(crate::auth::admin(&st.store, &headers));
    let b = tryr!(body_json(&bytes));
    let sources = match b.get("trusted_sources") {
        None => None,
        Some(Json::Array(list)) => {
            let ids = strings(&b["trusted_sources"]);
            if ids.len() != list.len() || ids.iter().any(|s| !capabilities::EXTERNAL_SOURCES.iter().any(|(k, _)| k == s)) {
                return error(StatusCode::BAD_REQUEST, format!("trusted_sources holds {}", capabilities::EXTERNAL_SOURCES.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ")));
            }
            if st.store.with_conn(|c| crate::auth::role_of(c, &user)).ok().flatten().as_deref() != Some("owner") {
                return error(StatusCode::FORBIDDEN, "only workspace owners choose trusted trigger sources");
            }
            Some(ids)
        }
        Some(_) => return error(StatusCode::BAD_REQUEST, "trusted_sources is a list"),
    };
    let code_repos = match b.get("code_repos") {
        None => None,
        Some(Json::Array(list)) => {
            let repos: Option<Vec<String>> = list.iter().map(|r| r.as_str().map(|s| s.trim().to_string()).filter(|s| s == "*" || (s.split('/').count() == 2 && crate::github_app::valid_repo(s)))).collect();
            match repos {
                Some(r) => Some(r),
                None => return error(StatusCode::BAD_REQUEST, "code_repos holds owner/name strings or \"*\""),
            }
        }
        Some(_) => return error(StatusCode::BAD_REQUEST, "code_repos is a list of repositories"),
    };
    if !b["enabled"].is_null() && !b["enabled"].is_boolean() {
        return error(StatusCode::BAD_REQUEST, "enabled must be true or false");
    }
    let teams = match b.get("teams") {
        None => None,
        Some(Json::Null) => Some(None),
        Some(Json::Array(_)) => Some(Some(strings(&b["teams"]))),
        Some(_) => return error(StatusCode::BAD_REQUEST, "teams is a list of team ids, or null for every team"),
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let r = st.store.with_conn(|c| -> rusqlite::Result<Result<Json, String>> {
        let tx = c.unchecked_transaction()?;
        let mut changed = Map::new();
        if let Some(e) = b["enabled"].as_bool() {
            crate::audit::set_setting(&tx, "automations_enabled", Some(if e { "1" } else { "0" }))?;
            changed.insert("enabled".into(), json!(e));
        }
        if let Some(t) = teams {
            if let Some(list) = &t {
                for id in list {
                    let ok: bool = tx.query_row("SELECT COUNT(*) > 0 FROM teams WHERE id = ?1", [id], |r| r.get(0))?;
                    if !ok {
                        return Ok(Err(format!("no team {id}")));
                    }
                }
            }
            crate::audit::set_setting(&tx, "automations_teams", t.as_ref().map(|l| json!(l).to_string()).as_deref())?;
            changed.insert("teams".into(), json!(t));
        }
        if let Some(list) = &sources {
            crate::audit::set_setting(&tx, "automations_trusted_sources", Some(&json!(list).to_string()))?;
            changed.insert("trusted_sources".into(), json!(list));
        }
        if let Some(list) = &code_repos {
            let mut cs = crate::codehost::Settings::read(&tx)?;
            cs.automation_repos = list.clone();
            crate::audit::set_setting(&tx, "codehost", Some(&cs.to_json().to_string()))?;
            changed.insert("code_repos".into(), json!(list));
        }
        if !changed.is_empty() {
            crate::audit::log(&tx, &origin, now, "workspace.automations_settings_changed", Some(&user), None, Json::Object(changed))?;
        }
        tx.commit()?;
        Ok(Ok(settings_json(c, &user)?))
    });
    match r {
        Ok(Ok(v)) => axum::Json(v).into_response(),
        Ok(Err(m)) => error(StatusCode::BAD_REQUEST, m),
        Err(e) => internal(e),
    }
}

/// `GET /api/automations/slack`: each connected Slack workspace and its two switches (AUTO-22).
async fn get_slack(State(st): State<St>, headers: HeaderMap) -> Response {
    let user = tryr!(crate::auth::signed_in(&st.store, &headers));
    // The connected Slack workspaces aren't for guests (wave 30 fix).
    if st.store.with_conn(|c| crate::auth::role_of(c, &user)).ok().flatten().is_none_or(|r| r == "guest") {
        return error(StatusCode::FORBIDDEN, "guests can't see the Slack settings of automations");
    }
    match st.store.with_conn(|c| slack::settings_json(c, &user)) {
        Ok(v) => axum::Json(v).into_response(),
        Err(e) => internal(e),
    }
}

/// `PUT /api/automations/slack {workspace_id, agent?, automations?}` (admins, AUTO-22).
async fn put_slack(State(st): State<St>, headers: HeaderMap, bytes: Bytes) -> Response {
    let user = tryr!(crate::auth::admin(&st.store, &headers));
    let b = tryr!(body_json(&bytes));
    let Some(ws) = b["workspace_id"].as_str().map(str::to_string) else { return error(StatusCode::BAD_REQUEST, "name the Slack workspace (workspace_id)") };
    for k in ["agent", "automations"] {
        if !b[k].is_null() && !b[k].is_boolean() {
            return error(StatusCode::BAD_REQUEST, format!("{k} must be true or false"));
        }
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let r = st.store.with_conn(|c| -> rusqlite::Result<Result<Json, String>> {
        match slack::set_gate(c, &ws, b["agent"].as_bool(), b["automations"].as_bool())? {
            Ok(g) => {
                crate::audit::log(c, &origin, now, "workspace.slack_automations_changed", Some(&user), None, json!({ "workspace_id": ws, "agent": g.agent, "automations": g.automations }))?;
                Ok(Ok(slack::settings_json(c, &user)?))
            }
            Err(m) => Ok(Err(m)),
        }
    });
    match r {
        Ok(Ok(v)) => axum::Json(v).into_response(),
        Ok(Err(m)) => error(StatusCode::NOT_FOUND, m),
        Err(e) => internal(e),
    }
}

#[derive(serde::Deserialize)]
struct WorkspaceQ {
    workspace_id: String,
    /// The team whose automation is being edited (none: a workspace automation).
    team_id: Option<String>,
}

/// `GET /api/automations/slack/channels?workspace_id=&team_id=`: channels the Tangent app is in,
/// for the Slack trigger's picker. The list names private channels, so it takes the right to
/// manage automations where the automation lives (the team named, else the workspace); guests
/// never have it. A refused call reads and stores nothing.
async fn slack_channels(State(st): State<St>, headers: HeaderMap, axum::extract::Query(q): axum::extract::Query<WorkspaceQ>) -> Response {
    let user = tryr!(crate::auth::signed_in(&st.store, &headers));
    let team = q.team_id.as_deref().filter(|t| !t.is_empty());
    match st.store.with_conn(|c| edit_refusal(c, &user, team)) {
        Ok(Some(why)) => return error(StatusCode::FORBIDDEN, why),
        Ok(None) => {}
        Err(e) => return internal(e),
    }
    if let Some(why) = st.store.with_conn(|c| slack::refusal(c, &q.workspace_id)) {
        return error(StatusCode::CONFLICT, why);
    }
    match slack::channels(&st.store, &q.workspace_id).await {
        Ok(list) => axum::Json(json!({ "channels": list })).into_response(),
        Err(m) => error(StatusCode::BAD_GATEWAY, m),
    }
}

/// The automation as `user` sees it, if they do.
pub(crate) fn visible(c: &Connection, user: &str, id: &str) -> rusqlite::Result<Option<Json>> {
    let Some(row) = read_row(c, &AUTOMATIONS, id)? else { return Ok(None) };
    let access = crate::access::Access::for_user(c, user)?;
    Ok(access.sees_row(c, "automations", &row)?.then_some(row))
}

/// The automation, if `user` may change it; 404 or 403 otherwise.
pub(crate) fn editable(store: &Store, user: &str, id: &str) -> Result<Json, Response> {
    store
        .with_conn(|c| -> rusqlite::Result<Result<Json, Response>> {
            let Some(row) = visible(c, user, id)? else { return Ok(Err(error(StatusCode::NOT_FOUND, "no such automation"))) };
            Ok(match edit_refusal(c, user, row["team_id"].as_str())?.or(capabilities::editors_refusal(c, user, &row)?) {
                Some(why) => Err(error(StatusCode::FORBIDDEN, why)),
                None => Ok(row),
            })
        })
        .unwrap_or_else(|e| Err(internal(e)))
}

fn webhook_json(st: &St, id: &str, secret: Option<&str>) -> Json {
    let url = format!("{}/api/automations/{id}/webhook", st.public_url);
    let Some(secret) = secret else {
        return json!({ "url": url, "secret": null, "revoked": true, "example": null, "signing": "standard-webhooks" });
    };
    json!({
        "url": url, "secret": secret, "revoked": false, "signing": "standard-webhooks",
        "example": format!("curl -X POST '{url}' -H 'Authorization: Bearer {secret}' -H 'Content-Type: application/json' -H 'Webhook-Id: evt_123' -d '{{\"message\": \"hello\"}}'"),
    })
}

/// The automation's webhook secret, if it has one (never makes one). A revoked secret is an
/// empty `sealed`.
fn stored_secret(store: &Store, id: &str) -> Option<String> {
    let key = crate::connections::key(store).ok()?;
    let sealed = store.with_conn(|c| c.query_row("SELECT sealed FROM automation_secrets WHERE automation_id = ?1", [id], |r| r.get::<_, String>(0)).optional()).ok()??;
    if sealed.is_empty() {
        return None;
    }
    String::from_utf8(crate::connections::open_sealed(&key, id, &sealed).ok()?).ok()
}

/// The secret (`None` once revoked); made on first look, and anew when rotating.
fn secret_of(store: &Store, id: &str, rotate: bool) -> anyhow::Result<Option<String>> {
    let key = crate::connections::key(store)?;
    if !rotate
        && let Some(sealed) = store.with_conn(|c| c.query_row("SELECT sealed FROM automation_secrets WHERE automation_id = ?1", [id], |r| r.get::<_, String>(0)).optional())?
    {
        if sealed.is_empty() {
            return Ok(None);
        }
        return Ok(Some(String::from_utf8(crate::connections::open_sealed(&key, id, &sealed)?)?));
    }
    let secret = signing::new_secret();
    let sealed = crate::connections::seal(&key, id, secret.as_bytes())?;
    let now = store.now_ms();
    store.with_conn(|c| {
        c.execute(
            "INSERT INTO automation_secrets (automation_id, sealed, created_ms) VALUES (?1, ?2, ?3) ON CONFLICT(automation_id) DO UPDATE SET sealed = excluded.sealed, created_ms = excluded.created_ms",
            params![id, sealed, now],
        )
    })?;
    Ok(Some(secret))
}

/// `GET /api/automations/{id}/webhook`: the URL, secret and an example request (editors).
async fn get_webhook(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = tryr!(crate::auth::signed_in(&st.store, &headers));
    let row = tryr!(editable(&st.store, &user, &id));
    if row["trigger"]["type"] != "webhook" {
        return error(StatusCode::BAD_REQUEST, "this automation isn't started by a webhook");
    }
    match secret_of(&st.store, &id, false) {
        Ok(s) => axum::Json(webhook_json(&st, &id, s.as_deref())).into_response(),
        Err(e) => internal(e),
    }
}

/// `POST /api/automations/{id}/webhook/rotate`: a new secret; the old one stops working at once.
async fn rotate_webhook(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = tryr!(crate::auth::signed_in(&st.store, &headers));
    let row = tryr!(editable(&st.store, &user, &id));
    if row["trigger"]["type"] != "webhook" {
        return error(StatusCode::BAD_REQUEST, "this automation isn't started by a webhook");
    }
    match secret_of(&st.store, &id, true) {
        Ok(s) => {
            audit_secret(&st, &headers, &user, &id, "automation.webhook_secret_rotated");
            axum::Json(webhook_json(&st, &id, s.as_deref())).into_response()
        }
        Err(e) => internal(e),
    }
}

/// `DELETE /api/automations/{id}/webhook/secret`: revoke the secret. Nothing authenticates
/// (bearer or signature) until Rotate makes a new one (AUTO-18).
async fn revoke_webhook(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = tryr!(crate::auth::signed_in(&st.store, &headers));
    let row = tryr!(editable(&st.store, &user, &id));
    if row["trigger"]["type"] != "webhook" {
        return error(StatusCode::BAD_REQUEST, "this automation isn't started by a webhook");
    }
    let now = st.store.now_ms();
    let r = st.store.with_conn(|c| {
        c.execute(
            "INSERT INTO automation_secrets (automation_id, sealed, created_ms) VALUES (?1, '', ?2) ON CONFLICT(automation_id) DO UPDATE SET sealed = '', created_ms = excluded.created_ms",
            params![id, now],
        )
    });
    match r {
        Ok(_) => {
            audit_secret(&st, &headers, &user, &id, "automation.webhook_secret_revoked");
            axum::Json(webhook_json(&st, &id, None)).into_response()
        }
        Err(e) => internal(e),
    }
}

fn audit_secret(st: &St, headers: &HeaderMap, user: &str, id: &str, kind: &str) {
    let origin = crate::audit::Origin::from_headers(headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, kind, Some(user), Some(("automation", id)), json!({})));
}

/// Compare secrets without stopping at the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Bodies a webhook takes.
const MAX_WEBHOOK_BODY: usize = 256 * 1024;

/// `POST /api/automations/{id}/webhook` with `Authorization: Bearer <secret>`, or signed the
/// Standard Webhooks way (`webhook-id`, `webhook-timestamp`, `webhook-signature`; `signing.rs`,
/// AUTO-18), and a JSON body: answers 202 once the run is queued (AUTO-16). A `Webhook-Id` seen
/// before answers 202 again with the same run, even when deliveries race (AUTO-17). An unknown
/// automation and a wrong secret get the same 401, after the same work (a constant-time compare
/// of hashes, or a signature check against a placeholder), so the endpoint never tells whether an
/// id exists.
async fn receive_webhook(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    let header = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or_default().trim().to_string();
    let auth = header("authorization");
    let given = auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer ")).unwrap_or_default().trim().to_string();
    let unauthorized = || error(StatusCode::UNAUTHORIZED, "send the automation's secret as `Authorization: Bearer <secret>`, or sign the request (Standard Webhooks)");
    let secret = stored_secret(&st.store, &id);
    let signature = header("webhook-signature");
    let signed = given.is_empty() && !signature.is_empty();
    let ok = if signed {
        let placeholder = "whsec_bm8tc2VjcmV0LXBsYWNlaG9sZGVyLWtleS0wMDAwMDA=";
        let checked = signing::verify(secret.as_deref().unwrap_or(placeholder), &header("webhook-id"), &header("webhook-timestamp"), &signature, &bytes, st.store.now_ms());
        checked.is_ok() && secret.is_some()
    } else {
        let expected = crate::store::hash_token(secret.as_deref().unwrap_or("tangent_whsec_no-secret-placeholder"));
        same(expected.as_bytes(), crate::store::hash_token(&given).as_bytes()) && secret.is_some() && !given.is_empty()
    };
    if !ok {
        return unauthorized();
    }
    let row = match st.store.with_conn(|c| read_row(c, &AUTOMATIONS, &id)) {
        Ok(Some(r)) => r,
        Ok(None) => return unauthorized(),
        Err(e) => return internal(e),
    };
    if row["trigger"]["type"] != "webhook" || row["deleted_at"].is_string() || row["draft"] == json!(true) || row["enabled"] != json!(true) {
        return error(StatusCode::CONFLICT, "this automation isn't accepting webhooks (it is off, a draft, deleted or no longer webhook-triggered)");
    }
    if !st.store.with_conn(|c| Settings::read(c).allows(row["team_id"].as_str())) {
        return error(StatusCode::CONFLICT, "automations are switched off for this workspace");
    }
    if bytes.len() > MAX_WEBHOOK_BODY {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "webhook bodies are limited to 256 KB");
    }
    let body: Json = match serde_json::from_slice(&bytes) {
        Ok(b) => b,
        Err(_) => return error(StatusCode::BAD_REQUEST, "the body must be JSON"),
    };
    let event_id = Some(header("webhook-id")).filter(|s| !s.is_empty() && s.len() <= 200);
    let mut trigger = json!({ "kind": "webhook", "label": "Webhook received", "event_id": event_id, "body": body });
    if signed {
        trigger["signed"] = json!(true);
    }
    // Look up the event id, create the run and remember the id in one write, so deliveries of the
    // same event that arrive together still start one run (AUTO-17). Ids are kept 30 days.
    let created = st.store.write_internal("", |tx, ctx| -> rusqlite::Result<(String, bool)> {
        if let Some(e) = &event_id {
            tx.execute("DELETE FROM automation_webhook_events WHERE created_ms < ?1", [ctx.now_ms - PURGE_DAYS * 86_400_000])?;
            if let Some(run) = tx.query_row("SELECT run_id FROM automation_webhook_events WHERE automation_id = ?1 AND event_id = ?2", [&id, e], |r| r.get::<_, String>(0)).optional()? {
                return Ok((run, true));
            }
        }
        let run = runs::create_run_tx(tx, ctx, &row, "webhook", trigger.clone(), None, false, None)?;
        if let Some(e) = &event_id {
            tx.execute("INSERT INTO automation_webhook_events (automation_id, event_id, run_id, created_ms) VALUES (?1, ?2, ?3, ?4)", params![id, e, run, ctx.now_ms])?;
        }
        Ok((run, false))
    });
    let run = match created {
        Ok((run, true)) => return (StatusCode::ACCEPTED, axum::Json(json!({ "accepted": true, "run_id": run, "duplicate": true }))).into_response(),
        Ok((run, false)) => run,
        Err(e) => return internal(e),
    };
    runs::start(&st.store, &st.public_url, &run);
    (StatusCode::ACCEPTED, axum::Json(json!({ "accepted": true, "run_id": run }))).into_response()
}

/// A row by id, else by its exact name (any case).
fn by_id_or_name(c: &Connection, e: &Entity, r: &str) -> Result<Option<Json>, String> {
    if let Some(row) = read_row(c, e, r).map_err(|e| e.to_string())? {
        return Ok(Some(row));
    }
    Ok(crate::compat::db::rows(c, e, "WHERE lower(name) = lower(?1)", [r.trim()]).map_err(|e| e.to_string())?.pop())
}

/// The item a manual run is about: `{kind, id}` (an id, or a project's, initiative's or
/// cycle's name) or an issue identifier.
fn target_of(c: &Connection, user: &str, t: &Json) -> Result<Option<(String, Json)>, String> {
    if t.is_null() {
        return Ok(None);
    }
    let (kind, r) = match t {
        Json::String(s) => ("issue".to_string(), s.clone()),
        _ => (t["kind"].as_str().unwrap_or("issue").to_string(), t["id"].as_str().unwrap_or_default().to_string()),
    };
    let (entity, row) = match kind.as_str() {
        "issue" => ("issues", crate::lookup::issue(c, &r)?),
        "project" => ("projects", crate::lookup::project(c, &r)?),
        "initiative" => ("initiatives", by_id_or_name(c, &crate::initiatives::INITIATIVES, &r)?.ok_or("no initiative matches that")?),
        "cycle" => ("cycles", by_id_or_name(c, &crate::schema::CYCLES, &r)?.ok_or("no cycle matches that")?),
        "release" => ("releases", by_id_or_name(c, &crate::releases::RELEASES, &r)?.ok_or("no release matches that")?),
        _ => return Err("target.kind is issue, project, initiative, cycle or release".into()),
    };
    let access = crate::access::Access::for_user(c, user).map_err(|e| e.to_string())?;
    if !access.sees_row(c, entity, &row).map_err(|e| e.to_string())? {
        return Err(format!("no {kind} matches that"));
    }
    Ok(Some((entity.to_string(), row)))
}

/// `POST /api/automations/{id}/run {target?}`: run it now (AUTO-29). Schedule triggers need no
/// target; issue, project, initiative and cycle triggers take the item to run on. Triggers that
/// need their original event (a comment, a posted update, a webhook or pull request) can't.
async fn run_now(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    manual(st, headers, id, bytes, false).await
}

/// `POST /api/automations/{id}/dry-run {target?, instructions?, body?}`: rehearse it against live
/// data; nothing is saved or posted (AUTO-45). Drafts and switched-off automations can rehearse,
/// and unsaved instructions can be tried.
async fn dry_run(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    manual(st, headers, id, bytes, true).await
}

async fn manual(st: St, headers: HeaderMap, id: String, bytes: Bytes, dry: bool) -> Response {
    let user = tryr!(crate::auth::signed_in(&st.store, &headers));
    let row = tryr!(editable(&st.store, &user, &id));
    let b = tryr!(body_json(&bytes));
    if row["deleted_at"].is_string() {
        return error(StatusCode::CONFLICT, "restore the automation first");
    }
    if !st.store.with_conn(|c| Settings::read(c).allows(row["team_id"].as_str())) {
        return error(StatusCode::CONFLICT, "automations are switched off for this workspace");
    }
    let trigger = &row["trigger"];
    let kind = trigger["type"].as_str().unwrap_or_default();
    if !dry {
        if row["draft"] == json!(true) || row["enabled"] != json!(true) {
            return error(StatusCode::CONFLICT, "turn the automation on before running it");
        }
        let needs_event = matches!(kind, "webhook" | "pull_request" | "slack")
            || matches!(trigger["event"].as_str(), Some("commented" | "update_posted"))
            || matches!(trigger["entity"].as_str(), Some("customers" | "documents" | "teams"));
        if needs_event {
            return error(StatusCode::BAD_REQUEST, "this trigger needs the event that starts it, so it can't run on demand");
        }
    }
    if kind.is_empty() && !dry {
        return error(StatusCode::BAD_REQUEST, "choose a trigger first");
    }
    // A selection (AUTO-50): `targets`, one run per item, all checked before any starts.
    let selection = match &b["targets"] {
        Json::Null => None,
        Json::Array(list) if !list.is_empty() && list.len() <= MAX_SELECTION && !dry => Some(list.clone()),
        Json::Array(_) if dry => return error(StatusCode::BAD_REQUEST, "dry runs take one target"),
        _ => return error(StatusCode::BAD_REQUEST, format!("targets is a list of 1 to {MAX_SELECTION} items")),
    };
    let wanted_entity = match kind {
        "event" => trigger["entity"].as_str(),
        "triage" => Some("issues"),
        _ => None,
    };
    let mut targets = vec![];
    for t in selection.clone().unwrap_or_else(|| vec![b["target"].clone()]) {
        let target = match st.store.with_conn(|c| target_of(c, &user, &t)) {
            Ok(t) => t,
            Err(m) => return error(StatusCode::BAD_REQUEST, m),
        };
        if selection.is_some() && target.as_ref().is_none_or(|(e, _)| e != "issues") {
            return error(StatusCode::BAD_REQUEST, "a selection is a list of issues");
        }
        if let Some(e) = wanted_entity {
            match &target {
                None if !dry => return error(StatusCode::BAD_REQUEST, format!("choose the {} to run it on", e.trim_end_matches('s'))),
                Some((te, _)) if te != e => return error(StatusCode::BAD_REQUEST, format!("this automation runs on {e}")),
                _ => {}
            }
        }
        if let (Some(t), Some((te, tr))) = (row["team_id"].as_str(), &target)
            && (wanted_entity.is_some() || selection.is_some())
            && !runs::in_team(te, tr, t)
        {
            return error(StatusCode::BAD_REQUEST, "that item isn't in this automation's team");
        }
        targets.push(target);
    }
    // A dry run acts as whoever starts it: refused while a spend limit blocks them or the
    // automation (it never waits and never pauses the automation).
    if dry {
        let now = st.store.now_ms();
        match st.store.with_conn(|c| crate::ai::limits::check(c, now, &user, Some(&id))) {
            Ok(Err(b)) => return error(StatusCode::TOO_MANY_REQUESTS, b.message_for(Some(&user))),
            Ok(Ok(_)) => {}
            Err(e) => return internal(e),
        }
    }
    let instructions = if dry { b["instructions"].as_str().map(str::to_string) } else { None };
    let mut started = vec![];
    for target in &targets {
        let label = match target {
            Some((e, r)) => st.store.with_conn(|c| runs::item_label(c, e, r)),
            None => String::new(),
        };
        let mut trig = json!({ "kind": "manual", "label": if dry { "Dry run" } else if selection.is_some() { "Run on selection" } else { "Run manually" }, "item": label });
        if let Some(sel) = &selection {
            trig["selection"] = json!(sel.len());
        }
        if dry && kind == "webhook" && !b["body"].is_null() {
            trig["body"] = b["body"].clone();
        }
        let target_ref = target.as_ref().map(|(e, r)| (e.as_str(), r["id"].as_str().unwrap_or_default()));
        let run = match runs::create_run(&st.store, &row, "manual", trig, target_ref, dry, Some(&user)) {
            Ok(r) => r,
            Err(e) => return internal(e),
        };
        if let Some(i) = &instructions {
            runs::set_instructions_override(&run, i.clone());
        }
        runs::start(&st.store, &st.public_url, &run);
        started.push(run);
    }
    let seen: rusqlite::Result<Vec<Json>> = st.store.with_conn(|c| started.iter().filter_map(|r| run_as_seen(c, &user, r).transpose()).collect());
    match seen {
        Ok(list) if selection.is_some() => (StatusCode::ACCEPTED, axum::Json(json!({ "runs": list }))).into_response(),
        Ok(mut list) if !list.is_empty() => (StatusCode::ACCEPTED, axum::Json(list.remove(0))).into_response(),
        Ok(_) => error(StatusCode::NOT_FOUND, "no such run"),
        Err(e) => internal(e),
    }
}

/// Issues one run on a selection may take (AUTO-50).
pub const MAX_SELECTION: usize = 50;

/// A run as `user` may read it (redacted unless they see its details); `None` for someone else's
/// dry run or a run of an automation they don't see.
fn run_as_seen(c: &Connection, user: &str, id: &str) -> rusqlite::Result<Option<Json>> {
    let Some(run) = read_row(c, &AUTOMATION_RUNS, id)? else { return Ok(None) };
    if run["dry_run"] == json!(true) && run["started_by"].as_str() != Some(user) {
        return Ok(None);
    }
    if visible(c, user, run["automation_id"].as_str().unwrap_or_default())?.is_none() {
        return Ok(None);
    }
    let access = crate::access::Access::for_user(c, user)?;
    Ok(Some(access.redact("automation_runs", run)))
}

/// `POST /api/automation-runs/{id}/cancel`: stop a queued or running run (editors).
async fn cancel_run(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = tryr!(crate::auth::signed_in(&st.store, &headers));
    let run = match st.store.with_conn(|c| run_as_seen(c, &user, &id)) {
        Ok(Some(r)) => r,
        Ok(None) => return error(StatusCode::NOT_FOUND, "no such run"),
        Err(e) => return internal(e),
    };
    let _ = tryr!(editable(&st.store, &user, run["automation_id"].as_str().unwrap_or_default()));
    let r = st.store.write_internal("", |tx, ctx| runs::cancel_run(tx, ctx, &id, "Cancelled."));
    match r {
        Ok(_) => match st.store.with_conn(|c| run_as_seen(c, &user, &id)) {
            Ok(Some(r)) => axum::Json(r).into_response(),
            _ => error(StatusCode::NOT_FOUND, "no such run"),
        },
        Err(e) => internal(e),
    }
}

/// `POST /api/automation-runs/{id}/chat {message}`: ask the agent about a run; the run's
/// trigger, steps, summary and answer go along as context (AUTO-26), as far as the asker may read
/// them. Returns the chat.
async fn follow_up(State(st): State<St>, headers: HeaderMap, Path(id): Path<String>, bytes: Bytes) -> Response {
    let user = tryr!(crate::auth::signed_in(&st.store, &headers));
    let b = tryr!(body_json(&bytes));
    let message = b["message"].as_str().map(str::trim).unwrap_or_default().to_string();
    if message.is_empty() {
        return error(StatusCode::BAD_REQUEST, "message is required");
    }
    let context = match st.store.with_conn(|c| -> rusqlite::Result<Option<String>> {
        // Anyone who sees the run may ask about it, with only what they see of it:
        // the agent gets a redacted run's status and trigger, never what it read or did.
        let Some(run) = run_as_seen(c, &user, &id)? else { return Ok(None) };
        let Some(a) = visible(c, &user, run["automation_id"].as_str().unwrap_or_default())? else { return Ok(None) };
        Ok(Some(runs::run_context(c, &a, &run)))
    }) {
        Ok(Some(c)) => c,
        Ok(None) => return error(StatusCode::NOT_FOUND, "no such run"),
        Err(e) => return internal(e),
    };
    match crate::agent::start_chat(&st.store, &st.public_url, &user, &message, &context) {
        Ok(chat) => (StatusCode::CREATED, axum::Json(chat)).into_response(),
        Err(m) => error(StatusCode::FORBIDDEN, m),
    }
}

/// `POST /api/automation-runs/{id}/approvals/{approval} {decision: "approve" | "deny"}`: decide a
/// connector call the run waits on (AUTO-25). Only whom the run acts as may.
async fn decide_approval(State(st): State<St>, headers: HeaderMap, Path((id, approval)): Path<(String, String)>, bytes: Bytes) -> Response {
    let user = tryr!(crate::auth::signed_in(&st.store, &headers));
    let b = tryr!(body_json(&bytes));
    let approve = match b["decision"].as_str() {
        Some("approve") => true,
        Some("deny") => false,
        _ => return error(StatusCode::BAD_REQUEST, "decision must be approve or deny"),
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    match runs::decide(&st.store, &st.public_url, &user, &id, &approval, approve, &origin) {
        Ok(()) => match st.store.with_conn(|c| run_as_seen(c, &user, &id)) {
            Ok(Some(r)) => axum::Json(r).into_response(),
            _ => error(StatusCode::NOT_FOUND, "no such run"),
        },
        Err((403, m)) => error(StatusCode::FORBIDDEN, m),
        Err((404, m)) => error(StatusCode::NOT_FOUND, m),
        Err((409, m)) => error(StatusCode::CONFLICT, m),
        Err((_, m)) => internal(m),
    }
}

/// Record an automation row change made by the server (`runs.rs`), as an op.
pub(crate) fn touch(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, id: &str, sets: &[(&str, Json)]) -> rusqlite::Result<()> {
    for (k, v) in sets {
        let sql_v: rusqlite::types::Value = match v {
            Json::Null => rusqlite::types::Value::Null,
            Json::Bool(b) => rusqlite::types::Value::Integer(*b as i64),
            Json::Number(n) => n.as_i64().map(rusqlite::types::Value::Integer).unwrap_or(rusqlite::types::Value::Real(n.as_f64().unwrap_or(0.0))),
            Json::String(s) => rusqlite::types::Value::Text(s.clone()),
            other => rusqlite::types::Value::Text(other.to_string()),
        };
        tx.execute(&format!("UPDATE automations SET {k} = ?2 WHERE id = ?1"), params![id, sql_v])?;
    }
    record(tx, ctx, &AUTOMATIONS, id, None)
}
