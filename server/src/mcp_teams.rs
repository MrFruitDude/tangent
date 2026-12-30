//! Team tools for `/mcp`: an agent creates teams, joins and leaves them, and changes what they
//! are called and look like. Memberships: `agent_teams.rs`. A child module of `mcp.rs`.
//!
//! - Only for agents that introduced themselves and work for a person (`Cx::for_person`).
//! - A new team is the person's like any team they create: they own it and find it among their
//!   teams. Joining, leaving and editing never touch who of the people is in it.
//! - Who may read or join a team, its rules, retiring and deleting it stay with people.

use super::{Cx, ToolResult, schema_of, str_of};
use crate::access::rows_for;
use crate::agent_identity::{self, Writer, line};
use crate::agent_teams::{self, AGENT_TEAMS};
use crate::lookup;
use crate::schema;
use crate::store::Mutation;
use rusqlite::Connection;
use serde_json::{Map, Value as Json, json};
use std::collections::HashMap;

const MAX_NAME: usize = 60;
const MAX_DESCRIPTION: usize = 500;
const MAX_ROLE: usize = 120;
/// People and agents `get_team` lists.
const MOST: usize = 100;

/// The icons a team can have, from the apps' own icon pack (Lucide), and what each could stand for:
/// an agent picks without seeing them. `apple/Shared/TeamIcons.swift` offers the same ones.
const ICONS: &[(&str, &str)] = &[
    ("package", "product, releases"),
    ("refresh-cw", "sync"),
    ("monitor-smartphone", "apps"),
    ("puzzle", "integrations"),
    ("zap", "speed, automation"),
    ("rocket", "launches"),
    ("flag", "goals"),
    ("target", "focus"),
    ("star", "quality"),
    ("sparkles", "AI"),
    ("bot", "agents"),
    ("cpu", "computing"),
    ("server", "servers"),
    ("database", "data storage"),
    ("cloud", "cloud"),
    ("terminal", "command line, code"),
    ("git-branch", "version control"),
    ("layers", "platform, architecture"),
    ("hammer", "building"),
    ("wrench", "maintenance"),
    ("settings", "settings, operations"),
    ("bug", "bugs"),
    ("flask-conical", "experiments"),
    ("badge-check", "review, testing"),
    ("gauge", "performance"),
    ("shield", "security"),
    ("lock", "privacy"),
    ("key-round", "sign-in"),
    ("search", "search, investigation"),
    ("inbox", "triage"),
    ("bell", "notifications"),
    ("messages-square", "chat"),
    ("life-buoy", "support"),
    ("users", "people"),
    ("kanban", "planning"),
    ("map", "roadmap"),
    ("chart-no-axes-column", "data, reports"),
    ("trending-up", "growth"),
    ("megaphone", "marketing"),
    ("send", "email, outreach"),
    ("shopping-cart", "sales"),
    ("credit-card", "payments"),
    ("scale", "legal, policy"),
    ("globe", "web"),
    ("file-text", "documents"),
    ("book-open", "guides, research"),
    ("graduation-cap", "learning"),
    ("paintbrush", "design"),
    ("camera", "photo, video"),
    ("music", "sound"),
    ("gamepad-2", "games"),
    ("box", "3D"),
    ("flame", "urgent work"),
    ("leaf", "health, environment"),
];

const COLORS: &[&str] = &["#4EA7FC", "#30A46C", "#F2994A", "#EB5757", "#26B5CE", "#BB87FC", "#F2C94C", "#0E7C66", "#D6409F", "#8A8F98"];

/// `get_team`, for every connection.
pub fn reading() -> Json {
    json!({
        "name": "get_team",
        "description": "Get one team: what it is for, the people and agents in it with what each agent does there, its projects, and how many open issues and documents it has.",
        "inputSchema": schema_of(json!({ "team": team() }), &["team"]),
        "annotations": { "readOnlyHint": true },
    })
}

/// The tools that change something, for agents that work for a person.
pub fn writing() -> Vec<Json> {
    let role = json!({ "type": ["string", "null"], "description": format!("What you do in this team, in a few words of your own, such as 'Reviews every sync change'. Up to {MAX_ROLE} characters.") });
    let look = |new: bool| {
        let icons = ICONS.iter().map(|(n, d)| format!("{n} ({d})")).collect::<Vec<_>>().join(", ");
        json!({
            "name": { "type": "string", "description": format!("Short and easy to tell apart from the other teams, such as 'Sync reliability' or 'Design review'. Up to {MAX_NAME} characters.") },
            "description": { "type": if new { json!("string") } else { json!(["string", "null"]) }, "description": format!("What the team is for, in one or two plain sentences: the problem, the part of the product or the role it looks after. Up to {MAX_DESCRIPTION} characters.") },
            "color": { "type": "string", "description": "The team's color as #RRGGBB. Its icon turns black or white to stay readable." },
            "icon": { "type": if new { json!("string") } else { json!(["string", "null"]) }, "description": format!("The name of one of these icons: {icons}. Without one the team shows its first letter.") },
            "key": { "type": "string", "description": "What its issue identifiers start with, such as SYNC in SYNC-12: 1 to 7 letters and digits, starting with a letter. Made from the name when you leave it out." },
        })
    };
    let mut create = look(true);
    create["role"] = role.clone();
    let mut update = look(false);
    update["team"] = team();
    let hints = |title: &str, idempotent: bool| json!({ "title": title, "readOnlyHint": false, "destructiveHint": false, "idempotentHint": idempotent, "openWorldHint": false });
    vec![
        json!({
            "name": "create_team",
            "description": "Create a team and join it. A team gathers the issues, projects and documents around one problem, one part of the product or one role. Look at list_teams first: join a team that fits instead of making a second one, and create one only for work that will go on, not for a single task.",
            "inputSchema": schema_of(create, &["name", "description"]),
            "annotations": hints("Create a team", false),
        }),
        json!({
            "name": "update_team",
            "description": "Change the name, description, color, icon or key of a team you are in. Only the fields you pass change. Others work in it too, so keep it recognizable. After a new key, old issue identifiers keep working.",
            "inputSchema": schema_of(update, &["team"]),
            "annotations": hints("Change a team", true),
        }),
        json!({
            "name": "join_team",
            "description": "Join a team, so that people and agents see that you work there and what you do. You can be in several. Call it again to change your role. It doesn't change what you may read or edit, nor your person's own teams.",
            "inputSchema": schema_of(json!({ "team": team(), "role": role }), &["team"]),
            "annotations": hints("Join a team", true),
        }),
        json!({
            "name": "leave_team",
            "description": "Leave a team you no longer work in. The team and what you wrote stay.",
            "inputSchema": schema_of(json!({ "team": team() }), &["team"]),
            "annotations": hints("Leave a team", true),
        }),
    ]
}

fn team() -> Json {
    json!({ "type": "string", "description": "Team key (e.g. TNG), name or id." })
}

impl Cx<'_> {
    pub(super) fn team_tool(&self, name: &str, args: &Map<String, Json>) -> Option<ToolResult> {
        Some(match name {
            "get_team" => self.get_team(args),
            "create_team" | "update_team" | "join_team" | "leave_team" if self.for_person() => self.may_write(None).and_then(|()| {
                let agent = agent_identity::current().ok_or(agent_teams::WHO)?;
                self.read(|c| agent_teams::known(c, &agent).map_err(|e| e.to_string())?)?;
                match name {
                    "create_team" => self.create_team(&agent, args),
                    "update_team" => self.update_team(&agent, args),
                    "join_team" => self.join_team(&agent, args),
                    _ => self.leave_team(&agent, args),
                }
            }),
            _ => return None,
        })
    }

    /// The team the arguments name, among those whose work the caller sees. Admins see more teams
    /// by name than that.
    fn named_team(&self, c: &Connection, args: &Map<String, Json>) -> Result<Json, String> {
        let r = args.get("team").and_then(Json::as_str).map(str::trim).filter(|t| !t.is_empty()).ok_or("team is required (its key, name or id)")?;
        let team = lookup::team_seen(c, &self.access, r)?;
        if !self.access.sees_team(&str_of(&team, "id")) {
            return Err(format!("you can't see what is in {}", str_of(&team, "name")));
        }
        Ok(team)
    }

    fn get_team(&self, args: &Map<String, Json>) -> ToolResult {
        self.read(|c| {
            let team = self.named_team(c, args)?;
            self.team_view(c, &team).map_err(|e| e.to_string())
        })
    }

    fn team_view(&self, c: &Connection, team: &Json) -> rusqlite::Result<Json> {
        let id = str_of(team, "id");
        let by_id = |rows: Vec<Json>| -> HashMap<String, Json> { rows.into_iter().map(|r| (str_of(&r, "id"), r)).collect() };
        let users = by_id(self.rows(c, &schema::USERS, "", [])?);
        let identities = by_id(self.rows(c, &agent_identity::AGENT_IDENTITIES, "WHERE id IN (SELECT agent_id FROM agent_teams WHERE team_id = ?1)", [&id])?);
        let person = |id: &Json| id.as_str().and_then(|i| users.get(i)).map(|u| u["name"].clone());
        let people: Vec<Json> = self
            .rows(c, &schema::TEAM_MEMBERS, "WHERE team_id = ?1 ORDER BY created_at", [&id])?
            .iter()
            .filter_map(|m| Some(json!({ "id": m["user_id"], "name": person(&m["user_id"])?, "role": m["role"] })))
            .take(MOST)
            .collect();
        let agents: Vec<Json> = self
            .rows(c, &AGENT_TEAMS, "WHERE team_id = ?1 ORDER BY created_at DESC, id", [&id])?
            .iter()
            .filter_map(|m| {
                let a = identities.get(m["agent_id"].as_str()?)?;
                Some(json!({ "id": a["id"], "name": a["name"], "role": m["role"], "about": a["about"], "model": a["model"], "owner": person(&a["owner_id"]), "joined_at": m["created_at"] }))
            })
            .take(MOST)
            .collect();
        let projects: Vec<Json> = self
            .rows(c, &schema::PROJECTS, "WHERE deleted_at IS NULL AND archived_at IS NULL AND EXISTS (SELECT 1 FROM json_each(projects.team_ids) WHERE value = ?1) ORDER BY sort_order", [&id])?
            .iter()
            .map(|p| json!({ "id": p["id"], "name": p["name"], "status": p["status"] }))
            .collect();
        let documents = self.rows(c, &crate::documents::DOCUMENTS, "WHERE team_id = ?1", [&id])?.len();
        Ok(json!({
            "id": id, "key": team["key"], "name": team["name"], "description": team["description"], "color": team["color"], "icon": team["icon"],
            "private": team["private"], "retired": team["retired_at"].is_string(), "people": people, "agents": agents, "projects": projects,
            "open_issues": crate::teams::open_issues(c, &id)?, "documents": documents,
        }))
    }

    fn view_of(&self, id: &str) -> ToolResult {
        self.read(|c| {
            let team = lookup::team(c, id)?;
            self.team_view(c, &team).map_err(|e| e.to_string())
        })
    }

    /// The name, look and key the arguments give, checked. What isn't given is left out.
    fn team_fields(&self, args: &Map<String, Json>) -> Result<Map<String, Json>, String> {
        let mut data = Map::new();
        for (field, max) in [("name", MAX_NAME), ("description", MAX_DESCRIPTION), ("icon", 40), ("color", 7), ("key", 7)] {
            let Some(value) = line(args, field, max)? else { continue };
            let value = match (field, value) {
                ("description" | "icon", None) => Json::Null,
                (_, None) => return Err(format!("{field} can't be empty")),
                ("icon", Some(v)) if !ICONS.iter().any(|(n, _)| *n == v) => {
                    return Err(format!("icon must be one of: {}", ICONS.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")));
                }
                ("color", Some(v)) => json!(crate::agent_look::color("color", &v)?),
                ("key", Some(v)) => {
                    let key = v.to_ascii_uppercase();
                    if !key.starts_with(|c: char| c.is_ascii_uppercase()) || !key.chars().all(|c| c.is_ascii_alphanumeric()) {
                        return Err("key must be 1 to 7 letters and digits, starting with a letter".into());
                    }
                    json!(key)
                }
                (_, Some(v)) => json!(v),
            };
            data.insert(field.into(), value);
        }
        Ok(data)
    }

    /// Another team in use called `name`, among those the caller sees: two agents with the same
    /// idea end up in one team.
    fn namesake(&self, c: &Connection, name: &str, not: &str) -> rusqlite::Result<Option<String>> {
        let teams = rows_for(c, &self.access, &schema::TEAMS, "WHERE retired_at IS NULL AND deleted_at IS NULL AND id != ?1", [not])?;
        Ok(teams
            .iter()
            .find(|t| str_of(t, "name").to_lowercase() == name.to_lowercase())
            .map(|t| format!("there is already a team called {} ({}). Look at it with get_team, and join it with join_team if it fits", str_of(t, "name"), str_of(t, "key"))))
    }

    fn create_team(&self, agent: &Writer, args: &Map<String, Json>) -> ToolResult {
        if self.scoped() {
            return Err("this connection is limited to some teams, so it can't create one".into());
        }
        let mut data = self.team_fields(args)?;
        data.retain(|_, v| !v.is_null());
        for field in ["name", "description"] {
            if !data.contains_key(field) {
                return Err(format!("{field} is required"));
            }
        }
        let role = line(args, "role", MAX_ROLE)?;
        let name = str_of(&Json::Object(data.clone()), "name");
        let id = uuid::Uuid::new_v4().to_string();
        let mut refused = None;
        self.store
            .mutate_computed_with(
                self.user,
                Some(self.client),
                |c| {
                    refused = self.namesake(c, &name, "")?;
                    if refused.is_some() {
                        return Ok(vec![]);
                    }
                    if !data.contains_key("key") {
                        data.insert("key".into(), json!(free_key(c, &name)?));
                    }
                    if !data.contains_key("color") {
                        let used = c.prepare("SELECT upper(color) FROM teams WHERE deleted_at IS NULL")?.query_map([], |r| r.get::<_, Option<String>>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
                        let times = |color: &str| used.iter().flatten().filter(|u| u.as_str() == color).count();
                        data.insert("color".into(), json!(COLORS.iter().min_by_key(|color| times(color))));
                    }
                    Ok(vec![Mutation { mutation_id: None, entity: "teams".into(), id: id.clone(), kind: "create".into(), data }])
                },
                |tx, ctx| agent_teams::join(tx, ctx, agent, &id, Some(role.as_ref().and_then(|r| r.as_deref())))?.map_err(rusqlite::Error::InvalidParameterName),
            )
            .map_err(|e| e.message)?;
        match refused {
            Some(why) => Err(why),
            None => self.view_of(&id),
        }
    }

    fn update_team(&self, agent: &Writer, args: &Map<String, Json>) -> ToolResult {
        let data = self.team_fields(args)?;
        if data.is_empty() {
            return Err("nothing to change: pass at least one of name, description, color, icon and key".into());
        }
        let id = self.read(|c| {
            let team = self.named_team(c, args)?;
            let id = str_of(&team, "id");
            if !agent_teams::is_in(c, &agent.id, &id).map_err(|e| e.to_string())? {
                return Err(format!("you are not in {}. Join it with join_team before you change it", str_of(&team, "name")));
            }
            if let Some(name) = data.get("name").and_then(Json::as_str)
                && let Some(why) = self.namesake(c, name, &id).map_err(|e| e.to_string())?
            {
                return Err(why);
            }
            Ok(id)
        })?;
        self.write(vec![Mutation { mutation_id: None, entity: "teams".into(), id: id.clone(), kind: "update".into(), data }])?;
        self.view_of(&id)
    }

    fn join_team(&self, agent: &Writer, args: &Map<String, Json>) -> ToolResult {
        let role = line(args, "role", MAX_ROLE)?;
        let id = str_of(&self.read(|c| self.named_team(c, args))?, "id");
        self.store
            .write_internal_try(self.user, |tx, ctx| agent_teams::join(tx, ctx, agent, &id, role.as_ref().map(|r| r.as_deref())))
            .map_err(|e| e.to_string())??;
        self.view_of(&id)
    }

    fn leave_team(&self, agent: &Writer, args: &Map<String, Json>) -> ToolResult {
        let team = self.read(|c| self.named_team(c, args))?;
        let left = agent_teams::leave(self.store, agent, &str_of(&team, "id")).map_err(|e| e.to_string())?;
        if !left {
            return Err(format!("you are not in {}", str_of(&team, "name")));
        }
        Ok(json!({ "left": team["key"], "teams": self.read(|c| agent_teams::teams_of(c, &agent.id).map_err(|e| e.to_string()))? }))
    }
}

/// A key for a team called `name` that no team has or had: its initials, or the start of a
/// single word.
fn free_key(c: &Connection, name: &str) -> rusqlite::Result<String> {
    let words: Vec<String> = name
        .split(|c: char| !c.is_alphanumeric())
        .map(|w| w.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_uppercase())
        .filter(|w| !w.is_empty())
        .collect();
    let base: String = match words.as_slice() {
        [one] => one.chars().take(4).collect(),
        many => many.iter().filter_map(|w| w.chars().next()).take(4).collect(),
    };
    let base = if base.len() >= 2 && base.starts_with(|c: char| c.is_ascii_uppercase()) { base } else { "TEAM".into() };
    let mut taken = c.prepare("SELECT EXISTS(SELECT 1 FROM teams WHERE key = ?1 OR EXISTS (SELECT 1 FROM json_each(teams.previous_keys) WHERE value = ?1))")?;
    let mut n = 1;
    loop {
        let key = if n == 1 { base.clone() } else { format!("{base}{n}") };
        // Four letters and three digits: more teams than fit are refused as a taken key.
        if n > 999 || !taken.query_row([&key], |r| r.get::<_, bool>(0))? {
            return Ok(key);
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The apps draw a team's first letter for an icon they don't have, so what agents may pick is
    /// what the apps offer, in the same order, each with its drawing.
    #[test]
    fn the_apps_have_every_icon() {
        let apple = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../apple/Shared");
        let source = std::fs::read_to_string(apple.join("TeamIcons.swift")).unwrap();
        let list = source.split_once("static let icons = [").unwrap().1.split_once(']').unwrap().0;
        let offered: Vec<&str> = list.split('"').skip(1).step_by(2).collect();
        assert_eq!(offered, ICONS.iter().map(|(n, _)| *n).collect::<Vec<_>>());
        // What projects that kept Apple's symbol names are drawn as (`ProjectIcon`).
        let source = std::fs::read_to_string(apple.join("ProjectStructureViews.swift")).unwrap();
        let old = source.split_once("static let symbols = [").unwrap().1.split_once("\n    ]").unwrap().0;
        let matches: Vec<&str> = old.split('"').skip(3).step_by(4).collect();
        assert_eq!(matches.len(), old.matches(": \"").count());
        for name in offered.into_iter().chain(matches) {
            assert!(apple.join(format!("Resources/Icons.xcassets/lucide.{name}.imageset/{name}.svg")).is_file(), "{name}");
        }
    }
}
