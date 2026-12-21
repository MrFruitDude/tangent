//! Who gets triage suggestions and how (AI-45, AI-46, AI-48).
//!
//! - Workspace (`triage_ai_workspace`, one row): an admin turns suggestions on for every team,
//!   and may add workspace-wide guidance.
//! - Team (`triage_ai_teams`): each value is an override, `NULL` (or a missing property) meaning
//!   "as the parent team says". `enabled` false opts the team out; `scope` `team` limits
//!   suggestions to the team and its sub-teams ("Include suggestions from"); `guidance` is extra
//!   instructions; `behaviours` maps a property (`team`, `project`, `assignee`, `label`) to
//!   `{mode, values}`, where `mode` is `show`, `hide` or `auto_apply` and `values` maps value ids
//!   to their own mode (a rule narrowed to those values; every other value follows `mode`).
//! - Sub-teams inherit each setting from the nearest team above that sets it, property by
//!   property; a team with no override anywhere above gets `show`, opted in, all teams.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};

pub const PROPERTIES: &[&str] = &["team", "project", "assignee", "label"];
pub const MODES: &[&str] = &["show", "hide", "auto_apply"];
pub const SCOPES: &[&str] = &["workspace", "team"];
pub const GUIDANCE_LIMIT: usize = 2000;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS triage_ai_workspace (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            enabled INTEGER NOT NULL DEFAULT 0,
            enabled_ms INTEGER,
            guidance TEXT NOT NULL DEFAULT '',
            updated_ms INTEGER
        );
        CREATE TABLE IF NOT EXISTS triage_ai_teams (
            team_id TEXT PRIMARY KEY,
            enabled INTEGER,
            scope TEXT,
            guidance TEXT NOT NULL DEFAULT '',
            behaviours TEXT NOT NULL DEFAULT '{}',
            updated_ms INTEGER
        );",
    )
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Workspace {
    pub enabled: bool,
    pub enabled_ms: Option<i64>,
    pub guidance: String,
}

pub fn workspace(conn: &Connection) -> rusqlite::Result<Workspace> {
    Ok(conn
        .query_row("SELECT enabled, enabled_ms, guidance FROM triage_ai_workspace WHERE id = 1", [], |r| Ok(Workspace { enabled: r.get(0)?, enabled_ms: r.get(1)?, guidance: r.get(2)? }))
        .optional()?
        .unwrap_or_default())
}

pub fn set_workspace(conn: &Connection, enabled: Option<bool>, guidance: Option<&str>, now: i64) -> rusqlite::Result<Workspace> {
    let mut w = workspace(conn)?;
    if let Some(on) = enabled {
        if on && !w.enabled {
            w.enabled_ms = Some(now);
        }
        w.enabled = on;
    }
    if let Some(g) = guidance {
        w.guidance = g.trim().to_string();
    }
    conn.execute(
        "INSERT INTO triage_ai_workspace (id, enabled, enabled_ms, guidance, updated_ms) VALUES (1, ?1, ?2, ?3, ?4)
         ON CONFLICT (id) DO UPDATE SET enabled = excluded.enabled, enabled_ms = excluded.enabled_ms, guidance = excluded.guidance, updated_ms = excluded.updated_ms",
        params![w.enabled, w.enabled_ms, w.guidance, now],
    )?;
    Ok(w)
}

/// One team's own overrides.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TeamOverrides {
    pub enabled: Option<bool>,
    pub scope: Option<String>,
    pub guidance: String,
    pub behaviours: Map<String, Json>,
}

pub fn team(conn: &Connection, team: &str) -> rusqlite::Result<TeamOverrides> {
    Ok(conn
        .query_row("SELECT enabled, scope, guidance, behaviours FROM triage_ai_teams WHERE team_id = ?1", [team], |r| {
            let b: String = r.get(3)?;
            Ok(TeamOverrides {
                enabled: r.get(0)?,
                scope: r.get(1)?,
                guidance: r.get(2)?,
                behaviours: serde_json::from_str::<Json>(&b).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default(),
            })
        })
        .optional()?
        .unwrap_or_default())
}

pub fn save_team(conn: &Connection, team_id: &str, t: &TeamOverrides, now: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO triage_ai_teams (team_id, enabled, scope, guidance, behaviours, updated_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (team_id) DO UPDATE SET enabled = excluded.enabled, scope = excluded.scope, guidance = excluded.guidance, behaviours = excluded.behaviours, updated_ms = excluded.updated_ms",
        params![team_id, t.enabled, t.scope, t.guidance, Json::Object(t.behaviours.clone()).to_string(), now],
    )?;
    Ok(())
}

/// Check one property's behaviour as a client sent it: `{mode, values?}`.
pub fn valid_behaviour(v: &Json) -> Result<Json, String> {
    let mode = v["mode"].as_str().ok_or("each behaviour needs a mode")?;
    if !MODES.contains(&mode) {
        return Err(format!("mode must be one of {}", MODES.join(", ")));
    }
    let mut values = Map::new();
    if let Some(map) = v.get("values").filter(|x| !x.is_null()) {
        let map = map.as_object().ok_or("values must map value ids to a mode")?;
        if map.len() > 100 {
            return Err("at most 100 values per rule".into());
        }
        for (id, m) in map {
            let m = m.as_str().filter(|m| MODES.contains(m)).ok_or_else(|| format!("value {id}: mode must be one of {}", MODES.join(", ")))?;
            values.insert(id.clone(), json!(m));
        }
    }
    Ok(json!({"mode": mode, "values": values}))
}

/// What applies to a team once inheritance is worked out, with where each part came from.
#[derive(Clone, Debug)]
pub struct Effective {
    pub workspace_enabled: bool,
    pub enabled: bool,
    /// The team whose override decided `enabled` (`None`: nobody opted out).
    pub enabled_from: Option<String>,
    pub scope: String,
    pub scope_from: Option<String>,
    /// Property → (`{mode, values}`, the team it came from or `None` for the default).
    pub behaviours: Vec<(String, Json, Option<String>)>,
    /// Guidance, most local first: (level, team id or `None` for the workspace, text).
    pub guidance: Vec<(String, Option<String>, String)>,
}

impl Effective {
    pub fn behaviour(&self, property: &str) -> &Json {
        static SHOW: std::sync::OnceLock<Json> = std::sync::OnceLock::new();
        self.behaviours.iter().find(|(p, _, _)| p == property).map(|(_, b, _)| b).unwrap_or_else(|| SHOW.get_or_init(|| json!({"mode": "show", "values": {}})))
    }

    /// The mode for one value of a property: its own narrowed rule, else the property's mode.
    pub fn mode_for(&self, property: &str, value: &str) -> String {
        let b = self.behaviour(property);
        b["values"][value].as_str().or(b["mode"].as_str()).unwrap_or("show").to_string()
    }

    /// Whether any value of the property can still be suggested.
    pub fn property_visible(&self, property: &str) -> bool {
        let b = self.behaviour(property);
        b["mode"].as_str() != Some("hide") || b["values"].as_object().is_some_and(|m| m.values().any(|v| v.as_str() != Some("hide")))
    }

    pub fn json(&self, conn: &Connection) -> Json {
        let name = |t: &Option<String>| -> Json {
            match t {
                Some(id) => conn.query_row("SELECT name FROM teams WHERE id = ?1", [id], |r| r.get::<_, String>(0)).map(Json::from).unwrap_or(Json::Null),
                None => Json::Null,
            }
        };
        json!({
            "workspace_enabled": self.workspace_enabled,
            "enabled": self.enabled,
            "enabled_from": self.enabled_from, "enabled_from_name": name(&self.enabled_from),
            "scope": self.scope,
            "scope_from": self.scope_from, "scope_from_name": name(&self.scope_from),
            "behaviours": self.behaviours.iter().map(|(p, b, from)| (p.clone(), json!({"mode": b["mode"], "values": b["values"], "from": from, "from_name": name(from)}))).collect::<Map<_, _>>(),
            "guidance": self.guidance.iter().map(|(level, team, text)| json!({"level": level, "team_id": team, "text": text})).collect::<Vec<_>>(),
        })
    }
}

pub fn effective(conn: &Connection, team_id: &str) -> rusqlite::Result<Effective> {
    let w = workspace(conn)?;
    // The team, then its parents nearest first.
    let mut chain = vec![team_id.to_string()];
    chain.extend(crate::subteams::ancestors(conn, team_id)?);
    let overrides: Vec<(String, TeamOverrides)> = chain.iter().map(|t| Ok((t.clone(), team(conn, t)?))).collect::<rusqlite::Result<_>>()?;
    let enabled_at = overrides.iter().find(|(_, o)| o.enabled.is_some());
    let scope_at = overrides.iter().find(|(_, o)| o.scope.is_some());
    let behaviours = PROPERTIES
        .iter()
        .map(|p| match overrides.iter().find(|(_, o)| o.behaviours.get(*p).is_some_and(|b| !b.is_null())) {
            Some((t, o)) => (p.to_string(), o.behaviours[*p].clone(), Some(t.clone())),
            None => (p.to_string(), json!({"mode": "show", "values": {}}), None),
        })
        .collect();
    let mut guidance = vec![];
    for (i, (t, o)) in overrides.iter().enumerate() {
        if !o.guidance.trim().is_empty() {
            let level = if i == 0 { "team" } else { "parent team" };
            guidance.push((level.to_string(), Some(t.clone()), o.guidance.clone()));
        }
    }
    if !w.guidance.trim().is_empty() {
        guidance.push(("workspace".to_string(), None, w.guidance.clone()));
    }
    let team_on = enabled_at.and_then(|(_, o)| o.enabled).unwrap_or(true);
    Ok(Effective {
        workspace_enabled: w.enabled,
        enabled: w.enabled && team_on,
        enabled_from: enabled_at.filter(|(_, o)| o.enabled == Some(false)).map(|(t, _)| t.clone()),
        scope: scope_at.and_then(|(_, o)| o.scope.clone()).unwrap_or_else(|| "workspace".into()),
        scope_from: scope_at.map(|(t, _)| t.clone()),
        behaviours,
        guidance,
    })
}

/// Whether `user` may change `team`'s suggestion settings: whoever may change the team's
/// settings (admins and team owners; members too unless the team keeps settings to owners).
pub fn may_manage_team(conn: &Connection, user: &str, team: &str) -> rusqlite::Result<bool> {
    if crate::teams::manages(conn, team, user)? {
        return Ok(!user.is_empty());
    }
    let role = crate::auth::role_of(conn, user)?;
    if role.as_deref().is_none_or(|r| r == "guest") {
        return Ok(false);
    }
    let owner_only: bool = conn.query_row("SELECT COALESCE(owner_only_config, 0) = 1 FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional()?.unwrap_or(true);
    Ok(!owner_only && crate::access::is_team_member(conn, team, user)?)
}
