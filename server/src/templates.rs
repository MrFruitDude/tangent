//! Issue templates (ISS-44 to ISS-49) and where issues came from (ISS-50). A store child module,
//! hooked from the `before_create` / `before_update` arms in `store.rs`.
//!
//! A template is workspace-wide (`team_id` null) or one team's. It presets issue fields
//! (`fields`), a title and a body with placeholder text, sub-issues (`children`) and, for a form
//! template, the inputs of an intake form (`form`). Clients apply a template in the composer and
//! send the resulting issue (and its sub-issues) as ordinary creates, naming the template in
//! `issues.template_id`; the server checks that the template may be used there.
//!
//! Scope rules: a workspace template works in any team, so it may not preset anything that
//! belongs to one team (a status, a cycle, an estimate on a team's scale, a team label). A team
//! template may, and only with that team's values. A sub-team inherits the templates of every
//! team above it (`subteams.rs`): it files issues from them, may make one its default, and its
//! own templates may preset (and offer in a form) the labels of those teams.
//!
//! A template may preset the agent its issues are delegated to (`delegate_id`, ISS-47): an
//! installed agent that can be delegated issues and works in the template's team (a workspace
//! template: in every team).
//!
//! `issues.source` records how an issue came in. A person's client may claim `app`, `link` or
//! `form`; the server sets `inbound`, `email` and `github` for its integration actors, and
//! `api` and `mcp` for the GraphQL API and MCP.

use super::{Ctx, Mutation, MutationError, fail, friendly_db_error, read_row, record, str_field};
use crate::schema::{self, CLIENT_ISSUE_SOURCES, FORM_INPUT_TYPES, ISSUE_SOURCES, TEMPLATE_KINDS};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: friendly_db_error(&e) }
}

/// Preset keys a template's `fields` (and each child's) may hold.
/// `delegate_id` is the agent the issue is delegated to (agent_apps/, ISS-47).
pub const PRESET_KEYS: &[&str] = &["state_id", "priority", "assignee_id", "delegate_id", "label_ids", "project_id", "milestone_id", "cycle_id", "estimate", "due_date"];
/// Issue fields a form input may fill (`form[].maps_to`).
pub const FORM_TARGETS: &[&str] = &["title", "description", "priority", "label_ids", "due_date", "estimate", "customer"];
const MAX_CHILDREN: usize = 50;
const MAX_INPUTS: usize = 50;

/// The value after this write: the one sent, else the stored one.
fn merged<'a>(data: &'a Map<String, Json>, before: Option<&'a Json>, key: &str) -> Option<&'a Json> {
    match data.get(key) {
        Some(v) => Some(v),
        None => before.and_then(|b| b.get(key)),
    }
}

/// Create or update a template.
pub(super) fn before_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, before: Option<&Json>) -> Result<(), MutationError> {
    if let Some(name) = data.get("name") {
        let ok = name.as_str().is_some_and(|n| !n.trim().is_empty() && n.chars().count() <= 80);
        if !ok {
            return fail(m, "a template needs a name of at most 80 characters");
        }
    }
    if data.get("title").and_then(Json::as_str).is_some_and(|t| t.chars().count() > 255) {
        return fail(m, "a template title is at most 255 characters");
    }
    if data.get("body").is_some_and(Json::is_null) {
        data.insert("body".into(), json!(""));
    }
    for (k, empty) in [("fields", json!({})), ("children", json!([])), ("form", json!([]))] {
        if data.get(k).is_some_and(Json::is_null) {
            data.insert(k.into(), empty);
        }
    }
    match data.get("kind") {
        Some(Json::Null) => return fail(m, "field 'kind' cannot be cleared"),
        Some(Json::String(k)) if !TEMPLATE_KINDS.contains(&k.as_str()) => return fail(m, format!("template kind must be one of {}", TEMPLATE_KINDS.join(", "))),
        _ => {}
    }
    if before.is_none() && !data.contains_key("kind") {
        data.insert("kind".into(), json!("standard"));
    }
    let team = merged(data, before, "team_id").and_then(Json::as_str).map(str::to_string);
    if let Some(t) = &team {
        let exists: i64 = tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1", [t], |r| r.get(0)).map_err(db(m))?;
        if exists == 0 {
            return fail(m, "team does not exist");
        }
    }
    // Presets are checked whenever they or the scope change: moving a template to the workspace
    // must not keep a team's status.
    let rescope = data.contains_key("team_id");
    if let Some(b) = before {
        clear_stale_agents(tx, data, b, rescope).map_err(db(m))?;
    }
    if rescope || data.contains_key("fields") {
        let fields = merged(data, before, "fields").cloned().unwrap_or(json!({}));
        check_presets(tx, m, team.as_deref(), &fields, "template")?;
    }
    if rescope || data.contains_key("children") {
        let children = merged(data, before, "children").cloned().unwrap_or(json!([]));
        check_children(tx, m, team.as_deref(), &children)?;
    }
    let kind = merged(data, before, "kind").and_then(Json::as_str).unwrap_or("standard").to_string();
    if rescope || data.contains_key("form") || data.contains_key("kind") {
        let form = merged(data, before, "form").cloned().unwrap_or(json!([]));
        check_form(tx, m, team.as_deref(), &kind, &form)?;
    }
    if rescope && let Some(b) = before {
        // A team uses it as a default: it must stay usable there.
        let id = b["id"].as_str().unwrap_or_default();
        let blocked: Option<String> = tx
            .query_row(
                "SELECT key FROM teams WHERE (default_template_id = ?1 OR nonmember_template_id = ?1) AND (?2 IS NOT NULL AND id != ?2) LIMIT 1",
                params![id, team],
                |r| r.get(0),
            )
            .optional()
            .map_err(db(m))?;
        if let Some(key) = blocked {
            return fail(m, format!("{key} uses this template as its default; pick another default there first"));
        }
    }
    let ts = json!(ctx.ts);
    if before.is_none() {
        if !data.contains_key("sort_order") {
            let max: f64 = tx.query_row("SELECT COALESCE(MAX(sort_order), 0) FROM templates", [], |r| r.get(0)).map_err(db(m))?;
            data.insert("sort_order".into(), json!(max + 1.0));
        }
        data.insert("creator_id".into(), json!(ctx.actor_id));
        data.insert("created_at".into(), ts.clone());
    }
    data.insert("updated_at".into(), ts);
    Ok(())
}

/// Why agent `id` can't be a preset of a template in `team` (`None`: a workspace template), or
/// `None` when it can: installed, able to be delegated issues, and working in every team the
/// template can be used in.
fn agent_problem(c: &Connection, id: &str, team: Option<&str>, what: &str) -> rusqlite::Result<Option<String>> {
    let Some(agent) = crate::agent_apps::agent(c, id)? else { return Ok(Some(format!("{what} agent must be an installed agent"))) };
    if !agent.assignable {
        return Ok(Some(format!("{} can't be delegated issues: it was installed to be mentioned only", agent.name)));
    }
    Ok(match team {
        None if agent.teams.is_some() => Some(format!("a workspace template works in every team, so it needs an agent that works in every team; {} works in some only", agent.name)),
        Some(t) if !crate::agent_apps::reaches(c, &agent, t)? => Some(format!("{} can't work in the template's team; an admin can add the team to the agent's reach", agent.name)),
        _ => None,
    })
}

/// An agent already saved on the template (on it or a sub-issue) that has since been
/// uninstalled, made mention-only or lost the template's team is cleared when the template is
/// saved, instead of refusing every other preset change until someone picks "No agent". An
/// agent newly picked in the same save is still checked (`check_presets`).
fn clear_stale_agents(c: &Connection, data: &mut Map<String, Json>, before: &Json, rescope: bool) -> rusqlite::Result<()> {
    let old_team = before["team_id"].as_str();
    let mut stale: Vec<String> = vec![];
    let saved = std::iter::once(&before["fields"]).chain(before["children"].as_array().into_iter().flatten().map(|c| &c["fields"]));
    for d in saved.filter_map(|f| f["delegate_id"].as_str()) {
        if !stale.iter().any(|s| s == d) && agent_problem(c, d, old_team, "template")?.is_some() {
            stale.push(d.to_string());
        }
    }
    if stale.is_empty() {
        return Ok(());
    }
    let clear = |f: &mut Json| {
        if let Some(o) = f.as_object_mut()
            && o.get("delegate_id").and_then(Json::as_str).is_some_and(|d| stale.iter().any(|s| s == d))
        {
            o.remove("delegate_id");
        }
    };
    if data.contains_key("fields") || rescope {
        let mut fields = data.get("fields").cloned().unwrap_or_else(|| before["fields"].clone());
        clear(&mut fields);
        data.insert("fields".into(), fields);
    }
    if data.contains_key("children") || rescope {
        let mut children = data.get("children").cloned().unwrap_or_else(|| before["children"].clone());
        for child in children.as_array_mut().into_iter().flatten() {
            if let Some(f) = child.get_mut("fields") {
                clear(f);
            }
        }
        data.insert("children".into(), children);
    }
    Ok(())
}

/// One set of presets (a template's `fields` or a child's). `team`: the template's team, or
/// `None` for a workspace template.
pub(super) fn check_presets(tx: &Transaction<'_>, m: &Mutation, team: Option<&str>, fields: &Json, what: &str) -> Result<(), MutationError> {
    let Some(obj) = fields.as_object() else { return fail(m, format!("{what} fields must be an object of issue presets")) };
    let team_only = |field: &str| -> Result<(), MutationError> {
        if team.is_none() {
            return fail(m, format!("a workspace template works in every team, so it cannot preset {field}; make it a team template"));
        }
        Ok(())
    };
    for (k, v) in obj {
        if !PRESET_KEYS.contains(&k.as_str()) {
            return fail(m, format!("{what} preset '{k}' is not supported; use {}", PRESET_KEYS.join(", ")));
        }
        if v.is_null() {
            continue;
        }
        match k.as_str() {
            "state_id" => {
                team_only("a status")?;
                let id = v.as_str().unwrap_or_default();
                match super::state_type(tx, id).map_err(db(m))? {
                    Some((t, _)) if Some(t.as_str()) == team => {}
                    _ => return fail(m, format!("{what} status must be a status of the template's team")),
                }
            }
            "priority" => {
                if !v.as_i64().is_some_and(|p| (0..=4).contains(&p)) {
                    return fail(m, "priority must be 0-4");
                }
            }
            "assignee_id" => {
                let id = v.as_str().unwrap_or_default();
                let person: Option<String> = tx.query_row("SELECT kind FROM users WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(db(m))?;
                if person.as_deref() != Some("person") {
                    return fail(m, format!("{what} assignee must be a workspace member"));
                }
                if let Some(t) = team
                    && crate::access::team_is_private(tx, t).map_err(db(m))?
                    && !crate::access::is_team_member(tx, t, id).map_err(db(m))?
                {
                    return fail(m, "issues in a private team can only be assigned to its members");
                }
            }
            "delegate_id" => {
                if let Some(why) = agent_problem(tx, v.as_str().unwrap_or_default(), team, what).map_err(db(m))? {
                    return fail(m, why);
                }
            }
            "label_ids" => {
                let Some(ids) = v.as_array().filter(|a| a.iter().all(Json::is_string)) else { return fail(m, format!("{what} label_ids must be a list of label ids")) };
                for id in ids.iter().filter_map(Json::as_str) {
                    let row: Option<(Option<String>, bool)> =
                        tx.query_row("SELECT team_id, is_group FROM labels WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db(m))?;
                    match row {
                        None => return fail(m, format!("label '{id}' does not exist")),
                        Some((_, true)) => return fail(m, "a label group cannot be applied; pick one of its labels"),
                        Some((Some(_), _)) if team.is_none() => {
                            return fail(m, "a workspace template can only preset workspace labels; make it a team template to use team labels");
                        }
                        Some((Some(t), _)) if Some(t.as_str()) != team && !team.is_some_and(|tt| crate::subteams::is_self_or_ancestor(tx, &t, tt).unwrap_or(false)) => {
                            return fail(m, "a label of another team cannot be preset");
                        }
                        _ => {}
                    }
                }
            }
            "project_id" => {
                let id = v.as_str().unwrap_or_default();
                let live: Option<Option<String>> = tx.query_row("SELECT deleted_at FROM projects WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(db(m))?;
                if !matches!(live, Some(None)) {
                    return fail(m, "project does not exist");
                }
            }
            "milestone_id" => {
                let id = v.as_str().unwrap_or_default();
                let project: Option<String> = tx.query_row("SELECT project_id FROM milestones WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(db(m))?;
                let Some(project) = project else { return fail(m, "milestone does not exist") };
                if obj.get("project_id").and_then(Json::as_str) != Some(project.as_str()) {
                    return fail(m, "a milestone preset needs its project preset too");
                }
            }
            "cycle_id" => {
                team_only("a cycle")?;
                let id = v.as_str().unwrap_or_default();
                let row: Option<(String, Option<String>)> =
                    tx.query_row("SELECT team_id, completed_at FROM cycles WHERE id = ?1 AND archived_at IS NULL", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(db(m))?;
                match row {
                    Some((t, None)) if Some(t.as_str()) == team => {}
                    Some((_, Some(_))) => return fail(m, "cycle is already completed"),
                    _ => return fail(m, "cycle belongs to another team"),
                }
            }
            "estimate" => {
                team_only("an estimate")?;
                let mut one = Map::new();
                one.insert("estimate".into(), v.clone());
                super::workflow::check_estimate(tx, m, team.unwrap_or_default(), &one)?;
            }
            "due_date" => {
                let mut one = Map::new();
                one.insert("due_date".into(), v.clone());
                super::workflow::check_due_date(m, &one)?;
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn check_children(tx: &Transaction<'_>, m: &Mutation, team: Option<&str>, children: &Json) -> Result<(), MutationError> {
    let Some(list) = children.as_array() else { return fail(m, "children must be a list of sub-issues") };
    if list.len() > MAX_CHILDREN {
        return fail(m, format!("a template creates at most {MAX_CHILDREN} sub-issues"));
    }
    for (i, c) in list.iter().enumerate() {
        let n = i + 1;
        let Some(obj) = c.as_object() else { return fail(m, format!("sub-issue {n} must be an object")) };
        if let Some(k) = obj.keys().find(|k| !["title", "description", "fields"].contains(&k.as_str())) {
            return fail(m, format!("sub-issue {n}: '{k}' is not supported; use title, description, fields"));
        }
        if !obj.get("title").and_then(Json::as_str).is_some_and(|t| !t.trim().is_empty()) {
            return fail(m, format!("sub-issue {n} needs a title"));
        }
        if obj.get("description").is_some_and(|d| !d.is_string() && !d.is_null()) {
            return fail(m, format!("sub-issue {n}: description must be text"));
        }
        if let Some(f) = obj.get("fields").filter(|f| !f.is_null()) {
            check_presets(tx, m, team, f, &format!("sub-issue {n}"))?;
        }
    }
    Ok(())
}

/// A form template's inputs: `{id, label, type, required, options, maps_to, help}`.
fn check_form(tx: &Transaction<'_>, m: &Mutation, team: Option<&str>, kind: &str, form: &Json) -> Result<(), MutationError> {
    let Some(inputs) = form.as_array() else { return fail(m, "form must be a list of inputs") };
    if kind != "form" {
        if !inputs.is_empty() {
            return fail(m, "only a form template has form inputs; set kind to \"form\"");
        }
        return Ok(());
    }
    if inputs.len() > MAX_INPUTS {
        return fail(m, format!("a form has at most {MAX_INPUTS} inputs"));
    }
    let mut ids: Vec<&str> = vec![];
    let mut targets: Vec<&str> = vec![];
    for (i, input) in inputs.iter().enumerate() {
        let n = i + 1;
        let Some(obj) = input.as_object() else { return fail(m, format!("form input {n} must be an object")) };
        if let Some(k) = obj.keys().find(|k| !["id", "label", "type", "required", "options", "maps_to", "help"].contains(&k.as_str())) {
            return fail(m, format!("form input {n}: '{k}' is not supported"));
        }
        let id = obj.get("id").and_then(Json::as_str).unwrap_or_default();
        if id.is_empty() || id.len() > 40 || ids.contains(&id) {
            return fail(m, format!("form input {n} needs a unique id of at most 40 characters"));
        }
        ids.push(id);
        if !obj.get("label").and_then(Json::as_str).is_some_and(|l| !l.trim().is_empty()) {
            return fail(m, format!("form input {n} needs a label"));
        }
        let ty = obj.get("type").and_then(Json::as_str).unwrap_or_default();
        if !FORM_INPUT_TYPES.contains(&ty) {
            return fail(m, format!("form input {n}: type must be one of {}", FORM_INPUT_TYPES.join(", ")));
        }
        let required = match obj.get("required") {
            None | Some(Json::Null) => false,
            Some(Json::Bool(b)) => *b,
            Some(_) => return fail(m, format!("form input {n}: required must be true or false")),
        };
        let options: Vec<&str> = match obj.get("options") {
            None | Some(Json::Null) => vec![],
            Some(Json::Array(a)) if a.iter().all(|o| o.as_str().is_some_and(|s| !s.trim().is_empty())) => a.iter().filter_map(Json::as_str).collect(),
            Some(_) => return fail(m, format!("form input {n}: options must be a list of names")),
        };
        let choice = ty == "dropdown" || ty == "checkboxes";
        if choice && options.is_empty() {
            return fail(m, format!("form input {n}: a {ty} needs options"));
        }
        if !choice && !options.is_empty() {
            return fail(m, format!("form input {n}: only dropdowns and checkboxes have options"));
        }
        let target = obj.get("maps_to").and_then(Json::as_str);
        if ty == "instructions" && (required || target.is_some()) {
            return fail(m, format!("form input {n}: instructions are text for the filer, never required or mapped"));
        }
        let Some(target) = target else { continue };
        if !FORM_TARGETS.contains(&target) {
            return fail(m, format!("form input {n}: maps_to must be one of {}", FORM_TARGETS.join(", ")));
        }
        if targets.contains(&target) {
            return fail(m, format!("form input {n}: another input already fills {target}"));
        }
        targets.push(target);
        let fits = match target {
            "title" => ty == "text",
            "description" => ty == "text" || ty == "textarea",
            "priority" => ty == "dropdown" && options.iter().all(|o| priority_of(o).is_some()),
            "label_ids" => choice,
            "due_date" => ty == "date",
            "estimate" => ty == "dropdown" && options.iter().all(|o| o.parse::<i64>().is_ok()),
            // ASK-12: names a customer (or one of its domains); an Ask records a request on it.
            "customer" => ty == "text" || ty == "dropdown",
            _ => false,
        };
        if !fits {
            return fail(m, format!("form input {n}: a {ty} input cannot fill {target}"));
        }
        if target == "estimate" {
            let Some(t) = team else { return fail(m, "a workspace template works in every team, so it cannot preset an estimate; make it a team template") };
            for o in &options {
                let mut one = Map::new();
                one.insert("estimate".into(), json!(o.parse::<i64>().unwrap_or(-1)));
                super::workflow::check_estimate(tx, m, t, &one)?;
            }
        }
        if target == "label_ids" {
            // Options are label names the filer picks from; each must name a label usable here:
            // the workspace's, the team's or (a sub-team) a team's above it (ISS-45, TEAM-21).
            let usable = match team {
                Some(t) => crate::subteams::self_and_ancestors(tx, t).map_err(db(m))?,
                None => vec![],
            };
            for o in &options {
                let found: i64 = tx
                    .query_row(
                        "SELECT COUNT(*) FROM labels WHERE lower(name) = lower(?1) AND is_group = 0 AND (team_id IS NULL OR team_id IN (SELECT value FROM json_each(?2)))",
                        params![o, json!(usable).to_string()],
                        |r| r.get(0),
                    )
                    .map_err(db(m))?;
                if found == 0 {
                    return fail(m, format!("form input {n}: no label named \"{o}\" can be used here"));
                }
            }
        }
    }
    if !inputs.iter().any(|i| i["type"] != "instructions") {
        return fail(m, "a form needs at least one input the filer fills in");
    }
    Ok(())
}

/// Priority names a form dropdown may offer.
pub fn priority_of(name: &str) -> Option<i64> {
    Some(match name.trim().to_lowercase().as_str() {
        "none" | "no priority" => 0,
        "urgent" => 1,
        "high" => 2,
        "medium" => 3,
        "low" => 4,
        _ => return None,
    })
}

/// A new issue: its `template_id` must name a template usable in its team and visible to the
/// writer, and its `source` is checked or filled in.
pub(super) fn check_issue_create(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, team_id: &str, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    match data.get("template_id") {
        None | Some(Json::Null) => {}
        Some(Json::String(id)) => {
            let Some(t) = read_row(tx, &schema::TEMPLATES, id).map_err(db(m))? else { return fail(m, "template does not exist") };
            // Sub-teams use the issue templates of every team above them (subteams.rs, TEAM-21).
            if t["team_id"].as_str().is_some_and(|tt| tt != team_id && !crate::subteams::is_self_or_ancestor(tx, tt, team_id).unwrap_or(false)) {
                return fail(m, "that template belongs to another team");
            }
            if !ctx.actor_id.is_empty() {
                let access = crate::access::Access::for_user(tx, ctx.actor_id).map_err(db(m))?;
                if !access.sees_row(tx, "templates", &t).map_err(db(m))? {
                    return fail(m, "template does not exist");
                }
            }
        }
        Some(_) => return fail(m, "template_id must be a template id"),
    }
    let system = match ctx.actor_id {
        crate::inbound::INBOUND_USER_ID => Some("inbound"),
        crate::github::GITHUB_USER_ID => Some("github"),
        "" => Some("app"),
        _ => None,
    };
    match data.get("source") {
        None | Some(Json::Null) => {
            // A connector's source comes from the server-only `Ctx::connector`, never a client id.
            // Connector sources: the importers, Slack, the support sidebar apps (support/mod.rs)
            // and a pull request's author filing a TEAM-NEW issue (codehost.rs).
            let connector = match ctx.connector {
                Some(c) if c == crate::jira_sync::CLIENT_ID || c == crate::imports::CLIENT_ID || c == crate::chat::slack::CLIENT_ID || c == crate::chat::teams::CLIENT_ID || c == crate::chat::discord::CLIENT_ID => Some(c),
                Some(c @ ("zendesk" | "intercom" | "front" | "salesforce" | "github")) => Some(c),
                Some(crate::github_issues::CLIENT_ID) => Some("github"),
                _ => None,
            };
            let derived = system.or(connector).unwrap_or(match ctx.client_id {
                Some(crate::compat::mutation::CLIENT_ID) => "api",
                Some("mcp") => "mcp",
                _ => "app",
            });
            data.insert("source".into(), json!(derived));
        }
        Some(Json::String(s)) => {
            let allowed = if system.is_some() { ISSUE_SOURCES } else { CLIENT_ISSUE_SOURCES };
            if !allowed.contains(&s.as_str()) {
                return fail(m, format!("source must be one of {}", allowed.join(", ")));
            }
        }
        Some(_) => return fail(m, "source must be text"),
    }
    Ok(())
}

/// Provenance is fixed when the issue is made.
pub(super) fn check_issue_update(m: &Mutation, before: &Json, data: &Map<String, Json>) -> Result<(), MutationError> {
    for k in ["template_id", "source"] {
        if data.get(k).is_some_and(|v| *v != before[k]) {
            return fail(m, format!("an issue's {k} is set when it is created and cannot change"));
        }
    }
    Ok(())
}

/// `teams.default_template_id` (for members) and `nonmember_template_id` (for everyone else):
/// a template usable in the team.
pub(super) fn check_team_defaults(tx: &Transaction<'_>, m: &Mutation, team_id: &str, data: &Map<String, Json>) -> Result<(), MutationError> {
    for k in ["default_template_id", "nonmember_template_id"] {
        let Some(id) = str_field(data, k) else { continue };
        let team: Option<Option<String>> = tx.query_row("SELECT team_id FROM templates WHERE id = ?1", [id], |r| r.get(0)).optional().map_err(db(m))?;
        match team {
            None => return fail(m, "template does not exist"),
            Some(Some(t)) if t != team_id && !crate::subteams::is_self_or_ancestor(tx, &t, team_id).unwrap_or(false) => {
                return fail(m, "a team's default template must be a workspace template or one of its own (or of a team above it)");
            }
            _ => {}
        }
    }
    super::project_templates::check_team_default(tx, m, team_id, data)
}

/// Issues filed before provenance existed: those made by the integration actors get their
/// source. Runs on every start; once filled, nothing matches.
pub(super) fn backfill_sources(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let rows: Vec<(String, String)> = tx
        .prepare(
            "SELECT i.id, CASE \
               WHEN EXISTS (SELECT 1 FROM inbound_sources s WHERE s.issue_id = i.id AND s.source = 'email') THEN 'email' \
               WHEN i.creator_id = ?1 OR EXISTS (SELECT 1 FROM inbound_sources s WHERE s.issue_id = i.id) THEN 'inbound' \
               ELSE 'github' END \
             FROM issues i WHERE i.source IS NULL AND (i.creator_id IN (?1, ?2) OR EXISTS (SELECT 1 FROM inbound_sources s WHERE s.issue_id = i.id))",
        )?
        .query_map(params![crate::inbound::INBOUND_USER_ID, crate::github::GITHUB_USER_ID], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, source) in rows {
        tx.execute("UPDATE issues SET source = ?2 WHERE id = ?1", params![id, source])?;
        record(tx, ctx, &schema::ISSUES, &id, None)?;
    }
    Ok(())
}
