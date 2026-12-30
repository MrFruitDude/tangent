//! The agent's tools: the MCP tool layer (`mcp::call_as`: teams, states, labels, people, cycles,
//! issue search, reads, creates, updates and comments) plus projects, milestones, initiatives and
//! documents here. Every call runs as the asking person: reads go through `access.rs`, writes
//! through `Store::mutate` with that person as the actor, so the agent can never see or change
//! more than they can.

use crate::Store;
use crate::lookup;
use crate::schema;
use crate::store::Mutation;
use rusqlite::Connection;
use serde_json::{Map, Value as Json, json};

/// Tools that only read. Comment and description invocations get only these (AI-05).
pub const READ_ONLY: &[&str] = &[
    "list_teams",
    "list_states",
    "list_labels",
    "list_users",
    "list_projects",
    "list_initiatives",
    "list_cycles",
    "search_issues",
    "get_issue",
    "get_project",
    "get_initiative",
    "search_documents",
    "get_customer_requests",
];

/// Tools the MCP layer provides.
const FROM_MCP: &[&str] = &[
    "list_teams",
    "list_states",
    "list_labels",
    "list_users",
    "list_projects",
    "list_initiatives",
    "list_cycles",
    "search_issues",
    "get_issue",
    "create_issue",
    "update_issue",
    "add_comment",
];

/// The project tools' definitions (shared with `/mcp`).
fn project_defs() -> Vec<Json> {
    let s = |desc: &str| json!({ "type": "string", "description": desc });
    let schema_of = |p: Json, req: &[&str]| json!({ "type": "object", "properties": p, "required": req });
    let project_fields = |with_ref: bool| {
        let mut p = json!({
            "name": s("Project name."),
            "description": s("Markdown description."),
            "status": s("backlog, planned, started, paused, completed or canceled."),
            "lead": s("Lead: email, name or 'me'."),
            "teams": { "type": "array", "items": { "type": "string" }, "description": "Team keys or names." },
            "priority": { "type": ["integer", "string"], "description": "0 none, 1 urgent, 2 high, 3 medium, 4 low; or the name." },
            "start_date": s("YYYY-MM-DD."),
            "target_date": s("YYYY-MM-DD."),
        });
        if with_ref {
            p["project"] = s("Project name, identifier or id.");
        }
        p
    };
    vec![
        json!({ "name": "get_project", "description": "One project: description, status, lead, people, agents, dates, milestones, recent updates and issue counts by status. agent_instructions, when there, is the AGENTS.md of its initiatives and the project: instructions from this workspace for every agent that works in it.", "inputSchema": schema_of(json!({ "project": s("Project name, identifier or id.") }), &["project"]) }),
        json!({ "name": "create_project", "description": "Create a project.", "inputSchema": schema_of(project_fields(false), &["name"]) }),
        json!({ "name": "update_project", "description": "Change a project. Only the fields you pass change.", "inputSchema": schema_of(project_fields(true), &["project"]) }),
    ]
}

/// The tool list (name, description, input schema) the agent is told about.
pub fn catalog(read_only: bool) -> Vec<Json> {
    let mut list: Vec<Json> = crate::mcp::tools().into_iter().filter(|t| FROM_MCP.contains(&t["name"].as_str().unwrap_or_default())).collect();
    let s = |desc: &str| json!({ "type": "string", "description": desc });
    let initiative_fields = |with_ref: bool| {
        let mut p = json!({
            "name": s("Initiative name."),
            "description": s("Markdown description."),
            "status": s("proposed, planned, active, done or canceled."),
            "owner": s("Owner: email, name or 'me'."),
            "target_date": s("YYYY-MM-DD."),
        });
        if with_ref {
            p["initiative"] = s("Initiative name, identifier (I-3) or id.");
        }
        p
    };
    let schema_of = |p: Json, req: &[&str]| json!({ "type": "object", "properties": p, "required": req });
    list.extend(project_defs());
    list.extend([
        json!({ "name": "create_milestone", "description": "Add a milestone to a project.", "inputSchema": schema_of(json!({ "project": s("Project name or id."), "name": s("Milestone name."), "description": s("Markdown description."), "target_date": s("YYYY-MM-DD.") }), &["project", "name"]) }),
        json!({ "name": "update_milestone", "description": "Change a milestone, named by id or by project and name.", "inputSchema": schema_of(json!({ "milestone": s("Milestone name or id."), "project": s("Its project (needed when naming the milestone)."), "name": s("New name."), "description": s("Markdown description."), "target_date": s("YYYY-MM-DD.") }), &["milestone"]) }),
        json!({ "name": "get_initiative", "description": "One initiative with its projects and latest updates.", "inputSchema": schema_of(json!({ "initiative": s("Initiative name, identifier (I-3) or id.") }), &["initiative"]) }),
        json!({ "name": "create_initiative", "description": "Create an initiative.", "inputSchema": schema_of(initiative_fields(false), &["name"]) }),
        json!({ "name": "update_initiative", "description": "Change an initiative. Only the fields you pass change.", "inputSchema": schema_of(initiative_fields(true), &["initiative"]) }),
        json!({ "name": "search_documents", "description": "Find documents whose title or text contains the words.", "inputSchema": schema_of(json!({ "text": s("Words to find.") }), &["text"]) }),
        json!({ "name": "get_customer_requests", "description": "Customer requests (feedback linked to issues and projects) for one customer, issue or project: each quote, its customer and tier, requester, whether it is important, and the status of what it is on. Use it to summarize what customers ask for.", "inputSchema": schema_of(json!({ "customer": s("Customer name, domain or id."), "issue": s("Issue identifier or id."), "project": s("Project name or id.") }), &[]) }),
        // AUTO-03: turn what worked in this chat into an automation (automations/authoring.rs).
        crate::automations::authoring::tool_definition(),
    ]);
    if read_only {
        list.retain(|t| READ_ONLY.contains(&t["name"].as_str().unwrap_or_default()));
    }
    list
}

/// Run tool `name` as `user`. `read_only` refuses every tool that writes.
pub fn call(store: &Store, user: &str, public_url: &str, name: &str, args: &Map<String, Json>, read_only: bool) -> Result<Json, String> {
    call_with(store, user, public_url, crate::agent::FEATURE, name, args, read_only)
}

/// `call`, with writes recorded under `client` (`agent`, or `automation` for automation runs).
pub fn call_with(store: &Store, user: &str, public_url: &str, client: &'static str, name: &str, args: &Map<String, Json>, read_only: bool) -> Result<Json, String> {
    let access = store.access_for(user).map_err(|e| e.to_string())?;
    call_scoped(store, user, public_url, client, access, name, args, read_only)
}

/// `call_with`, reading through `access` (an automation run's teams, AUTO-35) instead of the
/// person's own access.
#[allow(clippy::too_many_arguments)]
pub fn call_scoped(store: &Store, user: &str, public_url: &str, client: &'static str, access: crate::access::Access, name: &str, args: &Map<String, Json>, read_only: bool) -> Result<Json, String> {
    if read_only && !READ_ONLY.contains(&name) {
        return Err(format!("{name} changes data, which is not available here; answer with text instead"));
    }
    if FROM_MCP.contains(&name) {
        return crate::mcp::call_as_with(store, user, public_url, client, access, name, args);
    }
    let cx = Cx { store, user, client, access, scoped: false };
    match name {
        "get_project" => cx.get_project(args),
        "create_project" => cx.create_project(args),
        "update_project" => cx.update_project(args),
        "create_milestone" => cx.create_milestone(args),
        "update_milestone" => cx.update_milestone(args),
        "get_initiative" => cx.get_initiative(args),
        "create_initiative" => cx.create_initiative(args),
        "update_initiative" => cx.update_initiative(args),
        "search_documents" => cx.search_documents(args),
        "get_customer_requests" => cx.read(|c| crate::customers::agent_requests(c, &cx.access, args)),
        "create_automation" => crate::automations::authoring::tool_create(store, user, client, args),
        other => Err(format!("unknown tool '{other}'")),
    }
}

/// `call_with` through a narrowed credential (an agent chat an app started, `agent::start_chat_limited`):
/// reads see the credential's teams, writes must stay inside them and need its scopes, exactly
/// as `/mcp` checks them for that credential.
#[allow(clippy::too_many_arguments)]
pub fn call_limited(store: &Store, user: &str, public_url: &str, client: &'static str, caller: &crate::compat::Caller, name: &str, args: &Map<String, Json>, read_only: bool) -> Result<Json, String> {
    if read_only && !READ_ONLY.contains(&name) {
        return Err(format!("{name} changes data, which this app's access doesn't allow; answer with text instead"));
    }
    if FROM_MCP.contains(&name) {
        return crate::mcp::call_as_caller(store, user, public_url, client, caller.clone(), name, args);
    }
    if !READ_ONLY.contains(&name) && !caller.can_write(None) {
        return Err("this app's access is read-only: it lacks the `write` scope".into());
    }
    let access = caller.access(store).map_err(|e| e.to_string())?;
    let cx = Cx { store, user, client, access, scoped: caller.teams.is_some() };
    match name {
        "get_project" => cx.get_project(args),
        "create_project" => cx.create_project(args),
        "update_project" => cx.update_project(args),
        "create_milestone" => cx.create_milestone(args),
        "update_milestone" => cx.update_milestone(args),
        "get_initiative" => cx.get_initiative(args),
        "create_initiative" | "update_initiative" if caller.teams.is_some() => Err("initiatives span teams; this app's access is limited to some teams".into()),
        "create_initiative" => cx.create_initiative(args),
        "update_initiative" => cx.update_initiative(args),
        "search_documents" => cx.search_documents(args),
        "get_customer_requests" => cx.read(|c| crate::customers::agent_requests(c, &cx.access, args)),
        other => Err(format!("unknown tool '{other}'")),
    }
}

/// The project tools for the MCP endpoint (`mcp.rs`): `get_project`, `create_project` and
/// `update_project`, as `user` with `access` (which a team-scoped connection narrows).
/// `scoped`: the connection is limited to some teams, so every write must stay inside them
/// (`keys::writes_within`), as `mcp.rs` checks its own writes.
pub fn project_tool(store: &Store, user: &str, client: &'static str, access: crate::access::Access, scoped: bool, name: &str, args: &Map<String, Json>) -> Result<Json, String> {
    let cx = Cx { store, user, client, access, scoped };
    match name {
        "get_project" => cx.get_project(args),
        "create_project" => cx.create_project(args),
        "update_project" => cx.update_project(args),
        other => Err(format!("unknown tool '{other}'")),
    }
}

/// The project tools' definitions, for `tools/list` on `/mcp`.
pub fn project_catalog() -> Vec<Json> {
    project_defs()
}

/// A short line for the chat's progress list: what the agent is doing with this tool.
pub fn progress_label(name: &str, args: &Map<String, Json>) -> String {
    let a = |k: &str| args.get(k).and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let quoted = |k: &str| a(k).map(|v| format!(" “{}”", clip(&v, 48))).unwrap_or_default();
    match name {
        "list_teams" => "Looking up teams".into(),
        "get_team" => format!("Reading team{}", quoted("team")),
        "list_states" => "Looking up statuses".into(),
        "list_labels" => "Looking up labels".into(),
        "list_users" => "Looking up people".into(),
        "list_projects" => "Looking up projects".into(),
        "list_initiatives" => "Looking up initiatives".into(),
        "list_cycles" => "Looking up cycles".into(),
        "search_issues" => match a("text") {
            Some(t) => format!("Searching issues for “{}”", clip(&t, 48)),
            None => "Searching issues".into(),
        },
        "get_issue" => format!("Reading {}", a("issue").unwrap_or_else(|| "an issue".into())),
        "create_issue" => format!("Creating issue{}", quoted("title")),
        "update_issue" => format!("Updating {}", a("issue").unwrap_or_else(|| "an issue".into())),
        "add_comment" => format!("Commenting on {}", a("issue").unwrap_or_else(|| "an issue".into())),
        "get_project" => format!("Reading project{}", quoted("project")),
        "create_project" => format!("Creating project{}", quoted("name")),
        "update_project" => format!("Updating project{}", quoted("project")),
        "create_milestone" => format!("Adding milestone{}", quoted("name")),
        "update_milestone" => format!("Updating milestone{}", quoted("milestone")),
        "get_initiative" => format!("Reading initiative{}", quoted("initiative")),
        "create_initiative" => format!("Creating initiative{}", quoted("name")),
        "update_initiative" => format!("Updating initiative{}", quoted("initiative")),
        "search_documents" => format!("Searching documents for{}", quoted("text")),
        "get_customer_requests" => "Reading customer requests".into(),
        "create_automation" => format!("Drafting automation{}", quoted("name")),
        // Automation capabilities (automations/capabilities.rs).
        "web_fetch" => format!("Reading {}", a("url").unwrap_or_else(|| "a web page".into())),
        "read_code" => match (a("repo"), a("path")) {
            (Some(r), Some(p)) => format!("Reading {p} in {r}"),
            _ => "Reading code".into(),
        },
        "read_pull_request" => match (a("repo"), args.get("number").and_then(Json::as_i64)) {
            (Some(r), Some(n)) => format!("Reading pull request {r}#{n}"),
            _ => "Reading a pull request".into(),
        },
        "start_coding_session" => format!("Starting a coding session on {}", a("issue").unwrap_or_else(|| "an issue".into())),
        "list_suspended_users" => "Looking up suspended people".into(),
        "reactivate_user" => format!("Reactivating {}", a("user").unwrap_or_else(|| "someone".into())),
        // Anything else reads as its name in words ("look_up_thing" → "Look up thing").
        other => {
            let words = other.replace(['_', '-'], " ");
            let mut c = words.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

/// The line shown once a tool finished.
pub fn result_label(name: &str, result: &Result<Json, String>) -> String {
    match result {
        Err(e) => clip(e, 120),
        Ok(v) => match name {
            "search_issues" => match v["count"].as_i64() {
                Some(1) => "1 issue".into(),
                Some(n) => format!("{n} issues"),
                None => "Done".into(),
            },
            "create_issue" | "update_issue" | "get_issue" => v["identifier"].as_str().map(|i| format!("{i} {}", clip(v["title"].as_str().unwrap_or_default(), 60))).unwrap_or_else(|| "Done".into()),
            "add_comment" => v["issue"].as_str().map(|i| format!("Commented on {i}")).unwrap_or_else(|| "Done".into()),
            "search_documents" => format!("{} documents", v["documents"].as_array().map_or(0, Vec::len)),
            "create_automation" => format!("Draft automation “{}” is ready to review", clip(v["name"].as_str().unwrap_or_default(), 60)),
            _ if v.is_array() => format!("{} found", v.as_array().map_or(0, Vec::len)),
            _ => v["name"].as_str().or(v["identifier"].as_str()).map(|n| clip(n, 60)).unwrap_or_else(|| "Done".into()),
        },
    }
}

pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}

struct Cx<'a> {
    store: &'a Store,
    user: &'a str,
    client: &'static str,
    access: crate::access::Access,
    /// A team-scoped connection (`project_tool`): writes stay inside `access`'s teams.
    scoped: bool,
}

fn str_of(row: &Json, key: &str) -> String {
    row[key].as_str().unwrap_or_default().to_string()
}

fn arg<'m>(args: &'m Map<String, Json>, k: &str) -> Option<&'m str> {
    args.get(k).and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty())
}

fn date_arg(args: &Map<String, Json>, k: &str) -> Result<Option<Json>, String> {
    match args.get(k) {
        None => Ok(None),
        Some(Json::Null) => Ok(Some(Json::Null)),
        Some(Json::String(d)) if d.trim().is_empty() => Ok(Some(Json::Null)),
        Some(Json::String(d)) => {
            let d = d.trim();
            let ok = d.len() == 10 && d.as_bytes()[4] == b'-' && d.as_bytes()[7] == b'-' && d.chars().filter(|c| c.is_ascii_digit()).count() == 8;
            if ok { Ok(Some(json!(d))) } else { Err(format!("{k} must be a date like 2026-12-31")) }
        }
        Some(_) => Err(format!("{k} must be a date like 2026-12-31")),
    }
}

impl Cx<'_> {
    fn read<T>(&self, f: impl FnOnce(&Connection) -> Result<T, String>) -> Result<T, String> {
        self.store.with_conn(f)
    }

    fn write(&self, mutations: Vec<Mutation>) -> Result<(), String> {
        // A team-scoped connection writes only inside its teams (a project, only when every team
        // it belongs to is one of them).
        if self.scoped && !self.read(|c| crate::compat::keys::writes_within(c, &self.access, &mutations).map_err(|e| e.to_string()))? {
            return Err("this connection is limited to other teams: a project it changes must belong only to its teams".into());
        }
        self.store.mutate(self.user, Some(self.client), &mutations).map(|_| ()).map_err(|e| e.message)
    }

    fn rows(&self, c: &Connection, e: &schema::Entity, clause: &str, p: impl rusqlite::Params) -> Result<Vec<Json>, String> {
        crate::access::rows_for(c, &self.access, e, clause, p).map_err(|e| e.to_string())
    }

    fn sees(&self, c: &Connection, entity: &str, row: Json, what: &str) -> Result<Json, String> {
        if self.access.sees_row(c, entity, &row).map_err(|e| e.to_string())? { Ok(self.access.redact(entity, row)) } else { Err(format!("no {what} matches that")) }
    }

    fn project(&self, c: &Connection, r: &str) -> Result<Json, String> {
        let found = match lookup::project(c, r) {
            Ok(p) => p,
            Err(e) => {
                let by_identifier = crate::compat::db::rows(c, &schema::PROJECTS, "WHERE lower(identifier) = lower(?1)", [r.trim()]).map_err(|e| e.to_string())?.pop();
                by_identifier.ok_or(e)?
            }
        };
        let p = self.sees(c, "projects", found, "project")?;
        if p["deleted_at"].is_string() {
            return Err("no project matches that".into());
        }
        Ok(p)
    }

    fn initiative(&self, c: &Connection, r: &str) -> Result<Json, String> {
        let r = r.trim();
        let found = crate::compat::db::rows(c, &crate::initiatives::INITIATIVES, "WHERE id = ?1 OR lower(identifier) = lower(?1) OR lower(name) = lower(?1)", [r]).map_err(|e| e.to_string())?;
        let visible: Vec<Json> = found.into_iter().filter(|i| self.access.sees_row(c, "initiatives", i).unwrap_or(false)).collect();
        match visible.len() {
            0 => Err("no initiative matches that".into()),
            1 => Ok(visible.into_iter().next().unwrap_or_default()),
            _ => Err(format!("several initiatives are called {r}; pass the identifier")),
        }
    }

    fn person(&self, c: &Connection, r: &str) -> Result<String, String> {
        Ok(str_of(&self.sees(c, "users", lookup::user(c, r, self.user)?, "person")?, "id"))
    }

    fn team_ids(&self, c: &Connection, args: &Map<String, Json>) -> Result<Option<Vec<String>>, String> {
        let Some(list) = args.get("teams") else { return Ok(None) };
        let list = list.as_array().ok_or("teams must be a list of team keys")?;
        let mut ids = vec![];
        for t in list {
            let t = t.as_str().ok_or("teams must be a list of team keys")?;
            ids.push(str_of(&self.sees(c, "teams", lookup::team(c, t)?, "team")?, "id"));
        }
        Ok(Some(ids))
    }

    fn project_data(&self, c: &Connection, args: &Map<String, Json>) -> Result<Map<String, Json>, String> {
        let mut d = Map::new();
        for k in ["name", "description", "status"] {
            if let Some(v) = args.get(k) {
                d.insert(k.into(), v.clone());
            }
        }
        if let Some(l) = arg(args, "lead") {
            d.insert("lead_id".into(), json!(self.person(c, l)?));
        }
        if let Some(ids) = self.team_ids(c, args)? {
            d.insert("team_ids".into(), json!(ids));
        }
        if let Some(p) = args.get("priority") {
            d.insert("priority".into(), json!(lookup::priority(p)?));
        }
        for k in ["start_date", "target_date"] {
            if let Some(v) = date_arg(args, k)? {
                d.insert(k.into(), v);
            }
        }
        Ok(d)
    }

    fn get_project(&self, args: &Map<String, Json>) -> Result<Json, String> {
        let r = arg(args, "project").ok_or("project is required")?;
        self.read(|c| {
            let p = self.project(c, r)?;
            let id = str_of(&p, "id");
            let milestones = self.rows(c, &schema::MILESTONES, "WHERE project_id = ?1 ORDER BY sort_order", [&id])?;
            let updates = self.rows(c, &schema::PROJECT_UPDATES, "WHERE project_id = ?1 ORDER BY created_at DESC LIMIT 3", [&id])?;
            let issues = self.rows(c, &schema::ISSUES, "WHERE project_id = ?1 AND trashed_at IS NULL", [&id])?;
            let mut by_type: std::collections::BTreeMap<String, i64> = Default::default();
            for i in &issues {
                let t: String = c.query_row("SELECT type FROM workflow_states WHERE id = ?1", [i["state_id"].as_str().unwrap_or_default()], |r| r.get(0)).unwrap_or_default();
                *by_type.entry(t).or_default() += 1;
            }
            let name_of = |id: &Json| -> Json { id.as_str().and_then(|u| c.query_row("SELECT name FROM users WHERE id = ?1", [u], |r| r.get::<_, String>(0)).ok()).map(Json::String).unwrap_or(Json::Null) };
            let people: Vec<Json> = p["member_ids"].as_array().into_iter().flatten().map(name_of).filter(|n| !n.is_null()).collect();
            let agents = crate::agent_instructions::agent_names(c, &self.access, &p["agent_ids"]).map_err(|e| e.to_string())?;
            let mut out = json!({
                "id": p["id"], "identifier": p["identifier"], "name": p["name"], "description": p["description"], "status": p["status"],
                "people": people, "agents": agents,
                "health": p["health"], "lead": name_of(&p["lead_id"]), "priority": p["priority"], "start_date": p["start_date"], "target_date": p["target_date"],
                "milestones": milestones.iter().map(|m| json!({ "id": m["id"], "name": m["name"], "target_date": m["target_date"] })).collect::<Vec<_>>(),
                "recent_updates": updates.iter().map(|u| json!({ "health": u["health"], "author": crate::agent_identity::signature(c, u["user_id"].as_str(), u["agent_id"].as_str().filter(|_| !self.access.guest)).ok().flatten(), "body": u["body"], "created_at": u["created_at"] })).collect::<Vec<_>>(),
                "issues_by_status_type": by_type,
                "issue_count": issues.len(),
            });
            if let Some(i) = crate::agent_instructions::of_project(c, &self.access, &id).map_err(|e| e.to_string())? {
                out["agent_instructions"] = i;
            }
            Ok(out)
        })
    }

    fn create_project(&self, args: &Map<String, Json>) -> Result<Json, String> {
        let name = arg(args, "name").ok_or("name is required")?;
        let mut data = self.read(|c| self.project_data(c, args))?;
        data.insert("name".into(), json!(name));
        data.entry("team_ids").or_insert(json!([]));
        data.retain(|_, v| !v.is_null());
        let id = uuid::Uuid::new_v4().to_string();
        self.write(vec![Mutation { mutation_id: None, entity: "projects".into(), id: id.clone(), kind: "create".into(), data }])?;
        self.get_project(&Map::from_iter([("project".to_string(), json!(id))]))
    }

    fn update_project(&self, args: &Map<String, Json>) -> Result<Json, String> {
        let r = arg(args, "project").ok_or("project is required")?;
        let (id, data) = self.read(|c| Ok((str_of(&self.project(c, r)?, "id"), self.project_data(c, args)?)))?;
        if data.is_empty() {
            return Err("nothing to change: pass at least one field".into());
        }
        self.write(vec![Mutation { mutation_id: None, entity: "projects".into(), id: id.clone(), kind: "update".into(), data }])?;
        self.get_project(&Map::from_iter([("project".to_string(), json!(id))]))
    }

    fn milestone_data(args: &Map<String, Json>) -> Result<Map<String, Json>, String> {
        let mut d = Map::new();
        for k in ["name", "description"] {
            if let Some(v) = args.get(k) {
                d.insert(k.into(), v.clone());
            }
        }
        if let Some(v) = date_arg(args, "target_date")? {
            d.insert("target_date".into(), v);
        }
        Ok(d)
    }

    fn create_milestone(&self, args: &Map<String, Json>) -> Result<Json, String> {
        let r = arg(args, "project").ok_or("project is required")?;
        let name = arg(args, "name").ok_or("name is required")?;
        let (project, project_name) = self.read(|c| {
            let p = self.project(c, r)?;
            Ok((str_of(&p, "id"), str_of(&p, "name")))
        })?;
        let mut data = Self::milestone_data(args)?;
        data.insert("name".into(), json!(name));
        data.insert("project_id".into(), json!(project));
        data.retain(|_, v| !v.is_null());
        let id = uuid::Uuid::new_v4().to_string();
        self.write(vec![Mutation { mutation_id: None, entity: "milestones".into(), id: id.clone(), kind: "create".into(), data }])?;
        Ok(json!({ "id": id, "name": name, "project": project_name, "target_date": args.get("target_date") }))
    }

    fn update_milestone(&self, args: &Map<String, Json>) -> Result<Json, String> {
        let r = arg(args, "milestone").ok_or("milestone is required")?;
        let id = self.read(|c| {
            let by_id = self.rows(c, &schema::MILESTONES, "WHERE id = ?1", [r])?;
            let found = match (by_id.into_iter().next(), arg(args, "project")) {
                (Some(m), _) => m,
                (None, Some(p)) => {
                    let p = self.project(c, p)?;
                    self.rows(c, &schema::MILESTONES, "WHERE project_id = ?1 AND lower(name) = lower(?2)", [str_of(&p, "id"), r.to_string()])?.into_iter().next().ok_or("no milestone matches that")?
                }
                (None, None) => return Err("name the milestone's project too, or pass its id".into()),
            };
            Ok(str_of(&found, "id"))
        })?;
        let data = Self::milestone_data(args)?;
        if data.is_empty() {
            return Err("nothing to change: pass name, description or target_date".into());
        }
        self.write(vec![Mutation { mutation_id: None, entity: "milestones".into(), id: id.clone(), kind: "update".into(), data }])?;
        self.read(|c| {
            let m = self.rows(c, &schema::MILESTONES, "WHERE id = ?1", [&id])?.pop().ok_or("the milestone is gone")?;
            Ok(json!({ "id": m["id"], "name": m["name"], "description": m["description"], "target_date": m["target_date"] }))
        })
    }

    fn initiative_data(&self, c: &Connection, args: &Map<String, Json>) -> Result<Map<String, Json>, String> {
        let mut d = Map::new();
        for k in ["name", "description", "status"] {
            if let Some(v) = args.get(k) {
                d.insert(k.into(), v.clone());
            }
        }
        if let Some(o) = arg(args, "owner") {
            d.insert("owner_id".into(), json!(self.person(c, o)?));
        }
        if let Some(v) = date_arg(args, "target_date")? {
            d.insert("target_date".into(), v);
        }
        Ok(d)
    }

    fn get_initiative(&self, args: &Map<String, Json>) -> Result<Json, String> {
        let r = arg(args, "initiative").ok_or("initiative is required")?;
        self.read(|c| {
            let i = self.initiative(c, r)?;
            let id = str_of(&i, "id");
            let links = self.rows(c, &crate::initiatives::INITIATIVE_PROJECTS, "WHERE initiative_id = ?1 ORDER BY sort_order", [&id])?;
            let mut projects = vec![];
            for l in links {
                if let Some(p) = self.rows(c, &schema::PROJECTS, "WHERE id = ?1 AND deleted_at IS NULL", [str_of(&l, "project_id")])?.pop() {
                    projects.push(json!({ "name": p["name"], "status": p["status"], "health": p["health"], "target_date": p["target_date"] }));
                }
            }
            let updates = self.rows(c, &crate::initiatives::INITIATIVE_UPDATES, "WHERE initiative_id = ?1 ORDER BY created_at DESC LIMIT 3", [&id])?;
            Ok(json!({
                "id": i["id"], "identifier": i["identifier"], "name": i["name"], "description": i["description"], "status": i["status"],
                "health": i["health"], "target_date": i["target_date"], "projects": projects,
                "recent_updates": updates.iter().map(|u| json!({ "health": u["health"], "body": u["body"], "created_at": u["created_at"] })).collect::<Vec<_>>(),
            }))
        })
    }

    fn create_initiative(&self, args: &Map<String, Json>) -> Result<Json, String> {
        let name = arg(args, "name").ok_or("name is required")?;
        let mut data = self.read(|c| self.initiative_data(c, args))?;
        data.insert("name".into(), json!(name));
        data.retain(|_, v| !v.is_null());
        let id = uuid::Uuid::new_v4().to_string();
        self.write(vec![Mutation { mutation_id: None, entity: "initiatives".into(), id: id.clone(), kind: "create".into(), data }])?;
        self.get_initiative(&Map::from_iter([("initiative".to_string(), json!(id))]))
    }

    fn update_initiative(&self, args: &Map<String, Json>) -> Result<Json, String> {
        let r = arg(args, "initiative").ok_or("initiative is required")?;
        let (id, data) = self.read(|c| Ok((str_of(&self.initiative(c, r)?, "id"), self.initiative_data(c, args)?)))?;
        if data.is_empty() {
            return Err("nothing to change: pass at least one field".into());
        }
        self.write(vec![Mutation { mutation_id: None, entity: "initiatives".into(), id: id.clone(), kind: "update".into(), data }])?;
        self.get_initiative(&Map::from_iter([("initiative".to_string(), json!(id))]))
    }

    fn search_documents(&self, args: &Map<String, Json>) -> Result<Json, String> {
        let text = arg(args, "text").ok_or("text is required")?.to_lowercase();
        self.read(|c| {
            let words: Vec<&str> = text.split_whitespace().collect();
            let docs = self.rows(c, &crate::documents::DOCUMENTS, "ORDER BY updated_at DESC", [])?;
            let found: Vec<Json> = docs
                .into_iter()
                .filter(|d| {
                    let hay = format!("{} {}", d["title"].as_str().unwrap_or_default(), d["body"].as_str().unwrap_or_default()).to_lowercase();
                    words.iter().all(|w| hay.contains(w))
                })
                .take(10)
                .map(|d| json!({ "id": d["id"], "title": d["title"], "excerpt": clip(d["body"].as_str().unwrap_or_default(), 400), "updated_at": d["updated_at"] }))
                .collect();
            Ok(json!({ "documents": found }))
        })
    }
}
