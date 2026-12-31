//! Saved views for `/mcp`: list, read, create and update them. A child module of `mcp.rs`.
//!
//! - A personal view is its owner's alone (`store::audience_of`): team access is not enough, so
//!   every read here goes through `Cx::views`. Writes go through `Store::mutate`, as the apps' do.
//! - Filters use the stored format (docs/sync-protocol.md), and take names where it keeps ids.
//!   Everything is checked before it is saved: a view the apps cannot read would open empty.
//! - `get_view` also returns what the view lists, as the caller sees it.

use super::{Cx, ToolResult, schema_of, str_of, team_keys};
use crate::lookup;
use crate::project_views::{self, Kind, RowFilter};
use crate::schema;
use crate::store::Mutation;
use crate::viewfilter::ViewFilter;
use rusqlite::Connection;
use serde_json::{Map, Value as Json, json};

const MAX_NAME: usize = 120;
const MAX_DESCRIPTION: usize = 1000;
/// How deep filter groups may nest (`store::check_filter_outline`).
const MAX_DEPTH: usize = 8;

/// Display values of an issue view, as the apps decode them (TangentKit/IssueQuery.swift).
const ISSUE_GROUPINGS: &[&str] = &["status", "assignee", "priority", "label", "team", "parent", "project", "cycle", "milestone", "customer", "release", "none"];
const ISSUE_ORDERINGS: &[&str] = &["manual", "status", "priority", "title", "created", "updated", "dueDate", "customerCount", "customerRevenue"];
const ISSUE_COMPLETED: &[&str] = &["all", "pastDay", "pastWeek", "pastMonth", "none"];
const ISSUE_FIELDS: &[&str] = &["priority", "identifier", "status", "labels", "assignee", "dueDate", "estimate", "created", "updated", "project", "cycle", "milestone", "links", "pullRequests", "release", "sentry"];
const PROJECT_GROUPINGS: &[&str] = &["none", "status", "priority", "lead", "member", "health", "start", "target", "initiative", "team", "label", "customer"];

pub(super) fn is_tool(name: &str) -> bool {
    matches!(name, "list_views" | "get_view" | "create_view" | "update_view")
}

pub(super) fn tools() -> Vec<Json> {
    let view = json!({ "type": "string", "description": "View name or id." });
    let filters = json!({
        "type": "object",
        "description": "What the view lists, as {\"match\": \"all\" or \"any\", \"conditions\": [{\"field\", \"op\", \"values\"}]}. Replaces the view's filters. \
            Issue fields: status, statusType (triage, backlog, unstarted, started, completed, canceled), priority, assignee, creator, subscriber, delegate, label, team, project, cycle, milestone, parent, estimate, \
            relation (blocked, blocking, related, duplicate), link, title, dueDate, createdAt, updatedAt, startedAt, completedAt, canceledAt; issue filters can nest more of the same in \"groups\". \
            Project fields: projectStatus (backlog, planned, started, paused, completed, canceled), priority, lead, member, team, label, health (onTrack, atRisk, offTrack), initiative, startDate, targetDate, name. \
            Ops: in, notIn, empty, notEmpty, before, after (dates), contains (title or name); issues also includesAll and on. \
            Values are names, ids, \"me\" for the person, or null for none. Dates are YYYY-MM-DD; for issues also relative, such as \"-P1W\" or \"today\".",
        "properties": {
            "match": { "type": "string", "enum": ["all", "any"] },
            "conditions": { "type": "array", "items": { "type": "object" } },
            "groups": { "type": "array", "items": { "type": "object" } },
        },
    });
    let display = json!({
        "type": "object",
        "description": format!("How the view shows its rows. Only the keys you pass change. layout: list or board; for projects also timeline. \
            Issues: grouping and subGrouping ({}), ordering ({}), completed ({}), fields ({}), showEmptyGroups, showSubIssues. \
            Projects: grouping ({}), ordering ({}), completed ({}), properties ({}), showEmptyGroups, timelineZoom ({}). Both: reverse.",
            ISSUE_GROUPINGS.join(", "), ISSUE_ORDERINGS.join(", "), ISSUE_COMPLETED.join(", "), ISSUE_FIELDS.join(", "),
            PROJECT_GROUPINGS.join(", "), project_views::ORDERINGS.join(", "), project_views::COMPLETED.join(", "), project_views::PROPERTIES.join(", "), project_views::ZOOMS.join(", ")),
    });
    let fields = |new: bool| {
        json!({
            "name": { "type": "string", "description": format!("Short name. Up to {MAX_NAME} characters.") },
            "description": { "type": if new { json!("string") } else { json!(["string", "null"]) }, "description": "What the view is for, in one plain sentence." },
            "visible_to": { "type": "string", "enum": ["me", "everyone"], "description": "me: only the owner sees it. everyone: the view's team, or the whole workspace when it has no team." },
            "team": { "type": if new { json!("string") } else { json!(["string", "null"]) }, "description": "Team key, name or id: the view lists that team's work only. Without one it covers every team." },
            "filters": filters.clone(),
            "display": display.clone(),
        })
    };
    let mut create = fields(true);
    create["kind"] = json!({ "type": "string", "enum": ["issues", "projects"], "description": "What the view lists. issues when left out. It can't change later." });
    let mut update = fields(false);
    update["view"] = view.clone();
    let hints = |title: &str, idempotent: bool| json!({ "title": title, "readOnlyHint": false, "destructiveHint": false, "idempotentHint": idempotent, "openWorldHint": false });
    vec![
        json!({
            "name": "list_views",
            "description": "List the saved views you can see: filtered lists of issues or projects, with who owns each and who sees it.",
            "inputSchema": schema_of(json!({
                "kind": { "type": "string", "enum": ["issues", "projects"] },
                "team": { "type": "string", "description": "Only this team's views. Team key, name or id." },
            }), &[]),
            "annotations": { "readOnlyHint": true },
        }),
        json!({
            "name": "get_view",
            "description": "Get one saved view: its filters, how it is displayed, and the issues or projects it lists right now.",
            "inputSchema": schema_of(json!({ "view": view, "limit": { "type": "integer", "description": "How many issues or projects to return: 1 to 100, 25 when left out." } }), &["view"]),
            "annotations": { "readOnlyHint": true },
        }),
        json!({
            "name": "create_view",
            "description": "Save a view: a named, filtered list of issues or projects that stays up to date. Only its owner sees it unless visible_to is everyone; share one only when the person asked for that. Look at list_views first.",
            "inputSchema": schema_of(create, &["name"]),
            "annotations": hints("Create a view", false),
        }),
        json!({
            "name": "update_view",
            "description": "Change a saved view. Only the fields you pass change. Others may use a shared view, so change its filters only when that was asked for.",
            "inputSchema": schema_of(update, &["view"]),
            "annotations": hints("Change a view", true),
        }),
    ]
}

fn sql(e: rusqlite::Error) -> String {
    e.to_string()
}

fn text<'a>(args: &'a Map<String, Json>, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// The list under `key`; an empty one when it is left out.
fn list_of<'a>(o: &'a Map<String, Json>, key: &str) -> Result<&'a [Json], String> {
    match o.get(key) {
        None => Ok(&[]),
        Some(v) => v.as_array().map(Vec::as_slice).ok_or_else(|| format!("{key} must be a list")),
    }
}

fn kind_of(view: &Json) -> Kind {
    view["kind"].as_str().and_then(Kind::parse).unwrap_or(Kind::Issues)
}

fn one_of(what: &str, v: &Json, allowed: &[&str]) -> Result<(), String> {
    match v.as_str() {
        Some(s) if allowed.contains(&s) => Ok(()),
        _ => Err(format!("{what} must be one of {}", allowed.join(", "))),
    }
}

impl Cx<'_> {
    pub(super) fn views_tool(&self, name: &str, args: &Map<String, Json>) -> ToolResult {
        match name {
            "list_views" => self.list_views(args),
            "get_view" => self.get_view(args),
            "create_view" => self.may_write(None).and_then(|()| self.create_view(args)),
            _ => self.may_write(None).and_then(|()| self.update_view(args)),
        }
    }

    /// Views this caller may open: in their teams and projects, and never someone else's personal one.
    fn views(&self, c: &Connection, clause: &str, p: impl rusqlite::Params) -> Result<Vec<Json>, String> {
        let mut rows = self.rows(c, &schema::VIEWS, clause, p).map_err(sql)?;
        rows.retain(|v| match v["shared"].as_bool() {
            Some(true) => true,
            _ => v["owner_id"].as_str() == Some(self.user),
        });
        Ok(rows)
    }

    fn view_arg(&self, c: &Connection, args: &Map<String, Json>) -> Result<Json, String> {
        let r = text(args, "view").ok_or("view is required (its name or id)")?;
        if let Some(v) = self.views(c, "WHERE id = ?1", [r])?.pop() {
            return Ok(v);
        }
        let mut found = self.views(c, "", [])?;
        found.retain(|v| str_of(v, "name").to_lowercase() == r.to_lowercase());
        match found.len() {
            0 => Err(format!("no view matches '{r}'")),
            1 => Ok(found.remove(0)),
            _ => Err(format!("'{r}' matches several views ({}); pass an id", found.iter().map(|v| format!("{} [{}]", str_of(v, "name"), str_of(v, "id"))).collect::<Vec<_>>().join(", "))),
        }
    }

    fn view_summary(&self, c: &Connection, v: &Json) -> Result<Json, String> {
        let name = |e: &schema::Entity, id: &Json| -> Result<Json, String> {
            let Some(id) = id.as_str() else { return Ok(Json::Null) };
            Ok(self.rows(c, e, "WHERE id = ?1", [id]).map_err(sql)?.pop().map(|r| r["name"].clone()).unwrap_or(Json::Null))
        };
        let id = str_of(v, "id");
        Ok(json!({
            "id": id, "name": v["name"], "description": v["description"], "kind": v["kind"].as_str().unwrap_or("issues"),
            "visible_to": if v["shared"].as_bool() == Some(true) { "everyone" } else { "me" },
            "team": v["team_id"].as_str().and_then(|t| team_keys(c).get(t).cloned()),
            "project": name(&schema::PROJECTS, &v["project_id"])?,
            "initiative": name(&crate::initiatives::INITIATIVES, &v["initiative_id"])?,
            "owner": name(&schema::USERS, &v["owner_id"])?,
            "url": format!("{}/view/{id}", self.public_url), "updated_at": v["updated_at"],
        }))
    }

    fn list_views(&self, args: &Map<String, Json>) -> ToolResult {
        self.read(|c| {
            let team = self.team_arg(c, args)?.map(|t| str_of(&t, "id"));
            let mut views = self.views(c, "ORDER BY lower(name), id", [])?;
            if let Some(k) = args.get("kind").filter(|k| !k.is_null()) {
                one_of("kind", k, &["issues", "projects"])?;
                views.retain(|v| v["kind"].as_str().unwrap_or("issues") == k);
            }
            if let Some(t) = &team {
                views.retain(|v| v["team_id"].as_str() == Some(t));
            }
            Ok(json!(views.iter().map(|v| self.view_summary(c, v)).collect::<Result<Vec<_>, _>>()?))
        })
    }

    fn get_view(&self, args: &Map<String, Json>) -> ToolResult {
        let limit = args.get("limit").and_then(Json::as_i64).unwrap_or(25).clamp(1, 100) as usize;
        self.read(|c| {
            let view = self.view_arg(c, args)?;
            self.view_detail(c, &view, limit)
        })
    }

    fn view_detail(&self, c: &Connection, view: &Json, limit: usize) -> ToolResult {
        let mut out = self.view_summary(c, view)?;
        out["filters"] = view["filters"].clone();
        out["display"] = view["display"].clone();
        let now = self.store.now_ms();
        match kind_of(view) {
            Kind::Issues => {
                let found = crate::saved_views::listed_issues(c, &self.access, view, Some(self.user), now)?;
                let names = self.names(c)?;
                out["count"] = json!(found.len());
                out["issues"] = json!(found.iter().take(limit).map(|i| names.summary(i, self.public_url)).collect::<Vec<_>>());
            }
            Kind::Projects => {
                let mut found = vec![];
                for p in self.rows(c, &schema::PROJECTS, "WHERE deleted_at IS NULL AND archived_at IS NULL ORDER BY sort_order", []).map_err(sql)? {
                    if project_views::project_listed_for(c, view, &p, self.user, now).map_err(sql)? {
                        found.push(json!({ "id": p["id"], "identifier": p["identifier"], "name": p["name"], "status": p["status"], "priority": p["priority"], "health": p["health"], "start_date": p["start_date"], "target_date": p["target_date"] }));
                    }
                }
                out["count"] = json!(found.len());
                found.truncate(limit);
                out["projects"] = json!(found);
            }
            Kind::Initiatives => {}
        }
        Ok(out)
    }

    fn create_view(&self, args: &Map<String, Json>) -> ToolResult {
        let kind = match args.get("kind") {
            None | Some(Json::Null) => Kind::Issues,
            Some(k) => {
                one_of("kind", k, &["issues", "projects"])?;
                kind_of(&json!({ "kind": k }))
            }
        };
        if text(args, "name").is_none() {
            return Err("name is required".into());
        }
        let mut data = self.read(|c| self.view_fields(c, kind, None, args))?;
        data.insert("kind".into(), json!(if kind == Kind::Projects { "projects" } else { "issues" }));
        data.entry("filters").or_insert_with(|| json!({ "match": "all", "conditions": [] }));
        data.entry("display").or_insert_with(|| json!({}));
        self.save_view(&uuid::Uuid::new_v4().to_string(), "create", data)
    }

    fn update_view(&self, args: &Map<String, Json>) -> ToolResult {
        let (id, data) = self.read(|c| {
            let view = self.view_arg(c, args)?;
            if view["project_id"].is_string() || view["initiative_id"].is_string() {
                for k in ["team", "visible_to"] {
                    if args.contains_key(k) {
                        return Err(format!("this view is a tab on a project or initiative, so its {k} can't change"));
                    }
                }
            }
            Ok((str_of(&view, "id"), self.view_fields(c, kind_of(&view), Some(&view), args)?))
        })?;
        if data.is_empty() {
            return Err("nothing to change: pass at least one of name, description, visible_to, team, filters and display".into());
        }
        self.save_view(&id, "update", data)
    }

    fn save_view(&self, id: &str, kind: &str, data: Map<String, Json>) -> ToolResult {
        self.write(vec![Mutation { mutation_id: None, entity: "views".into(), id: id.into(), kind: kind.into(), data }])?;
        self.read(|c| {
            let view = self.views(c, "WHERE id = ?1", [id])?.pop().ok_or("the view was saved, but you can't see it any more")?;
            self.view_detail(c, &view, 25)
        })
    }

    /// The columns the arguments change, checked (`before`: the view being updated).
    fn view_fields(&self, c: &Connection, kind: Kind, before: Option<&Json>, args: &Map<String, Json>) -> Result<Map<String, Json>, String> {
        if kind == Kind::Initiatives {
            return Err("initiative views are changed in the app".into());
        }
        let mut data = Map::new();
        for (key, max) in [("name", MAX_NAME), ("description", MAX_DESCRIPTION)] {
            match args.get(key) {
                None => {}
                Some(Json::Null) if key == "description" => {
                    data.insert(key.into(), Json::Null);
                }
                Some(_) => {
                    let v = text(args, key).ok_or_else(|| format!("{key} must be text"))?;
                    if v.chars().count() > max {
                        return Err(format!("{key} can have up to {max} characters"));
                    }
                    data.insert(key.into(), json!(v));
                }
            }
        }
        if let Some(v) = args.get("visible_to") {
            one_of("visible_to", v, &["me", "everyone"])?;
            data.insert("shared".into(), json!(v == "everyone"));
        }
        let team = match args.get("team") {
            None => before.and_then(|b| b["team_id"].as_str()).map(str::to_string),
            Some(Json::Null) => {
                data.insert("team_id".into(), Json::Null);
                None
            }
            Some(_) => {
                let id = str_of(&self.team_arg(c, args)?.ok_or("team must be a key, name or id")?, "id");
                data.insert("team_id".into(), json!(id));
                Some(id)
            }
        };
        if let Some(f) = args.get("filters") {
            let mut f = self.resolve_filter(c, kind, team.as_deref(), f, 0)?;
            if kind == Kind::Issues {
                // Calendar days keep the zone of whoever made the view.
                let zone = f.get("timeZone").filter(|z| z.is_string()).cloned().or_else(|| before.map(|b| b["filters"]["timeZone"].clone()).filter(Json::is_string));
                if let Some(z) = zone {
                    f["timeZone"] = z;
                }
                ViewFilter::parse(&f)?;
            } else {
                RowFilter::parse(kind, &f)?;
            }
            data.insert("filters".into(), f);
        }
        if let Some(d) = args.get("display") {
            let mut merged = before.and_then(|b| b["display"].as_object().cloned()).unwrap_or_default();
            for (k, v) in d.as_object().ok_or("display must be an object")? {
                check_display(kind, k, v)?;
                merged.insert(k.clone(), v.clone());
            }
            data.insert("display".into(), Json::Object(merged));
        }
        Ok(data)
    }

    /// The filter with names turned into the ids the apps store.
    fn resolve_filter(&self, c: &Connection, kind: Kind, team: Option<&str>, f: &Json, depth: usize) -> Result<Json, String> {
        let mut f = f.as_object().cloned().ok_or("filters must be an object with match and conditions")?;
        if depth > MAX_DEPTH {
            return Err("filters nest too deeply".into());
        }
        f.entry("match").or_insert_with(|| json!("all"));
        one_of("match", &f["match"], &["all", "any"])?;
        let mut conditions = vec![];
        for cond in list_of(&f, "conditions")? {
            let mut cond = cond.as_object().cloned().ok_or("each condition must be an object with field, op and values")?;
            let field = cond.get("field").and_then(Json::as_str).ok_or("each condition needs a field")?.to_string();
            let values = list_of(&cond, "values")?.iter().map(|v| self.filter_value(c, kind, team, &field, v)).collect::<Result<Vec<_>, _>>()?;
            cond.insert("values".into(), json!(values));
            conditions.push(Json::Object(cond));
        }
        f.insert("conditions".into(), json!(conditions));
        if f.contains_key("groups") {
            let groups = list_of(&f, "groups")?.iter().map(|g| self.resolve_filter(c, kind, team, g, depth + 1)).collect::<Result<Vec<_>, _>>()?;
            f.insert("groups".into(), json!(groups));
        }
        Ok(Json::Object(f))
    }

    fn filter_value(&self, c: &Connection, kind: Kind, team: Option<&str>, field: &str, v: &Json) -> Result<Option<String>, String> {
        let raw = match v {
            Json::Null => return Ok(None),
            Json::String(s) => s.trim().to_string(),
            Json::Number(n) => n.to_string(),
            _ => return Err(format!("a value of {field} must be text, a number or null")),
        };
        let id = |row: Json| Some(str_of(&row, "id"));
        // Rows with this id or name among those the caller sees; same-named ones match as one.
        let named = |e: &schema::Entity, what: &str| -> Result<Option<String>, String> {
            let rows = self.rows(c, e, "WHERE id = ?1 OR lower(name) = lower(?1) ORDER BY id != ?1, id", [&raw]).map_err(sql)?;
            let mine = rows.iter().find(|r| r["id"] == raw.as_str()).or_else(|| rows.iter().find(|r| team.is_some() && r["team_id"].as_str() == team)).or(rows.first());
            mine.map(|r| Some(str_of(r, "id"))).ok_or_else(|| format!("no {what} matches '{raw}'"))
        };
        match (kind, field) {
            (_, "priority") => Ok(Some(lookup::priority(&raw.parse::<i64>().map_or_else(|_| json!(raw), |n| json!(n)))?.to_string())),
            (Kind::Issues, "assignee" | "creator" | "subscriber") | (Kind::Projects, "lead" | "member") => Ok(id(lookup::user(c, &raw, self.user)?)),
            (Kind::Issues, "delegate") => {
                let rows = self.rows(c, &schema::USERS, "WHERE agent IS NOT NULL AND (id = ?1 OR lower(name) = lower(?1))", [&raw]).map_err(sql)?;
                match rows.first() {
                    Some(r) => Ok(Some(str_of(r, "id"))),
                    None => crate::agent_delegate::named(c, self.user, &raw).map(|(_, id)| Some(id)),
                }
            }
            (_, "team") if raw == crate::viewfilter::MY_TEAMS => Ok(Some(raw)),
            (_, "team") => Ok(id(self.seen(c, "teams", lookup::team(c, &raw)?, "team")?)),
            (Kind::Issues, "project") => Ok(id(self.seen(c, "projects", lookup::project(c, &raw)?, "project")?)),
            (Kind::Issues, "label") => named(&schema::LABELS, "label"),
            (Kind::Projects, "label") => named(&schema::PROJECT_LABELS, "project label"),
            (Kind::Projects, "initiative") => named(&crate::initiatives::INITIATIVES, "initiative"),
            (Kind::Issues, "parent") => Ok(id(self.live_issue(c, &raw)?)),
            // A status covers the statuses of that name in every team, so its name is what is kept.
            (Kind::Issues, "status") => {
                let rows = self.rows(c, &schema::WORKFLOW_STATES, "WHERE id = ?1 OR lower(name) = lower(?1) ORDER BY position", [&raw]).map_err(sql)?;
                rows.first().map(|r| Some(if r["id"] == raw.as_str() { raw.clone() } else { str_of(r, "name") })).ok_or_else(|| format!("no status is called '{raw}'"))
            }
            (Kind::Issues, "statusType") => one_of("statusType", &json!(raw), schema::STATE_TYPES).map(|()| Some(raw)),
            (Kind::Issues, "cycle") => match team {
                Some(t) => Ok(id(lookup::cycle(c, t, &raw, &self.now())?)),
                None => {
                    let rows = self.rows(c, &schema::CYCLES, "WHERE id = ?1", [&raw]).map_err(sql)?;
                    rows.first().map(|_| Some(raw)).ok_or_else(|| "without a team, a cycle is named by its id (list_cycles)".into())
                }
            },
            _ => Ok(Some(raw)),
        }
    }
}

/// One display option of an issue or project view. The apps drop a whole display they can't
/// read, so an unknown key or value is refused.
fn check_display(kind: Kind, key: &str, v: &Json) -> Result<(), String> {
    let what = format!("display {key}");
    let list = |allowed: &[&str]| -> Result<(), String> { v.as_array().ok_or(format!("{what} must be a list"))?.iter().try_for_each(|x| one_of(&what, x, allowed)) };
    let flag = || if v.is_boolean() { Ok(()) } else { Err(format!("{what} must be true or false")) };
    match (kind, key) {
        (_, "reverse" | "showEmptyGroups") => flag(),
        (Kind::Issues, "layout") => one_of(&what, v, &["list", "board"]),
        (Kind::Issues, "grouping" | "subGrouping") => one_of(&what, v, ISSUE_GROUPINGS),
        (Kind::Issues, "ordering") => one_of(&what, v, ISSUE_ORDERINGS),
        (Kind::Issues, "completed") => one_of(&what, v, ISSUE_COMPLETED),
        (Kind::Issues, "fields") => list(ISSUE_FIELDS),
        (Kind::Issues, "showSubIssues") => flag(),
        (Kind::Projects, "layout") => one_of(&what, v, &["list", "board", "timeline"]),
        (Kind::Projects, "grouping") => one_of(&what, v, PROJECT_GROUPINGS),
        (Kind::Projects, "ordering") => one_of(&what, v, project_views::ORDERINGS),
        (Kind::Projects, "completed") => one_of(&what, v, project_views::COMPLETED),
        (Kind::Projects, "timelineZoom") => one_of(&what, v, project_views::ZOOMS),
        (Kind::Projects, "properties") => list(project_views::PROPERTIES),
        _ => Err(format!("this kind of view has no display option '{key}'")),
    }
}
