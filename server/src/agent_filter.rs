//! The filter that the board of working agents (agent_board.rs), the activity feed and its graph
//! (agent_activity.rs) share. It runs here because all three can be large.
//!
//! Every key can be given more than once: values of one key are alternatives, different keys all
//! have to match.
//!
//! - `agent`: a profile's id, or an installed agent's user id. `owner`: whose agent it is.
//!   `agent_team`: a team the agent is in. `machine`: the computer, as the agent names it.
//! - `runs`: a JSON list `[harness, provider, model]` as in the profile, null for what it didn't
//!   say. The apps group these under one logo and one short name (AgentProvider.swift), so they
//!   send all that belong to what was picked.
//! - `state`: working, waiting, idle or closed: what the agent is doing now.
//! - `project`, `team`: what the work is on.
//! - `q`: words in the agent's name, in the title of what it worked on, or in what it wrote.

use crate::access::Access;
use crate::lookup;
use rusqlite::{Connection, ToSql};
use serde_json::json;
use std::collections::{HashMap, HashSet};

const MOST_VALUES: usize = 500;
const LONGEST_TEXT: usize = 200;
const DAY: i64 = 86_400_000;

pub type Pairs = Vec<(String, String)>;

#[derive(Default, Clone, Debug, PartialEq)]
pub struct Filter {
    pub agents: HashSet<String>,
    pub owners: HashSet<String>,
    pub agent_teams: HashSet<String>,
    pub machines: HashSet<String>,
    pub runs: HashSet<[Option<String>; 3]>,
    pub states: HashSet<String>,
    pub projects: HashSet<String>,
    pub teams: HashSet<String>,
    pub text: Option<String>,
}

/// An agent as the filter sees it.
#[derive(Clone, Debug)]
pub struct Agent {
    /// A profile's id, or an installed agent's user id.
    pub who: String,
    pub installed: bool,
    pub owner: Option<String>,
    pub name: String,
    pub runs: [Option<String>; 3],
    pub machine: Option<String>,
    pub teams: Vec<String>,
    /// False for the stand-in that agents nobody can tell apart share.
    pub one: bool,
    /// When its profile last changed. Empty for an installed agent.
    pub updated: String,
}

impl Filter {
    pub fn read(pairs: &[(String, String)]) -> Result<Filter, String> {
        let mut f = Filter::default();
        if pairs.len() > MOST_VALUES {
            return Err(format!("a filter can have at most {MOST_VALUES} values"));
        }
        for (key, value) in pairs {
            let set = match key.as_str() {
                "agent" => &mut f.agents,
                "owner" => &mut f.owners,
                "agent_team" => &mut f.agent_teams,
                "machine" => &mut f.machines,
                "project" => &mut f.projects,
                "team" => &mut f.teams,
                "state" => {
                    if !["working", "waiting", "idle", "closed"].contains(&value.as_str()) {
                        return Err("state must be working, waiting, idle or closed".into());
                    }
                    &mut f.states
                }
                "runs" => {
                    f.runs.insert(serde_json::from_str(value).map_err(|_| "runs must be a list such as [\"Codex\",\"OpenAI\",\"GPT-6\"]")?);
                    continue;
                }
                "q" => {
                    let text = value.split_whitespace().collect::<Vec<_>>().join(" ");
                    if text.chars().count() > LONGEST_TEXT {
                        return Err(format!("q can have at most {LONGEST_TEXT} characters"));
                    }
                    f.text = (!text.is_empty()).then_some(text);
                    continue;
                }
                _ => continue, // the period and the page
            };
            set.insert(value.clone());
        }
        Ok(f)
    }

    pub fn is_empty(&self) -> bool {
        *self == Filter::default()
    }

    /// Whether it asks anything about the agent itself, its state aside.
    fn about_agents(&self) -> bool {
        !(self.agents.is_empty() && self.owners.is_empty() && self.agent_teams.is_empty() && self.machines.is_empty() && self.runs.is_empty())
    }

    pub fn takes(&self, a: &Agent) -> bool {
        let any = |set: &HashSet<String>, value: Option<&String>| set.is_empty() || value.is_some_and(|v| set.contains(v));
        any(&self.agents, Some(&a.who))
            && any(&self.owners, a.owner.as_ref())
            && any(&self.machines, a.machine.as_ref())
            && (self.runs.is_empty() || self.runs.contains(&a.runs))
            && (self.agent_teams.is_empty() || a.teams.iter().any(|t| self.agent_teams.contains(t)))
    }

    /// Whether one of `texts` has the words, in any case.
    pub fn says<'a>(&self, texts: impl IntoIterator<Item = Option<&'a str>>) -> bool {
        let Some(q) = self.text.as_ref().map(|q| q.to_lowercase()) else { return true };
        texts.into_iter().flatten().any(|t| t.to_lowercase().contains(&q))
    }
}

/// `last=24h` or `last=7d`, or `from=` and `to=`: the period in epoch ms.
pub fn period(pairs: &[(String, String)], now: i64) -> Result<(Option<i64>, Option<i64>), String> {
    let of = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let time = |key: &str| of(key).map(|v| crate::time::parse_ts(v).ok_or(format!("{key} must be a time such as 2026-12-29T09:00:00Z"))).transpose();
    if let Some(last) = of("last") {
        let number = |unit: char| last.strip_suffix(unit).and_then(|n| n.parse::<i64>().ok()).filter(|n| (1..=366 * 24).contains(n));
        return match (number('h'), number('d')) {
            (Some(h), _) => Ok((Some(now - h * DAY / 24), None)),
            (_, Some(d)) if d <= 366 => Ok((Some(now - d * DAY), None)),
            _ => Err("last must be hours or days such as 3h or 7d, at most 366d".into()),
        };
    }
    Ok((time("from")?, time("to")?))
}

/// Every agent of the workspace, by `Agent::who`, with the teams `access` sees it in.
pub fn roster(c: &Connection, access: &Access) -> rusqlite::Result<HashMap<String, Agent>> {
    let mut out = HashMap::new();
    let mut q = c.prepare_cached(&format!("SELECT id, owner_id, name, harness, provider, model, machine, {}, updated_at FROM agent_identities", crate::agent_identity::ONE_AGENT))?;
    let own = q.query_map([], |r| {
        Ok(Agent { who: r.get(0)?, installed: false, owner: r.get(1)?, name: r.get(2)?, runs: [r.get(3)?, r.get(4)?, r.get(5)?], machine: r.get(6)?, teams: vec![], one: r.get(7)?, updated: r.get(8)? })
    })?;
    for a in own {
        let a = a?;
        out.insert(a.who.clone(), a);
    }
    let mut q = c.prepare_cached("SELECT id, json_extract(agent, '$.owner_id'), name FROM users WHERE agent IS NOT NULL")?;
    let installed = q.query_map([], |r| {
        Ok(Agent { who: r.get(0)?, installed: true, owner: r.get(1)?, name: r.get(2)?, runs: [None, None, None], machine: None, teams: vec![], one: true, updated: String::new() })
    })?;
    for a in installed {
        let a = a?;
        out.insert(a.who.clone(), a);
    }
    let mut q = c.prepare_cached("SELECT agent_id, team_id FROM agent_teams")?;
    for row in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (agent, team) = row?;
        if access.sees_team(&team)
            && let Some(a) = out.get_mut(&agent)
        {
            a.teams.push(team);
        }
    }
    Ok(out)
}

// ---- the op log ------------------------------------------------------------------------------

/// The filter as SQL over `ops`: which rows it takes.
pub struct Clause {
    pub sql: String,
    values: Vec<(&'static str, String)>,
    /// The installed agents among those it takes: their ops have no `agent_id`.
    pub installed: Vec<String>,
}

impl Clause {
    /// The values `sql` names, for a statement that has them.
    pub fn values(&self) -> impl Iterator<Item = (&str, &dyn ToSql)> {
        self.values.iter().map(|(name, v)| (*name, v as &dyn ToSql))
    }
}

impl Filter {
    /// `state` says what each agent is doing now. It is asked only when the filter needs it.
    pub fn clause(&self, c: &Connection, access: &Access, state: impl FnOnce() -> rusqlite::Result<HashMap<String, &'static str>>) -> rusqlite::Result<Clause> {
        let roster = roster(c, access)?;
        let states = if self.states.is_empty() { None } else { Some(state()?) };
        let taken = |a: &Agent| self.takes(a) && states.as_ref().is_none_or(|s| self.states.contains(*s.get(&a.who).unwrap_or(&"closed")));
        let mut installed: Vec<String> = roster.values().filter(|a| a.installed && taken(a)).map(|a| a.who.clone()).collect();
        installed.sort();
        let mut out = Clause { sql: String::new(), values: vec![], installed };
        if self.about_agents() || states.is_some() {
            // `installed` is asked for by name already.
            let own: Vec<&str> = roster.values().filter(|a| !a.installed && taken(a)).map(|a| a.who.as_str()).collect();
            out.sql += " AND (agent_id IS NULL OR agent_id IN (SELECT value FROM json_each(:agents)))";
            out.values.push((":agents", json!(own).to_string()));
        }
        if !self.projects.is_empty() {
            let of = |column: &str| format!("{column} IN (SELECT value FROM json_each(:projects))");
            out.sql += &on(&On { issues: of("project_id"), projects: of("id"), documents: of("project_id"), initiatives: "0".into(), teams: "0".into() }, None);
            out.values.push((":projects", json!(self.projects).to_string()));
        }
        if !self.teams.is_empty() {
            let of = |column: &str| format!("{column} IN (SELECT value FROM json_each(:teams))");
            let projects = "EXISTS (SELECT 1 FROM json_each(projects.team_ids) t WHERE t.value IN (SELECT value FROM json_each(:teams)))".to_string();
            out.sql += &on(&On { issues: of("team_id"), projects, documents: of("team_id"), initiatives: "0".into(), teams: of("id") }, None);
            out.values.push((":teams", json!(self.teams).to_string()));
        }
        if let Some(q) = &self.text {
            let has = |column: &str| format!("{column} LIKE :text ESCAPE '\\'");
            // "TNG-12" is the issue, although no title says so.
            let named = lookup::issue(c, q).ok().and_then(|i| i["id"].as_str().map(str::to_string)).unwrap_or_default();
            let named_agents: Vec<&str> = roster.values().filter(|a| self.says([Some(a.name.as_str())])).map(|a| a.who.as_str()).collect();
            let texts = On { issues: format!("({} OR id = :named)", has("title")), projects: has("name"), documents: has("title"), initiatives: has("name"), teams: has("name") };
            out.sql += &on(&texts, Some((has("body"), "COALESCE(agent_id, actor_id) IN (SELECT value FROM json_each(:named_agents))")));
            let literal = q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
            out.values.extend([(":text", format!("%{literal}%")), (":named", named), (":named_agents", json!(named_agents).to_string())]);
        }
        Ok(out)
    }
}

/// What must hold for the record an op is about, one condition per kind.
struct On {
    issues: String,
    projects: String,
    documents: String,
    initiatives: String,
    teams: String,
}

/// Ops on such records, and on what hangs off them. `or` adds a condition on the text of comments
/// and updates, and one on the op itself.
fn on(w: &On, or: Option<(String, &str)>) -> String {
    let On { issues, projects, documents, initiatives, teams } = w;
    // Each list is made once per statement, however many ops there are.
    let ids = |table: &str, that: &str| format!("(SELECT id FROM {table} WHERE {that})");
    let (i, p, d, n) = (ids("issues", issues), ids("projects", projects), ids("documents", documents), ids("initiatives", initiatives));
    let (updates, initiative_updates) = (format!("project_id IN {p}"), format!("initiative_id IN {n}"));
    let comments = format!(
        "issue_id IN {i} OR project_id IN {p} OR document_id IN {d} OR initiative_id IN {n} \
         OR project_update_id IN (SELECT id FROM project_updates WHERE {updates}) OR initiative_update_id IN (SELECT id FROM initiative_updates WHERE {initiative_updates})"
    );
    let body = or.as_ref().map(|(body, _)| format!(" OR {body}")).unwrap_or_default();
    let op = or.map(|(_, op)| format!(" OR {op}")).unwrap_or_default();
    format!(
        " AND (CASE entity WHEN 'issues' THEN entity_id IN {i} WHEN 'comments' THEN entity_id IN (SELECT id FROM comments WHERE {comments}{body}) \
         WHEN 'documents' THEN entity_id IN {d} WHEN 'projects' THEN entity_id IN {p} WHEN 'initiatives' THEN entity_id IN {n} \
         WHEN 'project_updates' THEN entity_id IN (SELECT id FROM project_updates WHERE {updates}{body}) \
         WHEN 'initiative_updates' THEN entity_id IN (SELECT id FROM initiative_updates WHERE {initiative_updates}{body}) \
         WHEN 'teams' THEN entity_id IN {t} WHEN 'agent_teams' THEN entity_id IN (SELECT id FROM agent_teams WHERE team_id IN {t}) ELSE 0 END{op})",
        t = ids("teams", teams)
    )
}

/// A number the query gives beside the filter.
pub fn number(pairs: &[(String, String)], key: &str) -> Option<i64> {
    pairs.iter().find(|(k, _)| k == key).and_then(|(_, v)| v.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(all: &[(&str, &str)]) -> Pairs {
        all.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn a_filter_is_read_from_the_query() {
        let f = Filter::read(&pairs(&[("agent", "a"), ("agent", "b"), ("runs", r#"["Codex",null,"GPT-6"]"#), ("q", "  sync   stalls "), ("limit", "3"), ("state", "idle")])).unwrap();
        assert_eq!((f.agents.len(), f.text.as_deref(), f.states.len()), (2, Some("sync stalls"), 1));
        assert!(f.runs.contains(&[Some("Codex".into()), None, Some("GPT-6".into())]));
        assert!(Filter::read(&pairs(&[("q", " "), ("before", "9")])).unwrap().is_empty());
        assert!(Filter::read(&pairs(&[("state", "asleep")])).is_err());
        assert!(Filter::read(&pairs(&[("runs", "Codex")])).is_err());
    }

    #[test]
    fn a_period_is_a_length_or_two_times() {
        assert_eq!(period(&pairs(&[("last", "2h")]), 10 * DAY).unwrap(), (Some(10 * DAY - DAY / 12), None));
        assert_eq!(period(&pairs(&[("last", "7d")]), 10 * DAY).unwrap(), (Some(3 * DAY), None));
        assert_eq!(period(&pairs(&[("from", "1970-01-02T00:00:00Z")]), 10 * DAY).unwrap(), (Some(DAY), None));
        assert_eq!(period(&[], 0).unwrap(), (None, None));
        for bad in ["soon", "0h", "367d", "-1d"] {
            assert!(period(&pairs(&[("last", bad)]), 0).is_err(), "{bad}");
        }
    }
}
