//! What a home shows (`GET /api/home?team=<id>&time_zone=<IANA name>`): the workspace's, or one
//! team's. One answer has the numbers of every widget, so the page asks once.
//!
//! - Everything is counted for the caller: issues of the teams they see (`access.rs`), projects,
//!   pages and updates they may open. Private teams' numbers reach only their members. Guests get
//!   no agents by name, only that "agents" did something, as everywhere else.
//! - **Weeks** begin on Monday in the caller's time zone. "Before" is last week up to the same
//!   moment, so that a Tuesday is compared with a Tuesday.
//! - **Open** is every issue that is not completed, canceled, archived or in the trash, triage
//!   included.
//! - **Who created it** is the author. **Who completed it** is, in this order: the agent that
//!   moved it to done, the agent it was delegated to, its assignee, and whoever moved it to done.
//!   So work that a person accepts from an agent counts for the agent.
//! - **Hot topics** are the issues and pages with the most discussion and change in the last
//!   `HOT_DAYS` days: 3 points per comment, 2 per person or agent taking part, 1 per change (10
//!   at most, so that one long editing session doesn't win). Without a comment it takes three
//!   changes to count at all.
//! - **Agents** are the board's (agent_board.rs), not counted here.
//! - **Projects** are the running ones, those in trouble first: off track, at risk, past their
//!   target date, update overdue, then the rest by target date.
//!
//! Each part reads covering indexes (`INDEXES`) and gives the database back before the next.

use crate::Store;
use crate::access::Access;
use crate::agent_board;
use crate::agent_filter::Filter;
use crate::documents::{self, Place};
use crate::store::read_row;
use crate::time::{format_ts, parse_ts};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const DAYS: i64 = 30;
const WEEKS: i64 = 12;
pub const HOT_DAYS: i64 = 7;
/// The most of each list in one answer.
const PROJECTS: usize = 8;
const INITIATIVES: usize = 5;
const AGENTS: usize = 6;
const TOPICS: usize = 8;
const PAGES: usize = 8;
const UPDATES: usize = 5;
const PEOPLE: usize = 10;
/// Changes looked at for hot topics, newest first.
const MOST_CHANGES: usize = 50_000;

/// Each ends with the columns of its own condition: SQLite looks at them again, and would open
/// every issue, long descriptions and all, to do so.
const INDEXES: &str = "
CREATE INDEX IF NOT EXISTS home_open_issues ON issues(team_id, state_id, due_date, completed_at, canceled_at, archived_at, trashed_at)
  WHERE completed_at IS NULL AND canceled_at IS NULL AND archived_at IS NULL AND trashed_at IS NULL;
CREATE INDEX IF NOT EXISTS home_created_issues ON issues(team_id, created_at, creator_id, agent_id, trashed_at) WHERE trashed_at IS NULL;
CREATE INDEX IF NOT EXISTS home_completed_issues ON issues(team_id, completed_at, assignee_id, delegate_id, id, trashed_at)
  WHERE completed_at IS NOT NULL AND trashed_at IS NULL;
CREATE INDEX IF NOT EXISTS home_project_issues ON issues(project_id, team_id, state_id, archived_at, trashed_at)
  WHERE project_id IS NOT NULL AND archived_at IS NULL AND trashed_at IS NULL;
CREATE INDEX IF NOT EXISTS home_issue_agents ON ops(entity_id, created_at, agent_id, entity) WHERE entity = 'issues' AND agent_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS home_changes ON ops(created_at, entity, entity_id, agent_id, actor_id, kind, audience)
  WHERE entity IN ('issues', 'documents') AND kind = 'upsert' AND audience IS NULL;
CREATE INDEX IF NOT EXISTS home_comments ON comments(created_at, issue_id, document_id, agent_id, user_id);
CREATE INDEX IF NOT EXISTS home_documents ON documents(updated_at, id);
CREATE INDEX IF NOT EXISTS home_project_updates ON project_updates(created_at, id);
CREATE INDEX IF NOT EXISTS home_initiative_updates ON initiative_updates(created_at, id);
";

pub(crate) fn migrate(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(INDEXES)
}

#[derive(serde::Deserialize, Default)]
pub struct Ask {
    pub team: Option<String>,
    pub time_zone: Option<String>,
}

pub(super) async fn get_page(State(store): State<Arc<Store>>, headers: HeaderMap, Query(ask): Query<Ask>) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match tokio::task::spawn_blocking(move || page(&store, &user, &ask)).await {
        Ok(Ok(Some(p))) => crate::auth::reply(StatusCode::OK, p),
        // Not 404: to an app that says that the server has no such page at all.
        Ok(Ok(None)) => crate::auth::error(StatusCode::FORBIDDEN, "you don't have access to that team"),
        Ok(Err(e)) => crate::auth::internal(e),
        Err(e) => crate::auth::internal(e),
    }
}

/// Who did something.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Who {
    /// A person's own agent, by its profile.
    Agent(String),
    /// An installed agent, by its user.
    Installed(String),
    Person(String),
}

impl Who {
    fn is_agent(&self) -> bool {
        !matches!(self, Who::Person(_))
    }
}

struct Did {
    at: i64,
    team: String,
    who: Option<Who>,
}

/// The moments the page counts from, in epoch ms.
struct Clock {
    now: i64,
    today: String,
    /// A week from today.
    soon: String,
    week: i64,
    last_week: i64,
    /// Last week at the same moment.
    then: i64,
    days: Vec<i64>,
    weeks: Vec<i64>,
}

impl Clock {
    fn new(now: i64, tz: &TimeZone) -> Result<Clock, jiff::Error> {
        let zoned = Timestamp::from_millisecond(now)?.to_zoned(tz.clone());
        let today = zoned.date();
        let start = |d: Date| d.to_zoned(tz.clone()).map(|z| z.timestamp().as_millisecond());
        let monday = today.checked_sub(i64::from(today.weekday().to_monday_zero_offset()).days())?;
        Ok(Clock {
            now,
            today: today.to_string(),
            soon: today.checked_add(7.days())?.to_string(),
            week: start(monday)?,
            last_week: start(monday.checked_sub(7.days())?)?,
            then: zoned.checked_sub(7.days())?.timestamp().as_millisecond(),
            days: (0..DAYS).rev().map(|n| start(today.checked_sub(n.days())?)).collect::<Result<_, _>>()?,
            weeks: (0..WEEKS).rev().map(|n| start(monday.checked_sub((n * 7).days())?)).collect::<Result<_, _>>()?,
        })
    }
}

/// The page of `team` (None: the workspace's) for `viewer`; `None` when they don't see the team.
pub fn page(store: &Store, viewer: &str, ask: &Ask) -> Result<Option<Json>, Box<dyn std::error::Error + Send + Sync>> {
    let tz = ask.time_zone.as_deref().and_then(|z| TimeZone::get(z).ok()).unwrap_or(TimeZone::UTC);
    let clock = Clock::new(store.now_ms(), &tz)?;
    let access = store.with_conn(|c| Access::for_user(c, viewer))?;
    let team = ask.team.as_deref().filter(|t| !t.is_empty());
    let mut teams: Vec<String> = match team {
        Some(t) if access.teams.contains(t) => vec![t.to_string()],
        Some(_) => return Ok(None),
        None => access.teams.iter().cloned().collect(),
    };
    teams.sort();
    let installed: HashSet<String> =
        store.with_conn(|c| c.prepare_cached("SELECT id FROM users WHERE agent IS NOT NULL")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>())?;
    let v = View { access: &access, team, teams: serde_json::to_string(&teams)?, installed, clock: &clock };

    let since = clock.weeks[0].min(clock.days[0]).min(clock.last_week);
    let open = store.with_conn(|c| v.open(c))?;
    let created = store.with_conn(|c| v.created(c, since))?;
    let completed = store.with_conn(|c| v.completed(c, since))?;
    let mut glance = open;
    glance.insert("created".into(), v.compared(&created));
    glance.insert("completed".into(), v.compared(&completed));

    let agents = v.agents(store)?;
    Ok(Some(json!({
        "team_id": team,
        "at": format_ts(clock.now),
        "week_start": format_ts(clock.week),
        "glance": glance,
        "activity": { "days": series(&clock.days, &created, &completed), "weeks": series(&clock.weeks, &created, &completed) },
        "contributions": v.contributions(&created, &completed),
        "agents": agents,
        "projects": store.with_conn(|c| v.projects(c))?,
        "initiatives": if access.guest { json!([]) } else { store.with_conn(|c| v.initiatives(c))? },
        "topics": store.with_conn(|c| v.topics(c))?,
        "documents": store.with_conn(|c| v.documents(c))?,
        "updates": store.with_conn(|c| v.updates(c))?,
    })))
}

/// Created and completed per bucket, `[by people, by agents]`.
fn series(starts: &[i64], created: &[Did], completed: &[Did]) -> Json {
    let count = |all: &[Did]| -> Vec<[i64; 2]> {
        let mut out = vec![[0, 0]; starts.len()];
        for d in all.iter().filter(|d| d.at >= starts[0]) {
            let i = starts.partition_point(|s| *s <= d.at) - 1;
            out[i][usize::from(d.who.as_ref().is_some_and(Who::is_agent))] += 1;
        }
        out
    };
    json!({ "starts": starts.iter().map(|s| format_ts(*s)).collect::<Vec<_>>(), "created": count(created), "completed": count(completed) })
}

struct View<'a> {
    access: &'a Access,
    team: Option<&'a str>,
    /// A JSON list, for `json_each`.
    teams: String,
    installed: HashSet<String>,
    clock: &'a Clock,
}

const IN_TEAMS: &str = "team_id IN (SELECT value FROM json_each(?1))";

impl View<'_> {
    fn who(&self, agent: Option<String>, user: Option<String>) -> Option<Who> {
        match (agent, user) {
            (Some(a), _) => Some(Who::Agent(a)),
            (None, Some(u)) if self.installed.contains(&u) => Some(Who::Installed(u)),
            (None, u) => u.map(Who::Person),
        }
    }

    // ---- numbers ------------------------------------------------------------------------------

    fn open(&self, c: &Connection) -> rusqlite::Result<Map<String, Json>> {
        let types: HashMap<String, String> = c.prepare_cached("SELECT id, type FROM workflow_states")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        let mut q = c.prepare_cached(&format!(
            "SELECT state_id, COUNT(*), COALESCE(SUM(due_date < ?2), 0), COALESCE(SUM(due_date >= ?2 AND due_date < ?3), 0) FROM issues INDEXED BY home_open_issues \
             WHERE completed_at IS NULL AND canceled_at IS NULL AND archived_at IS NULL AND trashed_at IS NULL AND {IN_TEAMS} GROUP BY state_id"
        ))?;
        let (mut open, mut started, mut overdue, mut soon) = (0, 0, 0, 0);
        for row in q.query_map(params![self.teams, self.clock.today, self.clock.soon], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?)))? {
            let (state, n, late, next) = row?;
            match types.get(&state).map(String::as_str) {
                None | Some("completed" | "canceled") => continue,
                Some("started") => started += n,
                Some(_) => {}
            }
            (open, overdue, soon) = (open + n, overdue + late, soon + next);
        }
        let mut out = Map::new();
        for (k, n) in [("open", open), ("started", started), ("overdue", overdue), ("due_soon", soon)] {
            out.insert(k.into(), json!(n));
        }
        Ok(out)
    }

    fn created(&self, c: &Connection, since: i64) -> rusqlite::Result<Vec<Did>> {
        let mut q = c.prepare_cached(&format!(
            "SELECT created_at, team_id, agent_id, creator_id FROM issues INDEXED BY home_created_issues WHERE trashed_at IS NULL AND {IN_TEAMS} AND created_at >= ?2"
        ))?;
        let rows = q.query_map(params![self.teams, format_ts(since)], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        let mut out = vec![];
        for row in rows {
            let (at, team, agent, user) = row?;
            if let Some(at) = parse_ts(&at) {
                out.push(Did { at, team, who: self.who(agent, user) });
            }
        }
        Ok(out)
    }

    fn completed(&self, c: &Connection, since: i64) -> rusqlite::Result<Vec<Did>> {
        // The change that completed it was made at the moment it was completed.
        let mut q = c.prepare_cached(&format!(
            "SELECT i.completed_at, i.team_id, \
               (SELECT o.agent_id FROM ops o INDEXED BY home_issue_agents WHERE o.entity = 'issues' AND o.agent_id IS NOT NULL AND o.entity_id = i.id AND o.created_at = i.completed_at LIMIT 1), \
               COALESCE(i.delegate_id, i.assignee_id, \
                 (SELECT o.actor_id FROM ops o INDEXED BY ops_entity WHERE o.entity = 'issues' AND o.entity_id = i.id AND o.created_at = i.completed_at LIMIT 1)) \
             FROM issues i INDEXED BY home_completed_issues WHERE i.completed_at IS NOT NULL AND i.trashed_at IS NULL AND i.{IN_TEAMS} AND i.completed_at >= ?2"
        ))?;
        let rows = q.query_map(params![self.teams, format_ts(since)], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        let mut out = vec![];
        for row in rows {
            let (at, team, agent, user) = row?;
            if let Some(at) = parse_ts(&at) {
                out.push(Did { at, team, who: self.who(agent, user) });
            }
        }
        Ok(out)
    }

    /// This week, and last week up to the same moment.
    fn compared(&self, all: &[Did]) -> Json {
        let within = |from: i64, to: i64| all.iter().filter(|d| d.at >= from && d.at <= to).count();
        json!({ "now": within(self.clock.week, i64::MAX), "before": within(self.clock.last_week, self.clock.then) })
    }

    /// The last 30 days: per team on the workspace's page; per person and per agent on a team's.
    fn contributions(&self, created: &[Did], completed: &[Did]) -> Json {
        let since = self.clock.days[0];
        if self.team.is_none() {
            let mut teams: HashMap<&str, [[i64; 2]; 2]> = HashMap::new();
            for (i, all) in [completed, created].into_iter().enumerate() {
                for d in all.iter().filter(|d| d.at >= since) {
                    teams.entry(&d.team).or_default()[i][usize::from(d.who.as_ref().is_some_and(Who::is_agent))] += 1;
                }
            }
            let mut rows: Vec<_> = teams.into_iter().collect();
            rows.sort_by_key(|(id, n)| (-n[0].iter().sum::<i64>(), -n[1].iter().sum::<i64>(), *id));
            let total = rows.len();
            rows.truncate(PEOPLE);
            return json!({ "teams": rows.iter().map(|(id, n)| json!({ "team_id": id, "completed": n[0], "created": n[1] })).collect::<Vec<_>>(), "teams_total": total });
        }
        let mut all: HashMap<&Who, [i64; 2]> = HashMap::new();
        for (i, list) in [completed, created].into_iter().enumerate() {
            for d in list.iter().filter(|d| d.at >= since) {
                if let Some(who) = &d.who {
                    all.entry(who).or_default()[i] += 1;
                }
            }
        }
        let ranked = |agents: bool| {
            let mut rows: Vec<_> = all.iter().filter(|(w, _)| w.is_agent() == agents).collect();
            rows.sort_by(|(a, x), (b, y)| (y[0], y[1]).cmp(&(x[0], x[1])).then_with(|| format!("{a:?}").cmp(&format!("{b:?}"))));
            let sum = rows.iter().fold([0, 0], |s, (_, n)| [s[0] + n[0], s[1] + n[1]]);
            let total = rows.len();
            let named = if agents && self.access.guest { 0 } else { PEOPLE };
            let rows: Vec<Json> = rows
                .into_iter()
                .take(named)
                .map(|(w, n)| {
                    let (agent, user) = match w {
                        Who::Agent(a) => (Some(a), None),
                        Who::Installed(u) | Who::Person(u) => (None, Some(u)),
                    };
                    json!({ "agent_id": agent, "user_id": user, "completed": n[0], "created": n[1] })
                })
                .collect();
            json!({ "rows": rows, "total": total, "completed": sum[0], "created": sum[1] })
        };
        json!({ "people": ranked(false), "agents": ranked(true) })
    }

    // ---- agents -------------------------------------------------------------------------------

    /// The board of agents (agent_board.rs) as it is, so that the two never disagree: the same
    /// states in the same order, on a team's page with the board's own filter by team. Of the
    /// working and the waiting cards it has the first `AGENTS`, of the others only how many.
    fn agents(&self, store: &Store) -> rusqlite::Result<Json> {
        let filter = Filter { teams: self.team.map(str::to_string).into_iter().collect(), ..Filter::default() };
        let ask = agent_board::Ask { filter, idle: Some(0), closed: Some(0), ..Default::default() };
        // Guests don't get it.
        let Some(mut board) = agent_board::board(store, self.access.user.as_deref().unwrap_or_default(), &ask)? else { return Ok(Json::Null) };
        for column in board["columns"].as_array_mut().into_iter().flatten() {
            if let Some(cards) = column["cards"].as_array_mut() {
                cards.truncate(AGENTS);
            }
        }
        Ok(board)
    }

    // ---- lists --------------------------------------------------------------------------------

    fn projects(&self, c: &Connection) -> rusqlite::Result<Json> {
        struct P {
            id: String,
            rank: u8,
            target: Option<String>,
            trouble: Option<&'static str>,
        }
        let mut q = c.prepare_cached(
            "SELECT id, team_ids, health, target_date, update_staleness FROM projects WHERE status = 'started' AND deleted_at IS NULL AND archived_at IS NULL",
        )?;
        type Row = (String, Option<String>, Option<String>, Option<String>, Option<String>);
        let rows: Vec<Row> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<rusqlite::Result<_>>()?;
        let mut found = vec![];
        for (id, teams, health, target, staleness) in rows {
            let teams: Vec<String> = teams.as_deref().and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
            let seen = if teams.is_empty() { !self.access.guest } else { teams.iter().any(|t| self.access.sees_team(t)) };
            if !seen || self.team.is_some_and(|t| !teams.iter().any(|x| x == t)) {
                continue;
            }
            let (rank, trouble) = match health.as_deref() {
                Some("off_track") => (0, Some("off_track")),
                Some("at_risk") => (1, Some("at_risk")),
                _ if target.as_deref().is_some_and(|t| t < self.clock.today.as_str()) => (2, Some("late")),
                _ if matches!(staleness.as_deref(), Some("overdue" | "missing")) => (3, Some("no_update")),
                _ => (4, None),
            };
            found.push(P { id, rank, target, trouble });
        }
        found.sort_by(|a, b| (a.rank, a.target.is_none(), &a.target, &a.id).cmp(&(b.rank, b.target.is_none(), &b.target, &b.id)));
        let (total, trouble) = (found.len(), found.iter().filter(|p| p.trouble.is_some()).count());
        found.truncate(PROJECTS);
        // As the project's own page counts: canceled issues don't.
        let mut progress = c.prepare_cached(
            "SELECT COALESCE(SUM(s.type != 'canceled'), 0), COALESCE(SUM(s.type = 'completed'), 0), COALESCE(SUM(s.type = 'started'), 0) \
             FROM issues i INDEXED BY home_project_issues JOIN workflow_states s ON s.id = i.state_id \
             WHERE i.project_id = ?2 AND i.archived_at IS NULL AND i.trashed_at IS NULL AND i.team_id IN (SELECT value FROM json_each(?1))",
        )?;
        // Also issues of its other teams, when I see them.
        let mine = serde_json::to_string(&self.access.teams).unwrap_or_default();
        let mut out = vec![];
        for p in &found {
            let (all, done, started): (i64, i64, i64) = progress.query_row(params![mine, p.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            out.push(json!({ "id": p.id, "trouble": p.trouble, "total": all, "completed": done, "started": started }));
        }
        Ok(json!({ "total": total, "in_trouble": trouble, "rows": out }))
    }

    fn initiatives(&self, c: &Connection) -> rusqlite::Result<Json> {
        let ids: Vec<String> = c
            .prepare_cached(
                "SELECT id FROM initiatives WHERE status = 'active' AND deleted_at IS NULL AND archived_at IS NULL \
                 ORDER BY CASE health WHEN 'off_track' THEN 0 WHEN 'at_risk' THEN 1 ELSE 2 END, target_date IS NULL, target_date, sort_order",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut projects = c.prepare_cached(
            "SELECT p.team_ids, p.status FROM initiative_projects ip JOIN projects p ON p.id = ip.project_id WHERE ip.initiative_id = ?1 AND p.deleted_at IS NULL AND p.status != 'canceled'",
        )?;
        let mut out = vec![];
        for id in ids {
            let Some(row) = read_row(c, crate::schema::entity("initiatives").expect("initiatives"), &id)? else { continue };
            if !self.access.sees_row(c, "initiatives", &row)? {
                continue;
            }
            let (mut total, mut done, mut here) = (0, 0, false);
            for p in projects.query_map([&id], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?)))? {
                let (teams, status) = p?;
                let teams: Vec<String> = teams.as_deref().and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
                if !teams.is_empty() && !teams.iter().any(|t| self.access.sees_team(t)) {
                    continue;
                }
                here |= self.team.is_some_and(|t| teams.iter().any(|x| x == t));
                (total, done) = (total + 1, done + i64::from(status == "completed"));
            }
            if self.team.is_none_or(|t| here || row["lead_team_id"].as_str() == Some(t)) {
                out.push(json!({ "id": id, "projects": total, "completed": done }));
            }
            if out.len() == INITIATIVES {
                break;
            }
        }
        Ok(Json::Array(out))
    }

    fn topics(&self, c: &Connection) -> rusqlite::Result<Json> {
        #[derive(Default)]
        struct Topic {
            comments: i64,
            changes: i64,
            who: HashSet<(bool, String)>,
            last: String,
        }
        let since = format_ts(self.clock.now - HOT_DAYS * 86_400_000);
        let mut all: HashMap<(bool, String), Topic> = HashMap::new();
        let mut q = c.prepare_cached("SELECT issue_id, document_id, agent_id, user_id, created_at FROM comments INDEXED BY home_comments WHERE created_at >= ?1")?;
        type Comment = (Option<String>, Option<String>, Option<String>, Option<String>, String);
        for row in q.query_map([&since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))? {
            let (issue, page, agent, user, at): Comment = row?;
            let key = match (issue, page) {
                (Some(i), _) => (true, i),
                (None, Some(d)) => (false, d),
                _ => continue,
            };
            let t = all.entry(key).or_default();
            t.comments += 1;
            t.last = std::mem::take(&mut t.last).max(at);
            self.take_part(&mut t.who, agent, user);
        }
        let mut q = c.prepare_cached(&format!(
            "SELECT entity = 'issues', entity_id, agent_id, actor_id, COUNT(*), MAX(created_at) FROM \
               (SELECT entity, entity_id, agent_id, actor_id, created_at FROM ops INDEXED BY home_changes \
                WHERE created_at >= ?1 AND entity IN ('issues', 'documents') AND kind = 'upsert' AND audience IS NULL ORDER BY created_at DESC LIMIT {MOST_CHANGES}) \
             GROUP BY 1, 2, 3, 4"
        ))?;
        type Change = (bool, String, Option<String>, Option<String>, i64, String);
        for row in q.query_map([&since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))? {
            let (issue, id, agent, user, n, at): Change = row?;
            let t = all.entry((issue, id)).or_default();
            t.changes += n;
            t.last = std::mem::take(&mut t.last).max(at);
            self.take_part(&mut t.who, agent, user);
        }
        let mut ranked: Vec<(i64, (bool, String), Topic)> =
            all.into_iter().filter(|(_, t)| t.comments > 0 || t.changes >= 3).map(|(k, t)| (score(t.comments, t.who.len() as i64, t.changes), k, t)).collect();
        ranked.sort_by(|a, b| (b.0, &b.2.last, &b.1).cmp(&(a.0, &a.2.last, &a.1)));
        let mut team_of = c.prepare_cached("SELECT team_id FROM issues WHERE id = ?1")?;
        let mut out = vec![];
        for (score, (issue, id), t) in ranked {
            if issue {
                // Cheap to ask, so that a small team finds its few topics among everyone's.
                if let Some(own) = self.team
                    && team_of.query_row([&id], |r| r.get::<_, String>(0)).optional()?.as_deref() != Some(own)
                {
                    continue;
                }
                let Some(row) = read_row(c, &crate::schema::ISSUES, &id)? else { continue };
                if row["trashed_at"].is_string() || row["archived_at"].is_string() || !self.access.sees_row(c, "issues", &row)? {
                    continue;
                }
            } else if !self.shared_page(c, &id)? {
                continue;
            }
            let agents = t.who.iter().filter(|(agent, _)| *agent).count();
            out.push(json!({
                "kind": if issue { "issue" } else { "document" }, "id": id, "score": score, "comments": t.comments, "changes": t.changes,
                "people": t.who.len() - agents, "agents": agents, "last_at": t.last,
            }));
            if out.len() == TOPICS {
                break;
            }
        }
        Ok(Json::Array(out))
    }

    fn take_part(&self, who: &mut HashSet<(bool, String)>, agent: Option<String>, user: Option<String>) {
        if let Some(w) = self.who(agent, user) {
            who.insert(match w {
                Who::Agent(id) | Who::Installed(id) => (true, id),
                Who::Person(id) => (false, id),
            });
        }
    }

    /// Whether the caller sees this page, it is not someone's own, and it is about the team.
    fn shared_page(&self, c: &Connection, id: &str) -> rusqlite::Result<bool> {
        let Some(row) = read_row(c, &documents::DOCUMENTS, id)? else { return Ok(false) };
        let place = Place::of(&documents::chain(c, &row)?.top);
        if place == Place::Personal || !self.access.sees_row(c, "documents", &row)? {
            return Ok(false);
        }
        let Some(team) = self.team else { return Ok(true) };
        Ok(match place {
            Place::Team(t) => t == team,
            Place::Project(p) => {
                let ids: Option<String> = c.query_row("SELECT team_ids FROM projects WHERE id = ?1", [&p], |r| r.get(0)).optional()?.flatten();
                ids.and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()).is_some_and(|v| v.iter().any(|t| t == team))
            }
            Place::Issue(i) => c.query_row("SELECT team_id FROM issues WHERE id = ?1", [&i], |r| r.get::<_, String>(0)).optional()?.as_deref() == Some(team),
            _ => false,
        })
    }

    fn documents(&self, c: &Connection) -> rusqlite::Result<Json> {
        let mut out: Vec<String> = vec![];
        let mut q = c.prepare_cached("SELECT id FROM documents INDEXED BY home_documents ORDER BY updated_at DESC, id DESC LIMIT 2000")?;
        for id in q.query_map([], |r| r.get::<_, String>(0))? {
            let id = id?;
            if self.shared_page(c, &id)? {
                out.push(id);
                if out.len() == PAGES {
                    break;
                }
            }
        }
        Ok(json!(out))
    }

    fn updates(&self, c: &Connection) -> rusqlite::Result<Json> {
        let mut out: Vec<(String, Json)> = vec![];
        for (kind, table) in [("project", "project_updates"), ("initiative", "initiative_updates")] {
            let entity = crate::schema::entity(table).expect("updates");
            let mut found = 0;
            let mut q = c.prepare_cached(&format!("SELECT id FROM {table} ORDER BY created_at DESC, id DESC LIMIT 1000"))?;
            for id in q.query_map([], |r| r.get::<_, String>(0))? {
                let Some(row) = read_row(c, entity, &id?)? else { continue };
                if !self.access.sees_row(c, table, &row)? || !self.about_team(c, kind, &row)? {
                    continue;
                }
                out.push((row["created_at"].as_str().unwrap_or_default().to_string(), json!({ "kind": kind, "id": row["id"] })));
                found += 1;
                if found == UPDATES {
                    break;
                }
            }
        }
        out.sort_by(|a, b| b.0.cmp(&a.0));
        out.truncate(UPDATES);
        Ok(Json::Array(out.into_iter().map(|(_, u)| u).collect()))
    }

    /// Whether the updated project or initiative is still there and, on a team's page, the team's.
    fn about_team(&self, c: &Connection, kind: &str, row: &Json) -> rusqlite::Result<bool> {
        if kind == "project" {
            let ids: Option<Option<String>> =
                c.query_row("SELECT team_ids FROM projects WHERE id = ?1 AND deleted_at IS NULL", [row["project_id"].as_str()], |r| r.get(0)).optional()?;
            let Some(ids) = ids else { return Ok(false) };
            return Ok(self.team.is_none_or(|t| ids.and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()).is_some_and(|v| v.iter().any(|x| x == t))));
        }
        let lead: Option<Option<String>> =
            c.query_row("SELECT lead_team_id FROM initiatives WHERE id = ?1 AND deleted_at IS NULL", [row["initiative_id"].as_str()], |r| r.get(0)).optional()?;
        Ok(lead.is_some_and(|lead| self.team.is_none_or(|t| lead.as_deref() == Some(t))))
    }
}

/// How hot a topic is (see the top of this file).
fn score(comments: i64, taking_part: i64, changes: i64) -> i64 {
    3 * comments + 2 * taking_part + changes.min(10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weeks_begin_on_monday_where_the_reader_is() {
        // Tuesday 29 December 2026, 01:30 in Zurich and still Monday in New York.
        let now = parse_ts("2026-12-29T00:30:00Z").unwrap();
        let zurich = Clock::new(now, &TimeZone::get("Europe/Zurich").unwrap()).unwrap();
        assert_eq!((zurich.today.as_str(), zurich.soon.as_str()), ("2026-12-29", "2027-01-05"));
        assert_eq!(format_ts(zurich.week), "2026-12-27T23:00:00.000Z");
        assert_eq!(format_ts(zurich.last_week), "2026-12-20T23:00:00.000Z");
        assert_eq!(format_ts(zurich.then), "2026-12-22T00:30:00.000Z");
        let york = Clock::new(now, &TimeZone::get("America/New_York").unwrap()).unwrap();
        assert_eq!((york.today.as_str(), format_ts(york.week).as_str()), ("2026-12-28", "2026-12-28T05:00:00.000Z"));
        assert_eq!((york.days.len(), york.weeks.len()), (30, 12));
        assert_eq!((york.days[29], york.weeks[11]), (york.week, york.week));
    }

    #[test]
    fn talk_counts_more_than_edits() {
        assert_eq!(score(2, 2, 1), 11);
        assert_eq!(score(0, 1, 400), 12, "a long editing session is capped");
    }
}
