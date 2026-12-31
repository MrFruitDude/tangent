//! The board of everyone's agents (`GET /api/agent-board`): who is working, who waits for
//! someone, who is idle and what is closed. One card per agent and piece of work.
//!
//! - Cards come from three places: people's own agents, which say what they do (agent_live.rs);
//!   tasks given to installed agents (agent_apps/board/cards.rs); and sessions, which start when
//!   an installed agent is mentioned or an issue is delegated to it (agent_apps/).
//! - The states follow T3 Code's threads (MIT, © T3 Tools Inc.): something a person owes comes
//!   before a sign of work, and what went quiet settles by itself. Like the lanes of Kiro Crew's
//!   board (Apache-2.0, © Amazon.com, Inc.), they are exhaustive and exclusive: every card is in
//!   exactly one, and what is over is never shown as waiting. No code of either is used.
//! - An agent is `working` only while there are signs of it. After five minutes without one it is
//!   `idle`, after a week `closed`.
//! - Every working and every waiting card is in the answer. Of the idle and the closed ones it
//!   has those of the last day, at most `RECENT`, and how many there are in all; `idle=<n>` and
//!   `closed=<n>` ask for that many. The board goes back `DAYS` days, or as far as the period asked for.
//! - The filter is agent_filter.rs. A period counts when the agent was last heard from.
//! - `recheck_in`: seconds after which time alone may have changed something. Everything else is
//!   told on the sync socket (`/api/sync?agents=true`, `Changes`), so nobody has to poll.
//! - Guests don't get it, as with the activity feed. An issue or project the viewer can't see is
//!   left out of a card, and a filter can't find the card by it.
//!
//! `GET /api/agent-board/now`: the newest thought or step of each agent at work, apart from the board
//! because it changes every few seconds (agent_live.rs). `after=<version>` waits for a newer one.
//!
//! `GET /api/agent-board/agents`: when each agent was last active, latest first.

use crate::access::Access;
use crate::agent_activity::{last_entry, last_wrote};
use crate::agent_apps::board::cards;
use crate::agent_filter::{self, Agent, Filter, Pairs, number};
use crate::agent_live::{Phase, Said, Status};
use crate::store::{Op, Store};
use crate::time::{format_ts, parse_ts};
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// How far back the board goes when no period is asked for.
const DAYS: i64 = 30;
const DAY: i64 = 86_400_000;
/// Idle and closed cards shown at first, and the most that can be asked for.
const RECENT: usize = 25;
const MOST: usize = 1000;
/// Agents listed by when they were last active.
const LISTED: usize = 200;
/// A session without a sign of life for this long is not working (as for people's own agents).
const PRESENT: i64 = 5 * 60_000;
/// Not more often than this is a board told that it may look different.
const PAUSE: Duration = Duration::from_secs(2);

pub fn router(store: Arc<Store>) -> Router {
    Router::new().route("/api/agent-board", get(get_board)).route("/api/agent-board/agents", get(get_agents)).route("/api/agent-board/now", get(get_now)).with_state(store)
}

async fn get_board(State(store): State<Arc<Store>>, headers: HeaderMap, Query(q): Query<Pairs>) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let ask = match Ask::read(&q, store.now_ms()) {
        Ok(a) => a,
        Err(why) => return crate::auth::error(StatusCode::BAD_REQUEST, &why),
    };
    answer(tokio::task::spawn_blocking(move || board(&store, &user, &ask)).await)
}

async fn get_agents(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    answer(tokio::task::spawn_blocking(move || agents(&store, &user)).await)
}

#[derive(serde::Deserialize)]
struct After {
    after: Option<u64>,
}

async fn get_now(State(store): State<Arc<Store>>, headers: HeaderMap, Query(q): Query<After>) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    match store.with_conn(|c| Access::for_user(c, &user)) {
        Ok(a) if a.guest => crate::auth::error(StatusCode::FORBIDDEN, "guests don't get the board of agents"),
        Ok(_) => crate::auth::reply(StatusCode::OK, crate::agent_live::lines(&store, q.after).await),
        Err(e) => crate::auth::internal(e),
    }
}

fn answer(found: Result<rusqlite::Result<Option<Json>>, tokio::task::JoinError>) -> Response {
    match found {
        Ok(Ok(Some(v))) => crate::auth::reply(StatusCode::OK, v),
        Ok(Ok(None)) => crate::auth::error(StatusCode::FORBIDDEN, "guests don't get the board of agents"),
        Ok(Err(e)) => crate::auth::internal(e),
        Err(e) => crate::auth::internal(e),
    }
}

#[derive(Default)]
pub struct Ask {
    pub filter: Filter,
    pub from: Option<i64>,
    pub to: Option<i64>,
    /// How many of these to show; nothing asked for: those of the last day.
    pub idle: Option<usize>,
    pub closed: Option<usize>,
}

impl Ask {
    pub fn read(q: &[(String, String)], now: i64) -> Result<Ask, String> {
        let (from, to) = agent_filter::period(q, now)?;
        let most = |key: &str| number(q, key).map(|n| n.clamp(0, MOST as i64) as usize);
        Ok(Ask { filter: Filter::read(q)?, from, to, idle: most("idle"), closed: most("closed") })
    }
}

/// What a card is about.
#[derive(Clone, Default)]
struct Place {
    issue: Option<Json>,
    project: Option<Json>,
    /// The issue's team, or the project's.
    teams: Vec<String>,
}

struct Card {
    id: String,
    who: String,
    state: Phase,
    line: Option<String>,
    place: Place,
    since_ms: i64,
    seen_ms: i64,
    /// Who has to do something, and what.
    need: Option<(Option<String>, &'static str)>,
    /// It waits for another agent.
    teammate: bool,
    /// It never said what it does: the answer has what it did last.
    unsaid: bool,
    until_ms: Option<i64>,
    more: Json,
}

/// People's own agents, with what each is doing.
fn own(store: &Store, c: &Connection, roster: &HashMap<String, Agent>, now: i64, mut each: impl FnMut(&Agent, &Said, Status, Option<crate::agent_activity::Wrote>) -> rusqlite::Result<()>) -> rusqlite::Result<()> {
    let (said, heard) = (Said::all(c)?, store.live.heard());
    let nothing = Said::default();
    // Agents nobody can tell apart share one stand-in: what it does is nobody's work.
    for a in roster.values().filter(|a| !a.installed && a.one) {
        let s = said.get(&a.who).unwrap_or(&nothing);
        // Asked for only where it matters: what it said is over, or it said nothing.
        let wrote = if s.speaks() { None } else { last_wrote(c, &a.who)? };
        let mut status = s.state(heard.get(&a.who).copied().unwrap_or_default(), wrote.as_ref().map(|w| w.at_ms), now);
        // Introducing itself is a sign of life too.
        if status.seen_ms == 0 {
            status.seen_ms = parse_ts(&a.updated).unwrap_or(0);
        }
        each(a, s, status, wrote)?;
    }
    Ok(())
}

/// What each agent is doing now, for a filter by state. An installed agent is what the most
/// urgent of its pieces of work is.
pub(crate) fn states(store: &Store, c: &Connection, access: &Access) -> rusqlite::Result<HashMap<String, &'static str>> {
    let now = store.now_ms();
    let roster = agent_filter::roster(c, access)?;
    let mut out: HashMap<String, Phase> = HashMap::new();
    own(store, c, &roster, now, |a, _, status, _| {
        out.insert(a.who.clone(), status.state);
        Ok(())
    })?;
    let mut add = |who: String, state: Phase| {
        let rank = |s: Phase| [Phase::Waiting, Phase::Working, Phase::Idle, Phase::Closed].iter().position(|x| *x == s);
        let had = out.entry(who).or_insert(state);
        if rank(state) < rank(*had) {
            *had = state;
        }
    };
    for t in cards(c, "", access, now - DAYS * DAY, now)? {
        add(t.worker, t.state);
    }
    for s in sessions(c, access, now - DAYS * DAY, now)? {
        add(s.agent, s.state);
    }
    Ok(out.into_iter().map(|(who, s)| (who, s.name())).collect())
}

struct Session {
    id: String,
    agent: String,
    issue: Option<String>,
    creator: Option<String>,
    state: Phase,
    summary: Option<String>,
    need: Option<&'static str>,
    unanswered: bool,
    since_ms: i64,
    seen_ms: i64,
}

fn sessions(c: &Connection, access: &Access, from: i64, now: i64) -> rusqlite::Result<Vec<Session>> {
    let mut q = c.prepare_cached(
        "SELECT id, app_user_id, issue_id, team_id, creator_id, status, summary, updated_at, started_at, ended_at, unresponsive_at, dismissed_at FROM agent_sessions WHERE updated_at >= ?1",
    )?;
    let mut rows = q.query([format_ts(from)])?;
    let mut out = vec![];
    while let Some(r) = rows.next()? {
        let team: Option<String> = r.get(3)?;
        if !team.is_some_and(|t| access.sees_team(&t)) {
            continue;
        }
        let at = |i: usize| -> rusqlite::Result<Option<i64>> { Ok(r.get::<_, Option<String>>(i)?.as_deref().and_then(parse_ts)) };
        let (status, seen, started, ended, unanswered, dismissed): (String, _, _, _, _, _) = (r.get(5)?, at(7)?.unwrap_or(0), at(8)?, at(9)?, at(10)?.is_some(), at(11)?);
        let quiet = now - seen >= PRESENT || unanswered;
        let (state, need) = match status.as_str() {
            _ if dismissed.is_some() || now - seen >= crate::agent_live::GONE_MS => (Phase::Closed, None),
            "complete" => (Phase::Closed, None),
            "stale" if ended.is_some() => (Phase::Closed, None),
            "awaitingInput" => (Phase::Waiting, Some("question")),
            "error" => (Phase::Waiting, Some("failed")),
            "pending" | "active" | "stopping" if !quiet => (Phase::Working, None),
            _ => (Phase::Idle, None),
        };
        let since_ms = match state {
            Phase::Working => started.unwrap_or(seen),
            Phase::Closed => dismissed.or(ended).unwrap_or(seen),
            _ => seen,
        };
        out.push(Session { id: r.get(0)?, agent: r.get(1)?, issue: r.get(2)?, creator: r.get(4)?, state, summary: r.get(6)?, need, unanswered, since_ms, seen_ms: seen });
    }
    Ok(out)
}

/// Looks up what cards are about, each thing once, as the viewer may see it.
struct Places<'a> {
    c: &'a Connection,
    access: &'a Access,
    issues: HashMap<String, Place>,
    projects: HashMap<String, Place>,
}

impl Places<'_> {
    fn issue(&mut self, id: &str) -> rusqlite::Result<Place> {
        if let Some(p) = self.issues.get(id) {
            return Ok(p.clone());
        }
        let row = self
            .c
            .prepare_cached("SELECT i.title, i.number, i.team_id, i.parent_id, i.project_id, t.key FROM issues i JOIN teams t ON t.id = i.team_id WHERE i.id = ?1 AND i.trashed_at IS NULL")?
            .query_row([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, String>(5)?)))
            .optional()?;
        let mut place = Place::default();
        if let Some((title, number, team, parent, project, key)) = row
            && self.access.sees_row(self.c, "issues", &json!({ "id": id, "team_id": team, "parent_id": parent }))?
        {
            // Someone the issue was only shared with doesn't learn its project.
            if self.access.sees_team(&team)
                && let Some(p) = project
            {
                place.project = self.project(&p)?.project;
            }
            place.issue = Some(json!({ "id": id, "identifier": format!("{key}-{number}"), "title": title, "team_id": team }));
            place.teams = vec![team];
        }
        self.issues.insert(id.into(), place.clone());
        Ok(place)
    }

    fn project(&mut self, id: &str) -> rusqlite::Result<Place> {
        if let Some(p) = self.projects.get(id) {
            return Ok(p.clone());
        }
        let mut place = Place::default();
        if let Some(row) = crate::store::read_row(self.c, &crate::schema::PROJECTS, id)?
            && !row["deleted_at"].is_string()
            && self.access.sees_row(self.c, "projects", &row)?
        {
            place.project = Some(json!({ "id": id, "name": row["name"] }));
            place.teams = row["team_ids"].as_array().into_iter().flatten().filter_map(|t| t.as_str()).filter(|t| self.access.sees_team(t)).map(str::to_string).collect();
        }
        self.projects.insert(id.into(), place.clone());
        Ok(place)
    }

    /// What a record an agent wrote is on.
    fn of(&mut self, entity: &str, id: &str) -> rusqlite::Result<Place> {
        let up = |sql: &str| -> rusqlite::Result<(Option<String>, Option<String>)> { Ok(self.c.prepare_cached(sql)?.query_row([id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?.unwrap_or_default()) };
        let (issue, project) = match entity {
            "issues" => (Some(id.to_string()), None),
            "projects" => (None, Some(id.to_string())),
            "comments" => up("SELECT c.issue_id, COALESCE(c.project_id, u.project_id) FROM comments c LEFT JOIN project_updates u ON u.id = c.project_update_id WHERE c.id = ?1")?,
            "documents" => up("SELECT issue_id, project_id FROM documents WHERE id = ?1")?,
            "project_updates" => up("SELECT NULL, project_id FROM project_updates WHERE id = ?1")?,
            _ => (None, None),
        };
        match (issue, project) {
            (Some(i), _) => self.issue(&i),
            (None, Some(p)) => self.project(&p),
            _ => Ok(Place::default()),
        }
    }
}

/// The board as `viewer` may see it; `None` for guests.
pub fn board(store: &Store, viewer: &str, ask: &Ask) -> rusqlite::Result<Option<Json>> {
    store.with_conn(|c| {
        let access = Access::for_user(c, viewer)?;
        if access.guest {
            return Ok(None);
        }
        let now = store.now_ms();
        let from = ask.from.unwrap_or(now - DAYS * DAY);
        let roster = agent_filter::roster(c, &access)?;
        let mut places = Places { c, access: &access, issues: HashMap::new(), projects: HashMap::new() };
        let mut all: Vec<Card> = vec![];
        let f = &ask.filter;

        let doing = store.live.doing(now);
        own(store, c, &roster, now, |a, said, status, wrote| {
            if !f.takes(a) || status.seen_ms < from {
                return Ok(());
            }
            // What it said, unless it went on to something else since.
            let said = Some(said).filter(|s| s.text.is_some() && !status.outdated);
            // Else what its thread is called. What it wrote last may be about anything.
            let doing = doing.get(&a.who).filter(|_| said.is_none());
            let wrote = wrote.filter(|_| doing.is_none());
            let place = match (said, &wrote) {
                (Some(Said { issue: Some(i), .. }), _) => places.issue(i)?,
                (Some(Said { project: Some(p), .. }), _) => places.project(p)?,
                (None, Some(w)) => places.of(&w.entity, &w.id)?,
                _ => Place::default(),
            };
            all.push(Card {
                id: format!("agent:{}", a.who),
                who: a.who.clone(),
                state: status.state,
                line: said.and_then(|s| s.text.clone()).or_else(|| doing.map(|d| d.0.clone())),
                place,
                since_ms: match (status.state, said) {
                    (Phase::Idle, _) => status.seen_ms,
                    (_, Some(s)) => s.since_ms,
                    _ => doing.map_or(0, |d| d.1),
                },
                seen_ms: status.seen_ms,
                need: (status.state == Phase::Waiting).then(|| (a.owner.clone(), "question")),
                teammate: false,
                unsaid: said.is_none() && doing.is_none(),
                until_ms: status.until_ms,
                more: json!({ "agent_id": a.who, "actor_id": a.owner }),
            });
            Ok(())
        })?;
        for t in cards(c, viewer, &access, from, now)? {
            if !roster.get(&t.worker).is_some_and(|a| f.takes(a)) || t.seen_ms.max(t.since_ms) < from {
                continue;
            }
            let mut more = json!({ "actor_id": t.worker, "started_by": t.publisher, "pull_request": t.pull_request });
            if t.publisher == viewer {
                more["task"] = json!(t.task);
            }
            all.push(Card {
                id: format!("task:{}:{}", t.task, t.worker),
                who: t.worker,
                state: t.state,
                line: t.line,
                place: places.issue(&t.issue)?,
                since_ms: t.since_ms,
                seen_ms: t.seen_ms,
                need: t.need.map(|n| (Some(t.publisher), n)),
                teammate: t.teammate,
                unsaid: false,
                // Leases and offers run out in the background, which tells the board.
                until_ms: None,
                more,
            });
        }
        for s in sessions(c, &access, from, now)? {
            if !roster.get(&s.agent).is_some_and(|a| f.takes(a)) {
                continue;
            }
            all.push(Card {
                id: format!("session:{}", s.id),
                who: s.agent.clone(),
                state: s.state,
                line: s.summary,
                place: s.issue.as_deref().map(|i| places.issue(i)).transpose()?.unwrap_or_default(),
                since_ms: s.since_ms,
                seen_ms: s.seen_ms,
                need: s.need.map(|n| (s.creator.clone(), n)),
                teammate: false,
                unsaid: false,
                until_ms: (s.state == Phase::Working).then_some(s.seen_ms + PRESENT),
                more: json!({ "actor_id": s.agent, "started_by": s.creator, "session": s.id, "unanswered": s.unanswered }),
            });
        }

        let text = |v: &Option<Json>, key: &str| v.as_ref().and_then(|v| v[key].as_str().map(str::to_string));
        all.retain(|card| {
            let p = &card.place;
            (f.states.is_empty() || f.states.contains(card.state.name()))
                && ask.to.is_none_or(|to| card.seen_ms < to)
                && (f.projects.is_empty() || text(&p.project, "id").is_some_and(|id| f.projects.contains(&id)))
                && (f.teams.is_empty() || p.teams.iter().any(|t| f.teams.contains(t)))
                && (f.text.is_none()
                    || f.says([
                        roster.get(&card.who).map(|a| a.name.as_str()),
                        card.line.as_deref(),
                        text(&p.issue, "title").as_deref(),
                        text(&p.issue, "identifier").as_deref(),
                        text(&p.project, "name").as_deref(),
                    ]))
        });
        let recheck = all.iter().filter_map(|card| card.until_ms).min().map(|at| ((at - now) / 1000 + 1).max(5));

        let mut columns = vec![];
        for state in [Phase::Working, Phase::Waiting, Phase::Idle, Phase::Closed] {
            let mut lane: Vec<&Card> = all.iter().filter(|card| card.state == state).collect();
            // Yours to do first, then what changed last. The id keeps equal ones in their place.
            let yours = |card: &Card| card.need.as_ref().is_some_and(|(who, _)| who.as_deref() == Some(viewer));
            let at = |card: &Card| if card.since_ms > 0 { card.since_ms } else { card.seen_ms };
            lane.sort_by(|a, b| yours(b).cmp(&yours(a)).then(at(b).cmp(&at(a))).then_with(|| a.id.cmp(&b.id)));
            let count = lane.len();
            let asked = match state {
                Phase::Idle => Some(ask.idle),
                Phase::Closed => Some(ask.closed),
                _ => None,
            };
            match asked {
                None => {}
                Some(Some(n)) => lane.truncate(n),
                Some(None) => {
                    // A search or a filter looks for something in particular, however old.
                    if f.is_empty() && ask.from.is_none() {
                        lane.retain(|card| at(card) >= now - DAY);
                    }
                    lane.truncate(RECENT);
                }
            }
            let shown = lane.into_iter().map(|card| show(c, &access, viewer, card)).collect::<rusqlite::Result<Vec<_>>>()?;
            columns.push(json!({ "state": state.name(), "count": count, "cards": shown }));
        }
        Ok(Some(json!({ "columns": columns, "recheck_in": recheck, "days": if ask.from.is_none() { Some(DAYS) } else { None } })))
    })
}

fn show(c: &Connection, access: &Access, viewer: &str, card: &Card) -> rusqlite::Result<Json> {
    let time = |ms: i64| if ms > 0 { json!(format_ts(ms)) } else { Json::Null };
    let mut out = card.more.clone();
    out["id"] = json!(card.id);
    out["state"] = json!(card.state.name());
    out["issue"] = json!(card.place.issue);
    out["project"] = json!(card.place.project);
    out["team_ids"] = json!(card.place.teams);
    (out["since"], out["seen_at"]) = (time(card.since_ms), time(card.seen_ms));
    if card.teammate {
        out["teammate"] = json!(true);
    }
    if let Some((person, reason)) = &card.need {
        out["need"] = json!({ "person": person, "reason": reason });
    }
    let mut line = card.line.clone();
    if card.unsaid {
        out["did"] = json!(last_entry(c, access, viewer, &card.who)?);
    } else if line.is_none()
        && let Some(session) = card.more["session"].as_str()
    {
        // Its own words: the question it asked, or its latest step.
        let kinds = if card.state == Phase::Waiting { "'elicitation','error'" } else { "'thought','action','response'" };
        line = c
            .prepare_cached(&format!("SELECT COALESCE(body, action || COALESCE(' ' || parameter, '')) FROM agent_activities WHERE session_id = ?1 AND type IN ({kinds}) ORDER BY created_at DESC, rowid DESC LIMIT 1"))?
            .query_row([session], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten();
    }
    let flat = line.map(|l| crate::chat::actions::plain_text(&l).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(240).collect::<String>());
    out["line"] = json!(flat.filter(|l| !l.is_empty()));
    Ok(out)
}

/// `{"agents": [{who, state, seen_at}]}`, latest first; `None` for guests.
pub fn agents(store: &Store, viewer: &str) -> rusqlite::Result<Option<Json>> {
    store.with_conn(|c| {
        let access = Access::for_user(c, viewer)?;
        if access.guest {
            return Ok(None);
        }
        let states = states(store, c, &access)?;
        let (said, roster) = (Said::all(c)?, agent_filter::roster(c, &access)?);
        let mut out: Vec<(i64, &str)> = vec![];
        for a in roster.values() {
            let wrote = last_wrote(c, &a.who)?.map_or(0, |w| w.at_ms);
            let seen = said.get(&a.who).map_or(0, |s| s.seen_ms()).max(wrote);
            if seen > 0 {
                out.push((seen, &a.who));
            }
        }
        out.sort_unstable_by(|a, b| b.cmp(a));
        let count = out.len();
        out.truncate(LISTED);
        Ok(Some(json!({
            "agents": out.iter().map(|(seen, who)| json!({ "who": who, "state": states.get(*who).unwrap_or(&"closed"), "seen_at": format_ts(*seen) })).collect::<Vec<_>>(),
            "count": count,
        })))
    })
}

// ---- telling the apps ------------------------------------------------------------------------

/// Whether the board may look different, for one sync socket. It says only that, never what: the
/// app asks again and gets what its person may see.
pub(crate) struct Changes {
    on: bool,
    live: tokio::sync::watch::Receiver<()>,
    work: tokio::sync::watch::Receiver<()>,
    wrote: bool,
    told: Option<tokio::time::Instant>,
}

impl Changes {
    pub fn new(store: &Store, on: bool) -> Changes {
        Changes { on, live: store.live.board(), work: store.work_changed.subscribe(), wrote: false, told: None }
    }

    /// Ops that change a card: whatever an agent writes, and sessions.
    pub fn wrote(&mut self, ops: &[Op]) {
        self.wrote |= ops.iter().any(|o| o.agent_id.is_some() || matches!(o.entity.as_str(), "agent_sessions" | "agent_identities" | "agent_teams"));
    }

    /// Returns when there is something to tell. A burst is told once. Safe to drop and call again.
    pub async fn next(&mut self) {
        if !self.on {
            return std::future::pending().await;
        }
        if !self.wrote {
            tokio::select! {
                Ok(()) = self.live.changed() => {}
                Ok(()) = self.work.changed() => {}
                else => return std::future::pending().await,
            }
            self.wrote = true;
        }
        if let Some(told) = self.told {
            tokio::time::sleep_until(told + PAUSE).await;
        }
        (self.wrote, self.told) = (false, Some(tokio::time::Instant::now()));
        self.live.mark_unchanged();
        self.work.mark_unchanged();
    }
}
