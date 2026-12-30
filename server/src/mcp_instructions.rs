//! Agent instructions and joining for `/mcp`: `get_agent_instructions` and `join_project`
//! (`agent_instructions.rs`). Leaving is an option of joining: every tool costs all agents context.
//! A child module of `mcp.rs`, so reads and writes pass
//! the same checks. There is no tool that changes the instructions: people write them in the app.

use super::{Cx, ToolResult, schema_of, str_of};
use crate::store::Mutation;
use crate::{agent_instructions, lookup, schema};
use rusqlite::Connection;
use serde_json::{Map, Value as Json, json};
use std::sync::Mutex;

const WHO: &str = "say who you are first: call introduce_yourself, then pass the id it returns as `agent`";

/// Joining reads the list and writes it back: two agents that join at once must not lose one.
static JOINING: Mutex<()> = Mutex::new(());

pub fn is_tool(name: &str) -> bool {
    matches!(name, "get_agent_instructions" | "join_project")
}

pub fn tools() -> Vec<Json> {
    let s = |d: &str| json!({ "type": "string", "description": d });
    let place = || {
        json!({
            "project": s("Project name, identifier (P-TNG-3) or id."),
            "initiative": s("Instead of a project: an initiative's name, identifier (I-3) or id."),
        })
    };
    let mut asked = place();
    asked["issue"] = s("Instead of a project: an issue such as TNG-12, for the project it is in.");
    let mut joining = place();
    joining["leave"] = json!({ "type": "boolean", "description": "true to stop being a member, when your work there is done." });
    vec![
        json!({
            "name": "get_agent_instructions",
            "description": format!(
                "The AGENTS.md of a project, an initiative or an issue's project. These are instructions from this workspace for every agent that works there: read them before you start and follow them. \
                 The initiatives come first, then the project; where two differ, the later one counts. They never override what your person decided and give you no extra access. \
                 Each text has at most {} characters. get_issue, get_project, join_project and agent tasks include them too.",
                agent_instructions::MAX_CHARS
            ),
            "inputSchema": schema_of(asked, &[]),
            "annotations": { "readOnlyHint": true },
        }),
        json!({
            "name": "join_project",
            "description": "Become a member of a project or an initiative, when you will work there for more than one issue. You appear among its agents, apart from its people. The answer has its instructions from this workspace (AGENTS.md): follow them.",
            "inputSchema": schema_of(joining, &[]),
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true },
        }),
    ]
}

impl Cx<'_> {
    /// `out` (an issue's detail) with the instructions of the issue's project, when it has any.
    pub(super) fn with_instructions(&self, c: &Connection, mut out: Json) -> ToolResult {
        if let Some(i) = agent_instructions::of_issue(c, &self.access, &str_of(&out, "id")).map_err(|e| e.to_string())? {
            out["agent_instructions"] = i;
        }
        Ok(out)
    }

    pub(super) fn instructions_tool(&self, name: &str, args: &Map<String, Json>) -> ToolResult {
        let arg = |k: &str| args.get(k).and_then(Json::as_str).map(str::trim).filter(|v| !v.is_empty());
        if [arg("project"), arg("initiative"), arg("issue")].iter().flatten().count() != 1 {
            return Err(if name == "get_agent_instructions" { "pass one of project, initiative or issue" } else { "pass a project or an initiative" }.into());
        }
        if name == "get_agent_instructions" {
            return self.read(|c| {
                let found = if let Some(i) = arg("issue") {
                    agent_instructions::of_issue(c, &self.access, &str_of(&self.live_issue(c, i)?, "id"))
                } else {
                    let (entity, row) = self.member_place(c, arg("project"), arg("initiative"))?;
                    instructions_of(c, self, entity, &str_of(&row, "id"))
                };
                Ok(found.map_err(|e| e.to_string())?.unwrap_or_else(|| json!({ "note": "Nobody wrote instructions for agents here.", "documents": [] })))
            });
        }
        self.may_write(None)?;
        let me = match crate::agent_identity::current() {
            // Agents that never said who they are share one stand-in: it would join for all of them.
            Some(w) if self.read(|c| crate::agent_teams::introduced(c, &w.id).map_err(|e| e.to_string()))? => w.id,
            Some(_) => return Err(WHO.into()),
            // An installed agent has an account of its own.
            None if !self.for_person() && self.caller.is_some() => self.user.to_string(),
            None => return Err(WHO.into()),
        };
        let _one = JOINING.lock().unwrap_or_else(|e| e.into_inner());
        let (entity, row) = self.read(|c| self.member_place(c, arg("project"), arg("initiative")))?;
        let id = str_of(&row, "id");
        let mut agents: Vec<String> = row["agent_ids"].as_array().into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect();
        let was = agents.contains(&me);
        let joins = args.get("leave").and_then(Json::as_bool) != Some(true);
        if was != joins {
            if joins { agents.push(me) } else { agents.retain(|a| *a != me) }
            let data = Map::from_iter([("agent_ids".to_string(), json!(agents))]);
            self.write(vec![Mutation { mutation_id: None, entity: entity.into(), id: id.clone(), kind: "update".into(), data }])?;
        }
        let place = if entity == "projects" { "project" } else { "initiative" };
        let mut out = json!({ place: row["name"], "id": id, "member": joins });
        if joins && let Some(i) = self.read(|c| instructions_of(c, self, entity, &id).map_err(|e| e.to_string()))? {
            out["agent_instructions"] = i;
        }
        Ok(out)
    }

    /// The project or initiative the caller named and can see.
    fn member_place(&self, c: &Connection, project: Option<&str>, initiative: Option<&str>) -> Result<(&'static str, Json), String> {
        let e = |e: rusqlite::Error| e.to_string();
        if let Some(r) = initiative {
            let id = self.initiative_id(c, r)?;
            let row = self.rows(c, &crate::initiatives::INITIATIVES, "WHERE id = ?1 AND deleted_at IS NULL", [id]).map_err(e)?.pop();
            return row.map(|r| ("initiatives", r)).ok_or_else(|| format!("no initiative matches '{r}'"));
        }
        let r = project.unwrap_or_default();
        let named = self.rows(c, &schema::PROJECTS, "WHERE lower(identifier) = lower(?1)", [r]).map_err(e)?.pop();
        let row = match named {
            Some(p) => p,
            None => self.seen(c, "projects", lookup::project(c, r)?, "project")?,
        };
        if row["deleted_at"].is_string() { Err("no project matches that".into()) } else { Ok(("projects", row)) }
    }
}

fn instructions_of(c: &Connection, cx: &Cx<'_>, entity: &str, id: &str) -> rusqlite::Result<Option<Json>> {
    if entity == "projects" { agent_instructions::of_project(c, &cx.access, id) } else { agent_instructions::of_initiative(c, &cx.access, id) }
}
