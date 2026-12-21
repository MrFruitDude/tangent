//! Project templates (PROJ-34 to PROJ-37) and page templates (DOC-11). A store child module,
//! hooked from `store.rs` (the `projects` create and update arms, and one line after a create).
//!
//! - **Project templates** (`project_templates`): workspace-wide (`team_id` null) or one team's.
//!   `project` presets the new project's fields (name, description, icon, color, status, priority,
//!   lead, members, teams, labels and the initiatives it joins), `milestones` lists the milestones
//!   it starts with, and `issues` the issues it starts with. A template issue has its own title,
//!   description, presets, team, milestone (by name) and sub-issues, or reuses an issue template
//!   (`template_id`), whose title, starter text, presets and sub-issues it brings along.
//! - **Applying one**: a project create naming `template_id` gets the template's presets for every
//!   field the mutation leaves out, and then, in the same transaction and through the same checks
//!   as any client write, its milestones, initiative links, issues and sub-issues. One mutation,
//!   one batch: either all of it exists afterwards or none of it does. `projects.template_id`
//!   records which template made the project and never changes.
//! - **Scope**: a team template is usable only for projects in that team, so its team must be among the project's teams. Workspace
//!   templates may not preset team-only fields on their issues unless the issue names its team.
//! - **Team default** (`teams.default_project_template_id`): the template a team's "New project"
//!   starts from; a workspace template or one of the team's own. Deleting the template clears it.
//! - **Page templates** (`document_templates`): workspace-wide or one team's; a title, an icon
//!   and a Markdown body. Clients offer them on a new, empty page and copy them into it.

use super::{Ctx, Mutation, MutationError, fail, friendly_db_error, read_row, str_field};
use crate::schema::{self, Entity, Kind::*, OnDelete, ro, w};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

pub static PROJECT_TEMPLATES: Entity = Entity {
    name: "project_templates",
    fields: &[
        schema::req("name", Text),
        w("description", Text),
        w("team_id", Text),
        w("project", Json),
        w("milestones", Json),
        w("issues", Json),
        w("sort_order", Real),
        ro("creator_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

pub static DOCUMENT_TEMPLATES: Entity = Entity {
    name: "document_templates",
    fields: &[
        schema::req("name", Text),
        w("description", Text),
        w("team_id", Text),
        w("title", Text),
        w("icon", Text),
        w("body", Text),
        w("sort_order", Real),
        ro("creator_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

/// Deleting a project template clears it as a team's default. Projects keep `template_id`.
pub static PROJECT_TEMPLATE_DEPS: [(&Entity, &str, OnDelete); 1] = [(&schema::TEAMS, "default_project_template_id", OnDelete::SetNull)];

pub const MIGRATIONS: &str = r#"
CREATE TABLE IF NOT EXISTS project_templates (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  description TEXT,
  team_id TEXT REFERENCES teams(id) ON DELETE CASCADE,
  project TEXT NOT NULL DEFAULT '{}',
  milestones TEXT NOT NULL DEFAULT '[]',
  issues TEXT NOT NULL DEFAULT '[]',
  sort_order REAL NOT NULL DEFAULT 0,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS document_templates (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  description TEXT,
  team_id TEXT REFERENCES teams(id) ON DELETE CASCADE,
  title TEXT,
  icon TEXT,
  body TEXT NOT NULL DEFAULT '',
  sort_order REAL NOT NULL DEFAULT 0,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS project_templates_team ON project_templates(team_id);
CREATE INDEX IF NOT EXISTS document_templates_team ON document_templates(team_id);
"#;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(MIGRATIONS)
}

/// Project fields a template may preset (`project_templates.project`).
pub const PROJECT_PRESETS: &[&str] = &["name", "description", "icon", "color", "status", "priority", "lead_id", "member_ids", "team_ids", "label_ids", "initiative_ids"];
/// Keys of one template issue (`project_templates.issues[]`).
const ISSUE_KEYS: &[&str] = &["title", "description", "template_id", "team_id", "milestone", "fields", "children"];
const MAX_MILESTONES: usize = 50;
const MAX_ISSUES: usize = 100;

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

fn merged<'a>(data: &'a Map<String, Json>, before: Option<&'a Json>, key: &str) -> Option<&'a Json> {
    match data.get(key) {
        Some(v) => Some(v),
        None => before.and_then(|b| b.get(key)),
    }
}

fn ids(v: Option<&Json>) -> Vec<String> {
    v.and_then(Json::as_array).into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect()
}

fn team_exists(tx: &Transaction<'_>, m: &Mutation, team: &str) -> Result<bool, MutationError> {
    let n: i64 = tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1", [team], |r| r.get(0)).map_err(db(m))?;
    Ok(n > 0)
}

/// What the writer of a template may name in it: teams and issue templates they can see. Ids
/// the template already named before this write stay allowed (someone else may have put a team
/// there that this writer can't see), so editing a template never fails on what they didn't
/// add. Anything else they can't see reads "does not exist", exactly like a missing one.
struct Seen<'a> {
    tx: &'a Transaction<'a>,
    access: Option<crate::access::Access>,
    known: std::collections::HashSet<String>,
}

impl Seen<'_> {
    fn team(&self, m: &Mutation, team: &str) -> Result<bool, MutationError> {
        if self.known.contains(team) {
            return team_exists(self.tx, m, team);
        }
        let live: bool = self.tx.query_row("SELECT deleted_at IS NULL FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional().map_err(db(m))?.unwrap_or(false);
        Ok(live && self.access.as_ref().is_none_or(|a| a.sees(&crate::access::Scope::TeamRow(team.to_string()))))
    }

    /// The issue template `id`, if it exists and the writer may name it.
    fn issue_template(&self, m: &Mutation, id: &str) -> Result<Option<Json>, MutationError> {
        let Some(t) = read_row(self.tx, &schema::TEMPLATES, id).map_err(db(m))? else { return Ok(None) };
        if self.known.contains(id) {
            return Ok(Some(t));
        }
        Ok(match &self.access {
            Some(a) if !a.sees_row(self.tx, "templates", &t).map_err(db(m))? => None,
            _ => Some(t),
        })
    }
}

/// The team and issue template ids a template names (its team, preset teams, issues' teams and
/// issue templates).
fn named_ids(t: &Json) -> std::collections::HashSet<String> {
    let mut out: std::collections::HashSet<String> = ids(t["project"].get("team_ids")).into_iter().collect();
    out.extend(t["team_id"].as_str().map(str::to_string));
    for i in t["issues"].as_array().into_iter().flatten() {
        out.extend(i["team_id"].as_str().map(str::to_string));
        out.extend(i["template_id"].as_str().map(str::to_string));
    }
    out
}

fn check_name(m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    if let Some(name) = data.get("name")
        && !name.as_str().is_some_and(|n| !n.trim().is_empty() && n.chars().count() <= 80)
    {
        return fail(m, "a template needs a name of at most 80 characters");
    }
    Ok(())
}

fn stamp(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, table: &str, data: &mut Map<String, Json>, creating: bool) -> Result<(), MutationError> {
    let ts = json!(ctx.ts);
    if creating {
        if data.get("sort_order").is_none_or(Json::is_null) {
            let max: f64 = tx.query_row(&format!("SELECT COALESCE(MAX(sort_order), 0) FROM {table}"), [], |r| r.get(0)).map_err(db(m))?;
            data.insert("sort_order".into(), json!(max + 1.0));
        }
        data.insert("creator_id".into(), json!(ctx.actor_id));
        data.insert("created_at".into(), ts.clone());
    }
    data.insert("updated_at".into(), ts);
    Ok(())
}

// ---- project templates: writes -------------------------------------------------------------

/// Create or update a project template.
pub(super) fn before_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    check_name(m, data)?;
    for (k, empty) in [("project", json!({})), ("milestones", json!([])), ("issues", json!([]))] {
        if data.get(k).is_some_and(Json::is_null) {
            data.insert(k.into(), empty);
        }
    }
    let seen = Seen {
        tx,
        access: (!ctx.actor_id.is_empty()).then(|| crate::access::Access::for_user(tx, ctx.actor_id)).transpose().map_err(db(m))?,
        known: before.map(named_ids).unwrap_or_default(),
    };
    let team = merged(data, before, "team_id").and_then(Json::as_str).map(str::to_string);
    if let Some(t) = &team
        && !seen.team(m, t)?
    {
        return fail(m, "team does not exist");
    }
    let rescope = data.contains_key("team_id");
    let project = merged(data, before, "project").cloned().unwrap_or(json!({}));
    let milestones = merged(data, before, "milestones").cloned().unwrap_or(json!([]));
    if rescope || data.contains_key("project") {
        check_project_presets(tx, m, &seen, &project)?;
    }
    let names = check_milestones(m, &milestones)?;
    if rescope || data.contains_key("issues") || data.contains_key("project") || data.contains_key("milestones") {
        let issues = merged(data, before, "issues").cloned().unwrap_or(json!([]));
        check_issues(tx, m, &seen, team.as_deref(), &project, &names, &issues)?;
    }
    if rescope && let Some(b) = before {
        let id = b["id"].as_str().unwrap_or_default();
        let blocked: Option<String> = tx
            .query_row(
                "SELECT key FROM teams WHERE default_project_template_id = ?1 AND (?2 IS NOT NULL AND id != ?2) LIMIT 1",
                params![id, team],
                |r| r.get(0),
            )
            .optional()
            .map_err(db(m))?;
        if let Some(key) = blocked {
            return fail(m, format!("{key} uses this template as its default; pick another default there first"));
        }
    }
    stamp(tx, ctx, m, "project_templates", data, before.is_none())
}

fn check_project_presets(tx: &Transaction<'_>, m: &Mutation, seen: &Seen<'_>, project: &Json) -> Result<(), MutationError> {
    let Some(obj) = project.as_object() else { return fail(m, "project must be an object of project presets") };
    for (k, v) in obj {
        if !PROJECT_PRESETS.contains(&k.as_str()) {
            return fail(m, format!("project preset '{k}' is not supported; use {}", PROJECT_PRESETS.join(", ")));
        }
        if v.is_null() {
            continue;
        }
        let person = |id: &str| -> Result<bool, MutationError> {
            let kind: Option<String> = tx.query_row("SELECT kind FROM users WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(db(m))?;
            Ok(kind.as_deref() == Some("person"))
        };
        let list = |v: &Json| -> Result<Vec<String>, MutationError> {
            match v.as_array() {
                Some(a) if a.iter().all(Json::is_string) => Ok(ids(Some(v))),
                _ => fail(m, format!("project preset {k} must be a list of ids")),
            }
        };
        match k.as_str() {
            "name" | "description" | "icon" | "color" => {
                if !v.is_string() {
                    return fail(m, format!("project preset {k} must be text"));
                }
            }
            "status" => {
                if !v.as_str().is_some_and(|s| schema::PROJECT_STATUSES.contains(&s)) {
                    return fail(m, format!("project status must be one of {}", schema::PROJECT_STATUSES.join(", ")));
                }
            }
            "priority" => {
                if !v.as_i64().is_some_and(|p| (0..=4).contains(&p)) {
                    return fail(m, "priority must be 0-4");
                }
            }
            "lead_id" => {
                if !person(v.as_str().unwrap_or_default())? {
                    return fail(m, "the template's lead must be a workspace member");
                }
            }
            "member_ids" => {
                for id in list(v)? {
                    if !person(&id)? {
                        return fail(m, "the template's members must be workspace members");
                    }
                }
            }
            "team_ids" => {
                for id in list(v)? {
                    if !seen.team(m, &id)? {
                        return fail(m, format!("team '{id}' does not exist"));
                    }
                }
            }
            "label_ids" => {
                for id in list(v)? {
                    let n: i64 = tx.query_row("SELECT COUNT(*) FROM project_labels WHERE id = ?1", [&id], |r| r.get(0)).map_err(db(m))?;
                    if n == 0 {
                        return fail(m, format!("project label '{id}' does not exist"));
                    }
                }
            }
            "initiative_ids" => {
                for id in list(v)? {
                    let n: i64 = tx.query_row("SELECT COUNT(*) FROM initiatives WHERE id = ?1", [&id], |r| r.get(0)).map_err(db(m))?;
                    if n == 0 {
                        return fail(m, format!("initiative '{id}' does not exist"));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The milestones' names, in order (template issues name the one they belong to).
fn check_milestones(m: &Mutation, milestones: &Json) -> Result<Vec<String>, MutationError> {
    let Some(list) = milestones.as_array() else { return fail(m, "milestones must be a list") };
    if list.len() > MAX_MILESTONES {
        return fail(m, format!("a template starts at most {MAX_MILESTONES} milestones"));
    }
    let mut names: Vec<String> = vec![];
    for (i, ms) in list.iter().enumerate() {
        let n = i + 1;
        let Some(obj) = ms.as_object() else { return fail(m, format!("milestone {n} must be an object")) };
        if let Some(k) = obj.keys().find(|k| !["name", "description"].contains(&k.as_str())) {
            return fail(m, format!("milestone {n}: '{k}' is not supported; use name, description"));
        }
        let Some(name) = obj.get("name").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()) else { return fail(m, format!("milestone {n} needs a name")) };
        if obj.get("description").is_some_and(|d| !d.is_string() && !d.is_null()) {
            return fail(m, format!("milestone {n}: description must be text"));
        }
        if names.iter().any(|x| x.eq_ignore_ascii_case(name)) {
            return fail(m, format!("two milestones are named \"{name}\""));
        }
        names.push(name.to_string());
    }
    Ok(names)
}

/// The team a template issue is filed in: its own, the template's, or the first team the
/// template gives the project. `None`: the project's lead team, decided when it is applied.
fn issue_team(entry: &Map<String, Json>, team: Option<&str>, project: &Json) -> Option<String> {
    entry
        .get("team_id")
        .and_then(Json::as_str)
        .map(str::to_string)
        .or(team.map(str::to_string))
        .or_else(|| ids(project.get("team_ids")).into_iter().next())
}

fn check_issues(tx: &Transaction<'_>, m: &Mutation, seen: &Seen<'_>, team: Option<&str>, project: &Json, milestones: &[String], issues: &Json) -> Result<(), MutationError> {
    let Some(list) = issues.as_array() else { return fail(m, "issues must be a list") };
    if list.len() > MAX_ISSUES {
        return fail(m, format!("a template starts at most {MAX_ISSUES} issues"));
    }
    for (i, entry) in list.iter().enumerate() {
        let n = i + 1;
        let Some(obj) = entry.as_object() else { return fail(m, format!("issue {n} must be an object")) };
        if let Some(k) = obj.keys().find(|k| !ISSUE_KEYS.contains(&k.as_str())) {
            return fail(m, format!("issue {n}: '{k}' is not supported; use {}", ISSUE_KEYS.join(", ")));
        }
        if let Some(t) = obj.get("team_id").filter(|t| !t.is_null()) {
            let Some(t) = t.as_str() else { return fail(m, format!("issue {n}: team_id must be a team id")) };
            if !seen.team(m, t)? {
                return fail(m, format!("issue {n}: team does not exist"));
            }
            if team.is_some_and(|tt| tt != t) {
                return fail(m, format!("issue {n}: a team template files its issues in its own team"));
            }
        }
        let filed_in = issue_team(obj, team, project);
        let title = obj.get("title").and_then(Json::as_str).map(str::trim).unwrap_or_default();
        match obj.get("template_id") {
            None | Some(Json::Null) => {
                if title.is_empty() {
                    return fail(m, format!("issue {n} needs a title or an issue template"));
                }
            }
            Some(Json::String(id)) => {
                let Some(t) = seen.issue_template(m, id)? else { return fail(m, format!("issue {n}: issue template does not exist")) };
                if t["kind"] == "form" {
                    return fail(m, format!("issue {n}: a form template needs someone to fill it in; pick a standard template"));
                }
                if let Some(tt) = t["team_id"].as_str()
                    && filed_in.as_deref() != Some(tt)
                {
                    return fail(m, format!("issue {n}: that issue template belongs to another team"));
                }
            }
            Some(_) => return fail(m, format!("issue {n}: template_id must be an issue template id")),
        }
        if obj.get("description").is_some_and(|d| !d.is_string() && !d.is_null()) {
            return fail(m, format!("issue {n}: description must be text"));
        }
        if let Some(ms) = obj.get("milestone").filter(|v| !v.is_null()) {
            let ok = ms.as_str().is_some_and(|s| milestones.iter().any(|x| x.eq_ignore_ascii_case(s.trim())));
            if !ok {
                return fail(m, format!("issue {n}: milestone must name one of the template's milestones"));
            }
        }
        if let Some(f) = obj.get("fields").filter(|f| !f.is_null()) {
            if let Some(k) = f.as_object().and_then(|o| o.keys().find(|k| ["project_id", "milestone_id"].contains(&k.as_str()))) {
                return fail(m, format!("issue {n}: '{k}' comes from the project the template makes; use milestone for a template milestone"));
            }
            super::templates::check_presets(tx, m, filed_in.as_deref(), f, &format!("issue {n}"))?;
        }
        if let Some(c) = obj.get("children").filter(|c| !c.is_null()) {
            super::templates::check_children(tx, m, filed_in.as_deref(), c)?;
        }
    }
    Ok(())
}

/// `teams.default_project_template_id`: a workspace project template or one of the team's own.
pub(super) fn check_team_default(tx: &Transaction<'_>, m: &Mutation, team_id: &str, data: &Map<String, Json>) -> Result<(), MutationError> {
    let Some(id) = str_field(data, "default_project_template_id") else { return Ok(()) };
    let team: Option<Option<String>> = tx.query_row("SELECT team_id FROM project_templates WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(db(m))?;
    match team {
        None => fail(m, "project template does not exist"),
        Some(Some(t)) if t != team_id => fail(m, "a team's default project template must be a workspace template or one of its own"),
        _ => Ok(()),
    }
}

// ---- page templates ------------------------------------------------------------------------

pub(super) fn before_document_template(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    check_name(m, data)?;
    if data.get("title").and_then(Json::as_str).is_some_and(|t| t.chars().count() > 255) {
        return fail(m, "a page title is at most 255 characters");
    }
    if data.get("body").is_some_and(Json::is_null) {
        data.insert("body".into(), json!(""));
    }
    if let Some(t) = str_field(data, "team_id")
        && !team_exists(tx, m, t)?
    {
        return fail(m, "team does not exist");
    }
    stamp(tx, ctx, m, "document_templates", data, before.is_none())
}

// ---- applying a project template -----------------------------------------------------------

/// A project create naming `template_id`: the template must be one the writer sees and usable
/// for this project; every field the mutation leaves out takes the template's preset.
pub(super) fn before_project_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let id = match data.get("template_id") {
        None | Some(Json::Null) => return Ok(()),
        Some(Json::String(id)) => id.clone(),
        Some(_) => return fail(m, "template_id must be a project template id"),
    };
    let Some(t) = read_row(tx, &PROJECT_TEMPLATES, &id).map_err(db(m))? else { return fail(m, "project template does not exist") };
    let access = (!ctx.actor_id.is_empty()).then(|| crate::access::Access::for_user(tx, ctx.actor_id)).transpose().map_err(db(m))?;
    if let Some(a) = &access
        && !a.sees_row(tx, "project_templates", &t).map_err(db(m))?
    {
        return fail(m, "project template does not exist");
    }
    let preset = t["project"].as_object().cloned().unwrap_or_default();
    let alive_person = |id: &str| -> bool {
        tx.query_row("SELECT kind = 'person' AND active = 1 FROM users WHERE id = ?1", [id], |r| r.get::<_, bool>(0)).optional().ok().flatten().unwrap_or(false)
    };
    let sees_team = |team: &str| -> bool {
        let live: bool = tx.query_row("SELECT deleted_at IS NULL FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional().ok().flatten().unwrap_or(false);
        live && access.as_ref().is_none_or(|a| a.sees(&crate::access::Scope::TeamRow(team.to_string())))
    };
    for (k, v) in &preset {
        if data.contains_key(k) || v.is_null() || k == "name" || k == "initiative_ids" {
            continue;
        }
        // Rows deleted since the template was saved are left out rather than failing the create.
        let value = match k.as_str() {
            "lead_id" => v.as_str().filter(|id| alive_person(id)).map(|id| json!(id)),
            "member_ids" => Some(json!(ids(Some(v)).into_iter().filter(|id| alive_person(id)).collect::<Vec<_>>())),
            "team_ids" => Some(json!(ids(Some(v)).into_iter().filter(|id| sees_team(id)).collect::<Vec<_>>())),
            "label_ids" => Some(json!(
                ids(Some(v))
                    .into_iter()
                    .filter(|id| tx.query_row("SELECT COUNT(*) FROM project_labels WHERE id = ?1", [id], |r| r.get::<_, i64>(0)).unwrap_or(0) > 0)
                    .collect::<Vec<_>>()
            )),
            _ => Some(v.clone()),
        };
        if let Some(value) = value {
            data.insert(k.clone(), value);
        }
    }
    if let Some(team) = t["team_id"].as_str() {
        let mut teams = ids(data.get("team_ids"));
        if !teams.iter().any(|x| x == team) {
            if preset.contains_key("team_ids") || !data.contains_key("team_ids") || teams.is_empty() {
                teams.insert(0, team.to_string());
                data.insert("team_ids".into(), json!(teams));
            } else {
                return fail(m, "that project template belongs to another team; add its team to the project or pick another template");
            }
        }
    }
    Ok(())
}

/// `projects.template_id` is set when the project is made.
pub(super) fn check_project_update(m: &Mutation, before: &Json, data: &Map<String, Json>) -> Result<(), MutationError> {
    if data.get("template_id").is_some_and(|v| *v != before["template_id"]) {
        return fail(m, "a project's template is set when it is created and cannot change");
    }
    Ok(())
}

/// Text with every `{{placeholder}}` removed (as `Placeholders.strip` does in the apps).
pub fn strip_placeholders(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find("{{") {
        let after = &rest[open + 2..];
        match after.find("}}") {
            Some(close) if !after[..close].contains('\n') && !after[..close].contains("{{") => {
                out.push_str(&rest[..open]);
                rest = &after[close + 2..];
            }
            _ => {
                out.push_str(&rest[..open + 2]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_string()
}

/// After a project made from a template is inserted: its milestones, initiative links, issues
/// and sub-issues, each an ordinary create through `apply` (the writer's access, team rules,
/// estimates and labels are checked as for any write), in the creating transaction.
pub(super) fn after_create(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity) -> Result<(), MutationError> {
    if entity.name != "projects" {
        return Ok(());
    }
    let Some(project) = read_row(tx, &schema::PROJECTS, &m.id).map_err(db(m))? else { return Ok(()) };
    let Some(template_id) = project["template_id"].as_str() else { return Ok(()) };
    let Some(t) = read_row(tx, &PROJECT_TEMPLATES, template_id).map_err(db(m))? else { return Ok(()) };
    let create = |tx: &Transaction<'_>, ctx: &mut Ctx<'_>, entity: &str, data: Json| -> Result<String, MutationError> {
        let id = uuid::Uuid::new_v4().to_string();
        let mutation = Mutation { mutation_id: m.mutation_id.clone(), entity: entity.into(), id: id.clone(), kind: "create".into(), data: data.as_object().cloned().unwrap_or_default() };
        super::apply(tx, ctx, &mutation)?;
        Ok(id)
    };

    let mut milestones: Vec<(String, String)> = vec![];
    for (i, ms) in t["milestones"].as_array().into_iter().flatten().enumerate() {
        let name = ms["name"].as_str().unwrap_or_default().trim().to_string();
        let mut data = json!({"project_id": m.id, "name": name, "sort_order": i as f64});
        if let Some(d) = ms["description"].as_str().filter(|d| !d.is_empty()) {
            data["description"] = json!(d);
        }
        let id = create(tx, ctx, "milestones", data)?;
        milestones.push((name.to_lowercase(), id));
    }

    for initiative in ids(t["project"].get("initiative_ids")) {
        let n: i64 = tx.query_row("SELECT COUNT(*) FROM initiatives WHERE id = ?1", [&initiative], |r| r.get(0)).map_err(db(m))?;
        if n > 0 {
            create(tx, ctx, "initiative_projects", json!({"initiative_id": initiative, "project_id": m.id}))?;
        }
    }

    let lead_team = project["lead_team_id"].as_str().map(str::to_string).or_else(|| ids(project.get("team_ids")).into_iter().next());
    // Issues go only to teams the writer can see: a preset team dropped from the project
    // because they can't see it (`before_project_create`) is never filed into; the project's
    // lead team takes those issues instead.
    let access = (!ctx.actor_id.is_empty()).then(|| crate::access::Access::for_user(tx, ctx.actor_id)).transpose().map_err(db(m))?;
    let usable = |team: &str| -> bool {
        let live: bool = tx.query_row("SELECT deleted_at IS NULL FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional().ok().flatten().unwrap_or(false);
        live && access.as_ref().is_none_or(|a| a.sees(&crate::access::Scope::TeamRow(team.to_string())))
    };
    let mut order = tx.query_row("SELECT COALESCE(MAX(sort_order), 0) FROM issues", [], |r| r.get::<_, f64>(0)).map_err(db(m))?;
    for entry in t["issues"].as_array().into_iter().flatten() {
        let obj = entry.as_object().cloned().unwrap_or_default();
        // An issue that names its own team the writer can't see is left out, like rows deleted
        // since the template was saved; one that only follows the template is filed in the
        // project's lead team instead.
        if obj.get("team_id").and_then(Json::as_str).is_some_and(|team| !usable(team)) {
            continue;
        }
        let Some(team) = issue_team(&obj, t["team_id"].as_str(), &t["project"]).filter(|team| usable(team)).or_else(|| lead_team.clone().filter(|team| usable(team))) else {
            return fail(m, "a project made from this template needs a team for its issues; pick one");
        };
        let issue_template = obj.get("template_id").and_then(Json::as_str).and_then(|id| read_row(tx, &schema::TEMPLATES, id).ok().flatten());
        let issue_template = issue_template.filter(|it| it["team_id"].as_str().is_none_or(|tt| tt == team));
        let mut title = obj.get("title").and_then(Json::as_str).map(str::trim).unwrap_or_default().to_string();
        let mut description = obj.get("description").and_then(Json::as_str).unwrap_or_default().to_string();
        let mut presets = Map::new();
        let mut children: Vec<Json> = vec![];
        if let Some(it) = &issue_template {
            if title.is_empty() {
                title = strip_placeholders(it["title"].as_str().unwrap_or_default());
                if title.is_empty() {
                    title = it["name"].as_str().unwrap_or_default().to_string();
                }
            }
            if description.is_empty() {
                description = strip_placeholders(it["body"].as_str().unwrap_or_default());
            }
            presets.extend(it["fields"].as_object().cloned().unwrap_or_default());
            children.extend(it["children"].as_array().cloned().unwrap_or_default());
        }
        if title.is_empty() {
            continue; // its issue template was deleted and it had no title of its own
        }
        presets.extend(obj.get("fields").and_then(Json::as_object).cloned().unwrap_or_default());
        children.extend(obj.get("children").and_then(Json::as_array).cloned().unwrap_or_default());
        let milestone = obj.get("milestone").and_then(Json::as_str).and_then(|n| milestones.iter().find(|(x, _)| *x == n.trim().to_lowercase())).map(|(_, id)| id.clone());
        order += 1.0;
        let mut data = issue_data(tx, m, &team, &presets);
        data.insert("title".into(), json!(title));
        data.insert("description".into(), json!(description));
        data.insert("project_id".into(), json!(m.id));
        data.insert("sort_order".into(), json!(order));
        if let Some(ms) = &milestone {
            data.insert("milestone_id".into(), json!(ms));
        }
        if let Some(it) = &issue_template {
            data.insert("template_id".into(), it["id"].clone());
        }
        let parent = create(tx, ctx, "issues", Json::Object(data))?;
        for (j, child) in children.iter().enumerate() {
            let Some(ct) = child["title"].as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
            let mut data = issue_data(tx, m, &team, child["fields"].as_object().unwrap_or(&Map::new()));
            data.insert("title".into(), json!(ct));
            data.insert("description".into(), json!(child["description"].as_str().unwrap_or_default()));
            data.insert("parent_id".into(), json!(parent));
            data.insert("project_id".into(), json!(m.id));
            data.insert("sort_order".into(), json!(order - (j as f64 + 1.0) * 0.001));
            if let Some(ms) = &milestone {
                data.insert("milestone_id".into(), json!(ms));
            }
            if let Some(it) = &issue_template {
                data.insert("template_id".into(), it["id"].clone());
            }
            create(tx, ctx, "issues", Json::Object(data))?;
        }
    }
    Ok(())
}

/// A new issue's fields from template presets, keeping only values still valid in `team`
/// (a status or cycle of the team, labels usable there, an estimate on its scale).
fn issue_data(tx: &Transaction<'_>, m: &Mutation, team: &str, presets: &Map<String, Json>) -> Map<String, Json> {
    let mut data = Map::new();
    data.insert("team_id".into(), json!(team));
    for (k, v) in presets {
        if v.is_null() {
            continue;
        }
        let keep = match k.as_str() {
            "state_id" => super::state_type(tx, v.as_str().unwrap_or_default()).ok().flatten().is_some_and(|(t, _)| t == team),
            "priority" | "due_date" => true,
            "assignee_id" => tx
                .query_row("SELECT kind = 'person' FROM users WHERE id = ?1", [v.as_str().unwrap_or_default()], |r| r.get::<_, bool>(0))
                .optional()
                .ok()
                .flatten()
                .unwrap_or(false),
            // An issue template's agent (ISS-47), while it can still be delegated issues there.
            "delegate_id" => crate::agent_apps::agent(tx, v.as_str().unwrap_or_default())
                .ok()
                .flatten()
                .is_some_and(|a| a.assignable && crate::agent_apps::reaches(tx, &a, team).unwrap_or(false)),
            "cycle_id" => tx
                .query_row("SELECT team_id = ?2 AND completed_at IS NULL AND archived_at IS NULL FROM cycles WHERE id = ?1", params![v.as_str().unwrap_or_default(), team], |r| r.get::<_, bool>(0))
                .optional()
                .ok()
                .flatten()
                .unwrap_or(false),
            "estimate" => {
                let mut one = Map::new();
                one.insert("estimate".into(), v.clone());
                super::workflow::check_estimate(tx, m, team, &one).is_ok()
            }
            "label_ids" => {
                let usable: Vec<String> = ids(Some(v))
                    .into_iter()
                    .filter(|id| {
                        tx.query_row("SELECT is_group = 0 AND (team_id IS NULL OR team_id = ?2) FROM labels WHERE id = ?1", params![id, team], |r| r.get::<_, bool>(0))
                            .optional()
                            .ok()
                            .flatten()
                            .unwrap_or(false)
                    })
                    .collect();
                data.insert("label_ids".into(), json!(usable));
                false
            }
            _ => false, // project_id and milestone_id come from the new project
        };
        if keep {
            data.insert(k.clone(), v.clone());
        }
    }
    data
}

/// Demo rows (`seed.rs`): a team project template with milestones, issues (one reusing the
/// team's bug report issue template, one with a sub-issue) and a page template.
pub fn demo(store: &crate::Store, admin: &str, team: &str, lead: &str) -> anyhow::Result<()> {
    let bug: Option<String> = store.with_conn(|c| c.query_row("SELECT id FROM templates WHERE name = 'Bug report' AND team_id = ?1", [team], |r| r.get(0)).optional())?;
    let mut issues = vec![
        json!({"title": "Write the launch plan", "milestone": "Plan", "fields": {"priority": 2},
               "children": [{"title": "List the channels"}, {"title": "Draft the announcement"}]}),
        json!({"title": "Release checklist", "milestone": "Ship", "description": "Version bump, notes, a smoke test on every platform."}),
    ];
    if let Some(bug) = bug {
        issues.push(json!({"template_id": bug, "title": "Bug bash findings", "milestone": "Ship"}));
    }
    let m = |entity: &str, data: Json| Mutation { mutation_id: None, entity: entity.into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data: data.as_object().cloned().unwrap_or_default() };
    store
        .mutate(admin, None, &[
            m("project_templates", json!({
                "name": "Feature launch", "description": "Plan, build and ship a feature", "team_id": team,
                "project": {"name": "Launch: ", "description": "## Goal\nWhat ships, for whom, and how we know it worked.\n\n## Scope\n- In:\n- Out:",
                            "status": "planned", "priority": 2, "lead_id": lead, "member_ids": [lead], "team_ids": [team]},
                "milestones": [{"name": "Plan"}, {"name": "Build"}, {"name": "Ship", "description": "Released to everyone"}],
                "issues": issues
            })),
            m("project_templates", json!({
                "name": "Quarterly OKR", "description": "Any team's goal for the quarter",
                "project": {"status": "backlog", "description": "## Objective\n\n## Key results\n1.\n2.\n3."},
                "milestones": [{"name": "Mid-quarter check-in"}, {"name": "Quarter review"}]
            })),
            m("document_templates", json!({
                "name": "Meeting notes", "description": "Agenda, notes and decisions", "title": "Meeting notes", "icon": "📝",
                "body": "## Attendees\n\n## Agenda\n1.\n\n## Decisions\n\n## Action items\n- [ ] "
            })),
            m("document_templates", json!({
                "name": "Spec", "description": "A one-page product spec", "team_id": team, "title": "Spec: ",
                "body": "## Problem\n\n## Proposal\n\n## Out of scope\n\n## Open questions"
            })),
        ])
        .map_err(|e| anyhow::anyhow!(e.message))?;
    Ok(())
}
