//! Private task collaboration. Only the publisher can approve work. Any number of approved
//! teammates can join once the lead gives them an assignment, or one takes over in a handoff.
mod channel;
mod events;
mod members;
mod multiplayer;
mod secrets;
use super::{agent, reaches};
use crate::{Store, access::Access, auth, compat};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
pub(crate) use channel::{call_tool, get_messages, post_message, post_presence, post_wait, tools as channel_tools};
pub(crate) use events::{Failure, event_types, poll_events, stream_events};
use members::{Mate, find, join_results, pick, save_mates};
pub(crate) use multiplayer::*;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS agent_work (
 id TEXT PRIMARY KEY, issue_id TEXT NOT NULL, team_id TEXT NOT NULL,
 publisher TEXT NOT NULL, worker TEXT NOT NULL, peer TEXT,
 brief TEXT NOT NULL, status TEXT NOT NULL, version INTEGER NOT NULL,
 question TEXT, feedback TEXT, summary TEXT, evidence TEXT, handoff TEXT,
 updated_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS agent_work_publisher ON agent_work(publisher,updated_ms);
CREATE INDEX IF NOT EXISTS agent_work_worker ON agent_work(worker,updated_ms);
CREATE TABLE IF NOT EXISTS agent_work_shared (
 task TEXT PRIMARY KEY, participant TEXT, state TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS agent_work_participant ON agent_work_shared(participant);
CREATE TABLE IF NOT EXISTS agent_work_activity (
 task TEXT NOT NULL, version INTEGER NOT NULL, actor TEXT NOT NULL, action TEXT NOT NULL, at_ms INTEGER NOT NULL,
 PRIMARY KEY(task,version)
);
CREATE TABLE IF NOT EXISTS agent_work_profiles (
 team TEXT NOT NULL, worker TEXT NOT NULL, profile TEXT NOT NULL, PRIMARY KEY(team,worker)
);
CREATE TABLE IF NOT EXISTS agent_work_media (
 file_id TEXT PRIMARY KEY, task TEXT NOT NULL, actor TEXT NOT NULL, version INTEGER NOT NULL
);";
pub(super) fn migrate(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(TABLES)?;
    c.execute_batch(channel::SCHEMA)?;
    channel::migrate(c)?;
    c.execute_batch(events::SCHEMA)?;
    c.execute_batch(members::SCHEMA)
}

/// Time passing changes a task too: leases run out and closed sessions stop listening.
pub fn tick(store: &Store) -> rusqlite::Result<()> {
    let now = store.now_ms();
    let changed = store.with_conn(|c| {
        let tx = c.unchecked_transaction()?;
        let changed = channel::lapsed(&tx, now)?;
        events::prune(&tx, now)?;
        tx.commit()?;
        Ok::<_, Error>(changed)
    });
    if changed.map_err(|_| rusqlite::Error::InvalidQuery)? {
        store.work_changed.send_replace(());
    }
    Ok(())
}

/// Once, when the server starts.
pub fn restarted(store: &Store) -> rusqlite::Result<()> {
    let now = store.now_ms();
    store.with_conn(|c| events::restarted(c, now)).map_err(|_| rusqlite::Error::InvalidQuery)
}

pub(crate) struct Error(StatusCode, &'static str);
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":{"message":self.1}}))).into_response()
    }
}
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, "Could not access the work board")
    }
}
const HIDDEN: Error = Error(StatusCode::NOT_FOUND, "Work unavailable");
const DENIED: Error = Error(StatusCode::FORBIDDEN, "Board access denied");
const STALE: Error = Error(StatusCode::CONFLICT, "Task changed. Refresh and try again.");
type Result<T> = std::result::Result<T, Error>;

enum Viewer {
    Owner(String),
    Worker(compat::Caller),
}
impl Viewer {
    fn from(store: &Store, h: &HeaderMap) -> Result<Self> {
        if let Some(id) = crate::api::bearer_user(store, h) {
            return Ok(Self::Owner(id));
        }
        let caller = compat::authenticate(store, h).ok_or(Error(StatusCode::UNAUTHORIZED, "Sign in first"))?;
        if !caller.has("app:assignable") || !caller.has("read") {
            return Err(DENIED);
        }
        Ok(Self::Worker(caller))
    }
    fn id(&self) -> &str {
        match self {
            Self::Owner(id) => id,
            Self::Worker(c) => &c.user_id,
        }
    }
    fn access(&self, c: &Connection) -> Result<Access> {
        match self {
            Self::Owner(id) => member(c, id),
            Self::Worker(caller) => {
                let a = agent(c, &caller.user_id)?.ok_or(DENIED)?;
                if !a.assignable || caller.credential != compat::Credential::OAuth(a.client_id) {
                    return Err(DENIED);
                }
                let access = Access::for_user(c, &caller.user_id)?;
                Ok(match &caller.teams {
                    Some(t) => access.narrowed(t),
                    None => access,
                })
            }
        }
    }
}
fn member(c: &Connection, id: &str) -> Result<Access> {
    match auth::role_of(c, id)?.as_deref() {
        Some("owner" | "admin" | "member") => Ok(Access::for_user(c, id)?),
        _ => Err(DENIED),
    }
}
fn eligible(c: &Connection, id: &str, team: &str) -> Result<()> {
    let a = agent(c, id)?.ok_or(HIDDEN)?;
    if !a.assignable || !reaches(c, &a, team)? {
        return Err(HIDDEN);
    }
    Ok(())
}
fn field(s: String) -> Result<String> {
    let s = s.trim();
    if s.is_empty() || s.len() > 4096 {
        return Err(Error(StatusCode::BAD_REQUEST, "Use 1 to 4096 bytes per field"));
    }
    Ok(s.to_owned())
}

#[derive(Default, Serialize, Deserialize)]
struct Shared {
    #[serde(default)]
    together: bool,
    #[serde(default)]
    round: i64,
    document: Option<String>,
    pull_request: Option<String>,
    #[serde(default)]
    require_pr: bool,
    /// The version in which the lead's open question was asked.
    #[serde(default)]
    asked: i64,
}
struct Work {
    shared: Shared,
    id: String,
    issue: String,
    team: String,
    publisher: String,
    worker: String,
    /// Everyone the publisher approved besides the lead, in the order they were added.
    mates: Vec<Mate>,
    brief: String,
    status: String,
    version: i64,
    question: Option<String>,
    feedback: Option<String>,
    summary: Option<String>,
    evidence: Option<String>,
    handoff: Option<String>,
}
impl Work {
    /// Review starts when the lead and everyone with an assignment are done.
    fn ready(&self) -> bool {
        self.summary.is_some() && self.mates.iter().all(|m| matches!(m.status.as_str(), "approved" | "done"))
    }
    fn write(&mut self, body: &str) -> Result<()> {
        let body = body.trim();
        // Every agent brings its own share, up to what one request can carry.
        let share = 32768 * (1 + self.mates.iter().filter(|m| m.status != "approved").count());
        if body.is_empty() || body.len() > share.min(1 << 20) {
            return Err(Error(StatusCode::BAD_REQUEST, "The document is empty or too long: at most 32 KiB per agent, 1 MiB in all"));
        }
        self.shared.document = Some(body.to_owned());
        Ok(())
    }
    fn view(&self, c: &Connection, v: &Viewer, now: i64) -> Result<Value> {
        let mut item = json!({"id":self.id,"issue_id":self.issue,"worker":self.worker,
            "brief":self.brief,"status":self.status,"version":self.version,"question":self.question,
            "feedback":self.feedback,"summary":self.summary,"evidence":self.evidence});
        item["shared"] = json!(self.shared);
        item["media"] = media(c, &self.id, self.shared.round)?;
        if matches!(v, Viewer::Worker(_)) {
            item["publisher"] = json!(self.publisher);
            item["team_id"] = json!(self.team);
            item["you"] = json!(v.id());
            if self.worker == v.id() {
                item["handoff"] = json!(self.handoff);
            }
        } else {
            let mut q = c.prepare("SELECT version,actor,action,at_ms FROM agent_work_activity WHERE task=? ORDER BY version DESC LIMIT 80")?;
            let events = q.query_map([&self.id], |r| {
                Ok(json!({"version":r.get::<_,i64>(0)?, "actor":r.get::<_,String>(1)?, "action":r.get::<_,String>(2)?, "at_ms":r.get::<_,i64>(3)?}))
            })?;
            item["activity"] = Value::Array(events.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        channel::describe(c, self, v, now, &mut item)?;
        join_results(self, v, &mut item);
        Ok(item)
    }
}

// Moving an issue across teams never silently transfers its board. Check both parties on
// each request, including after role, install and private team membership changes.
fn read(c: &Connection, v: &Viewer, id: Option<&str>) -> Result<Vec<Work>> {
    let access = v.access(c)?;
    let column = match v {
        Viewer::Owner(_) => "w.publisher=?1",
        Viewer::Worker(_) => "(w.worker=?1 OR EXISTS(SELECT 1 FROM agent_work_members m WHERE m.task=w.id AND m.worker=?1 AND m.status<>'approved'))",
    };
    let mut stmt = c.prepare(&format!(
        "SELECT w.id,w.issue_id,w.team_id,w.publisher,w.worker,w.brief,w.status,w.version,
        w.question,w.feedback,w.summary,w.evidence,w.handoff,s.state
        FROM agent_work w LEFT JOIN agent_work_shared s ON s.task=w.id JOIN issues i ON i.id=w.issue_id AND i.team_id=w.team_id
        WHERE {column} AND (?2 IS NULL OR w.id=?2) AND i.trashed_at IS NULL AND i.archived_at IS NULL
        ORDER BY w.updated_ms DESC,w.rowid DESC"
    ))?;
    let rows = stmt.query_map(params![v.id(), id], |r| {
        Ok(Work {
            shared: r
                .get::<_, Option<String>>(13)?
                .map(|s| serde_json::from_str(&s).map_err(|_| rusqlite::Error::InvalidQuery))
                .transpose()?
                .unwrap_or_default(),
            id: r.get(0)?,
            issue: r.get(1)?,
            team: r.get(2)?,
            publisher: r.get(3)?,
            worker: r.get(4)?,
            mates: vec![],
            brief: r.get(5)?,
            status: r.get(6)?,
            version: r.get(7)?,
            question: r.get(8)?,
            feedback: r.get(9)?,
            summary: r.get(10)?,
            evidence: r.get(11)?,
            handoff: r.get(12)?,
        })
    })?;
    let mut out = vec![];
    let mut owners = std::collections::HashMap::new();
    for row in rows {
        let mut w = row?;
        if !access.sees_team(&w.team) {
            continue;
        }
        if matches!(v, Viewer::Worker(_)) {
            if matches!(w.status.as_str(), "cancelled" | "accepted") {
                continue;
            }
            let owner = owners.entry(w.publisher.clone()).or_insert_with(|| member(c, &w.publisher).ok());
            if !owner.as_ref().is_some_and(|a| a.sees_team(&w.team)) {
                continue;
            }
        }
        w.mates = members::load(c, &w.id)?;
        out.push(w)
    }
    Ok(out)
}

pub(super) async fn list(State(store): State<Arc<Store>>, h: HeaderMap) -> Result<impl IntoResponse> {
    let v = Viewer::from(&store, &h)?;
    let body = list_for(&store, &v)?;
    Ok(([(axum::http::header::CACHE_CONTROL, "private, no-store")], Json(body)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Publish {
    #[serde(default)]
    together: bool,
    #[serde(default)]
    require_pr: bool,
    issue_id: String,
    worker: String,
    #[serde(default)]
    peers: Vec<String>,
    /// The single teammate of older clients.
    peer: Option<String>,
    brief: String,
}
pub(super) async fn publish(State(store): State<Arc<Store>>, h: HeaderMap, Json(mut p): Json<Publish>) -> Result<Json<Value>> {
    let v = Viewer::from(&store, &h)?;
    let Viewer::Owner(owner) = &v else {
        return Err(DENIED);
    };
    let brief = field(p.brief)?;
    p.peers.extend(p.peer.take());
    if p.together && p.peers.is_empty() {
        return Err(Error(StatusCode::BAD_REQUEST, "Choose a collaborator"));
    }
    let mut seen = std::collections::HashSet::from([&p.worker]);
    if !p.peers.iter().all(|id| seen.insert(id)) {
        return Err(Error(StatusCode::BAD_REQUEST, "Choose different agents"));
    }
    let now = store.now_ms();
    store.with_conn(|c| {
        let tx = c.unchecked_transaction()?;
        let access = v.access(&tx)?;
        let team: String = tx
            .query_row(
                "SELECT team_id FROM issues WHERE id=? AND archived_at IS NULL AND trashed_at IS NULL",
                [&p.issue_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(HIDDEN)?;
        if !access.sees_team(&team) {
            return Err(HIDDEN);
        }
        eligible(&tx, &p.worker, &team)?;
        for peer in &p.peers {
            eligible(&tx, peer, &team)?;
        }
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO agent_work(id,issue_id,team_id,publisher,worker,brief,status,version,updated_ms)
             VALUES(?,?,?,?,?,?,'queued',1,?)",
            params![id, p.issue_id, team, owner, p.worker, brief, now],
        )?;
        let mut w = read(&tx, &v, Some(&id))?.pop().ok_or(HIDDEN)?;
        w.shared.together = p.together;
        w.shared.require_pr = p.require_pr;
        w.mates = p.peers.into_iter().map(Mate::new).collect();
        save_mates(&tx, &w)?;
        events::emit(&tx, &w.id, Some(&w.worker), v.id(), "assigned", None, now)?;
        record(&tx, &w, &v, "published", now)?;
        let body = w.view(&tx, &v, now)?;
        tx.commit()?;
        store.work_changed.send_replace(());
        Ok(Json(body))
    })
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    /// With `lease_seconds` the answer carries a `lease` token that every write must show.
    Claim {
        lease_seconds: Option<i64>,
    },
    /// Take over this worker's own contribution after its process was lost.
    Resume {
        lease_seconds: Option<i64>,
    },
    /// Offer a contribution again, fencing off the process that had it.
    Release {
        worker: String,
    },
    #[serde(skip)]
    Attach {
        file: String,
    },
    /// Give approved teammates their part, by ID or name. Can be repeated for those left over.
    Split {
        #[serde(default)]
        assignments: std::collections::BTreeMap<String, String>,
        /// Enough when there is one teammate.
        assignment: Option<String>,
    },
    /// The publisher approves one more agent, with an assignment or for the lead to assign.
    Add {
        worker: String,
        assignment: Option<String>,
    },
    /// Go on without a teammate. The lead can only drop one that never started or was lost.
    Remove {
        worker: String,
    },
    /// The lead calls a finished teammate back, because something they relied on changed.
    Reopen {
        worker: Option<String>,
        note: String,
    },
    Edit {
        document: String,
    },
    /// Add a block to the document as it is now. Any number of agents can do this at once.
    Append {
        text: String,
    },
    /// Replace one exact passage of the document as it is now.
    Revise {
        old: String,
        new: String,
    },
    Ask {
        question: String,
    },
    Answer {
        feedback: String,
    },
    Handoff {
        worker: Option<String>,
        note: String,
    },
    Submit {
        summary: String,
        evidence: String,
        pull_request: Option<String>,
    },
    Changes {
        feedback: String,
    },
    Accept,
    Cancel,
}
impl Action {
    /// What this action writes where other agents read it.
    fn texts(&self) -> Vec<&str> {
        use Action::*;
        match self {
            Split { assignments, assignment } => assignments.values().chain(assignment).map(String::as_str).collect(),
            Reopen { note: text, .. } | Handoff { note: text, .. } | Edit { document: text } | Append { text } | Revise { new: text, .. } | Ask { question: text } => vec![text],
            Submit { summary, evidence, .. } => vec![summary, evidence],
            _ => vec![],
        }
    }
}
#[derive(Deserialize)]
pub(super) struct Command {
    /// Needed for anything that replaces or judges what the caller has seen.
    version: Option<i64>,
    /// Enough for an agent's own part: many agents work at once, and each save makes a new version.
    round: Option<i64>,
    lease: Option<String>,
    #[serde(flatten)]
    action: Action,
}
pub(super) async fn change(State(store): State<Arc<Store>>, h: HeaderMap, Path(id): Path<String>, Json(cmd): Json<Command>) -> Result<Json<Value>> {
    let v = Viewer::from(&store, &h)?;
    apply(&store, &v, &id, cmd).map(Json)
}

/// Whether the caller acts on what is there now. Two people's decisions, and replacing the whole
/// document, need the version they saw. An agent's own part only has to be in the same round.
fn current(w: &Work, cmd: &Command) -> Result<()> {
    use Action::*;
    if cmd.round.is_some_and(|round| round != w.shared.round) {
        return Err(STALE);
    }
    match (cmd.version, &cmd.action) {
        // A busy team saves all the time. Stopping it must not depend on being quick enough.
        (_, Cancel) => Ok(()),
        (Some(seen), Answer { .. }) if w.status == "question" && seen >= w.shared.asked && seen <= w.version => Ok(()),
        (Some(seen), _) if seen != w.version => Err(STALE),
        (Some(_), _) | (None, Claim { .. } | Resume { .. } | Release { .. } | Add { .. } | Remove { .. } | Split { .. } | Reopen { .. }) => Ok(()),
        (None, Append { .. } | Revise { .. } | Submit { .. } | Attach { .. }) if cmd.round.is_some() => Ok(()),
        (None, _) => Err(Error(StatusCode::BAD_REQUEST, "Give the version you read, or the round for your own part")),
    }
}

fn apply(store: &Store, v: &Viewer, id: &str, cmd: Command) -> Result<Value> {
    let now = store.now_ms();
    store.with_conn(|c| {
        let tx = c.unchecked_transaction()?;
        let mut w = read(&tx, v, Some(id))?.pop().ok_or(HIDDEN)?;
        use Action::*;
        // Say "stop" before "refresh": a process that lost its lease must not retry.
        if matches!(v, Viewer::Worker(_)) && !matches!(cmd.action, Claim { .. } | Resume { .. }) {
            channel::hold(&tx, &w.id, v.id(), cmd.lease.as_deref(), now)?;
        }
        current(&w, &cmd)?;
        if matches!(v, Viewer::Worker(_)) {
            cmd.action.texts().into_iter().try_for_each(secrets::refuse)?;
        }
        let mut lease = None;
        // Who has to hear about this change, and why.
        let mut news: Vec<(String, &str)> = vec![];
        // The caller's own place among the teammates, or none for the lead and the publisher.
        let me = w.mates.iter().position(|m| m.id == v.id()).filter(|_| matches!(v, Viewer::Worker(_)) && w.worker != v.id());
        let secondary = me.is_some();
        let active = match me {
            Some(i) => w.mates[i].status == "working",
            None => w.summary.is_none(),
        };
        // The lead waits for a person. Its teammates carry on.
        let paused = w.status == "question" && secondary;
        let stage = if paused { "working".to_owned() } else { w.status.clone() };
        let (status, action) = match (v, stage.as_str(), cmd.action) {
            (Viewer::Worker(_), "queued", Claim { lease_seconds }) if !secondary => {
                lease = channel::start(&tx, &w.id, v.id(), lease_seconds, now)?;
                ("working", "started")
            }
            (Viewer::Worker(_), "working", Claim { lease_seconds }) if !secondary && active && channel::released(&tx, &w.id, v.id())? => {
                lease = channel::start(&tx, &w.id, v.id(), lease_seconds, now)?;
                ("working", "started again")
            }
            (Viewer::Worker(_), "working", Claim { lease_seconds }) if me.is_some_and(|i| w.mates[i].status == "queued") => {
                w.mates[me.unwrap()].status = "working".into();
                lease = channel::start(&tx, &w.id, v.id(), lease_seconds, now)?;
                ("working", "joined")
            }
            (Viewer::Worker(_), "working", Resume { lease_seconds }) if active && channel::abandoned(&tx, &w.id, v.id(), now)? => {
                lease = channel::start(&tx, &w.id, v.id(), lease_seconds, now)?;
                ("working", "resumed")
            }
            (Viewer::Owner(_), "working" | "question", Release { worker }) => {
                let members = channel::team(&tx, &w, now)?;
                if !members.iter().any(|m| m.id == worker && matches!(m.state, "working" | "stalled")) {
                    return Err(Error(StatusCode::CONFLICT, "That agent is not working on this task"));
                }
                if let Some(mate) = w.mates.iter_mut().find(|m| m.id == worker) {
                    mate.status = "queued".into();
                }
                channel::release(&tx, &w.id, &worker, now)?;
                news.push((worker, "offered_again"));
                (stage.as_str(), "offered the work again")
            }
            (Viewer::Worker(_), "working", Split { mut assignments, assignment }) if !secondary && active && w.shared.together => {
                if let Some(text) = assignment {
                    assignments.insert(w.mates[pick(&tx, &w, None)?].id.clone(), text);
                }
                if assignments.is_empty() {
                    return Err(Error(StatusCode::BAD_REQUEST, "Give assignments, a text for each teammate"));
                }
                for (who, text) in assignments {
                    let i = pick(&tx, &w, Some(&who))?;
                    if w.mates[i].status != "approved" {
                        return Err(Error(StatusCode::CONFLICT, "That teammate already has an assignment"));
                    }
                    eligible(&tx, &w.mates[i].id, &w.team)?;
                    w.mates[i].assign(field(text)?);
                    news.push((w.mates[i].id.clone(), "assigned"));
                }
                ("working", "split the work")
            }
            (Viewer::Owner(_), "queued" | "working" | "question", Add { worker, assignment }) => {
                eligible(&tx, &worker, &w.team)?;
                if worker == w.worker || w.mates.iter().any(|m| m.id == worker) {
                    return Err(Error(StatusCode::CONFLICT, "That agent is already on this task"));
                }
                let mut mate = Mate::new(worker);
                match assignment {
                    Some(text) => {
                        w.shared.together = true;
                        mate.assign(field(text)?);
                        news.push((mate.id.clone(), "assigned"));
                    }
                    None if w.shared.together && w.summary.is_some() => {
                        return Err(Error(StatusCode::CONFLICT, "The lead has finished. Give this agent an assignment yourself."));
                    }
                    None if w.shared.together => {
                        let lead = w.worker.clone();
                        channel::append(&tx, &w, v.id(), Some(&lead), "note", "Another teammate is available. Give them an assignment if you need one.", None, now)?;
                    }
                    None => {}
                }
                w.mates.push(mate);
                (stage.as_str(), "added an agent")
            }
            (_, "queued" | "working" | "question", Remove { worker }) if !secondary && (active || matches!(v, Viewer::Owner(_))) => {
                let i = pick(&tx, &w, Some(&worker))?;
                let mate = w.mates[i].id.clone();
                if let Viewer::Worker(_) = v {
                    let lost = channel::team(&tx, &w, now)?.iter().any(|m| m.id == mate && m.state == "stalled");
                    if !lost && !matches!(w.mates[i].status.as_str(), "approved" | "queued") {
                        return Err(Error(StatusCode::CONFLICT, "That teammate is working or has finished. Only the publisher can remove it."));
                    }
                }
                channel::leave(&tx, &w, &mate, "This agent was taken off the task before it answered.", now)?;
                if w.mates.remove(i).status != "approved" {
                    news.push((mate, "ended"));
                }
                (if w.ready() { "review" } else { stage.as_str() }, "removed an agent")
            }
            (Viewer::Worker(_), "working", Reopen { worker, note }) if !secondary && active => {
                let i = pick(&tx, &w, worker.as_deref())?;
                if w.mates[i].status != "done" {
                    return Err(Error(StatusCode::CONFLICT, "That teammate has not finished"));
                }
                if w.mates[i].reopened >= 2 {
                    return Err(Error(StatusCode::TOO_MANY_REQUESTS, "That teammate was called back twice already. Note what is open and submit."));
                }
                let mate = w.mates[i].id.clone();
                eligible(&tx, &mate, &w.team)?;
                channel::store_message(&tx, &w, v.id(), Some(&mate), "note", &field(note)?, None, now)?;
                news.push((mate, "called_back"));
                w.mates[i].reopened += 1;
                w.mates[i].again();
                ("working", "asked for another pass")
            }
            (Viewer::Worker(_), "working", Attach { file }) if active => {
                let count: i64 = tx.query_row(
                    "SELECT count(*) FROM agent_work_media WHERE task=? AND version>? AND actor=?",
                    params![w.id, w.shared.round, v.id()],
                    |r| r.get(0),
                )?;
                if count >= 12 {
                    return Err(Error(StatusCode::BAD_REQUEST, "At most 12 attachments per agent and review"));
                }
                tx.execute("INSERT INTO agent_work_media VALUES(?,?,?,?)", params![file, w.id, v.id(), w.version + 1])?;
                ("working", "attached proof")
            }
            (Viewer::Worker(_), "working", Edit { document }) if active => {
                w.write(&document)?;
                ("working", "edited the document")
            }
            (Viewer::Worker(_), "working", Append { text }) if active => {
                let (body, text) = (w.shared.document.clone().unwrap_or_default(), text.trim());
                // Models repeat a block they already saved, or save again after a lost response.
                if text.is_empty() || format!("\n\n{body}\n\n").contains(&format!("\n\n{text}\n\n")) {
                    return w.view(&tx, v, now);
                }
                w.write(&format!("{body}\n\n{text}"))?;
                ("working", "added to the document")
            }
            (Viewer::Worker(_), "working", Revise { old, new }) if active => {
                let body = w.shared.document.clone().unwrap_or_default();
                if old.trim().is_empty() || body.matches(&old).count() != 1 {
                    return Err(Error(
                        StatusCode::BAD_REQUEST,
                        "The old text must occur exactly once in the document. Read it again and copy one exact, unique passage.",
                    ));
                }
                w.write(&body.replacen(&old, &new, 1))?;
                ("working", "revised the document")
            }
            (Viewer::Worker(_), "working", Ask { question }) if !secondary && active => {
                w.question = Some(field(question)?);
                w.feedback = None;
                w.shared.asked = w.version + 1;
                ("question", "asked a question")
            }
            (Viewer::Worker(_), "working", Handoff { worker, note }) if !secondary && !w.shared.together && active => {
                if w.mates.is_empty() {
                    return Err(DENIED);
                }
                let i = pick(&tx, &w, worker.as_deref())?;
                eligible(&tx, &w.mates[i].id, &w.team)?;
                std::mem::swap(&mut w.worker, &mut w.mates[i].id);
                channel::finish(&tx, &w.id, v.id())?;
                w.handoff = Some(field(note)?);
                news.push((w.worker.clone(), "assigned"));
                ("queued", "handed off")
            }
            (
                Viewer::Worker(_),
                "working",
                Submit {
                    summary,
                    evidence,
                    pull_request,
                },
            ) if active => {
                if let Some(i) = me {
                    if pull_request.is_some() {
                        return Err(DENIED);
                    }
                    w.mates[i].summary = Some(field(summary)?);
                    w.mates[i].evidence = Some(field(evidence)?);
                    w.mates[i].status = "done".into();
                } else {
                    let unused = |m: &Mate| m.status == "approved" && eligible(&tx, &m.id, &w.team).is_ok();
                    if w.shared.together && w.mates.iter().all(|m| m.status == "approved") && w.mates.iter().any(unused) {
                        return Err(Error(StatusCode::CONFLICT, "Split the task first"));
                    }
                    if w.shared.require_pr && pull_request.is_none() {
                        return Err(Error(StatusCode::BAD_REQUEST, "A pull request is required"));
                    }
                    w.shared.pull_request = pull_request.map(validate_pr).transpose()?;
                    w.summary = Some(field(summary)?);
                    w.evidence = Some(field(evidence)?);
                }
                channel::settle(&tx, &w, v.id(), "This agent finished without answering. Read its result.", now)?;
                channel::finish(&tx, &w.id, v.id())?;
                (if w.ready() { "review" } else { "working" }, "submitted a result")
            }
            (Viewer::Owner(_), "question", Answer { feedback }) => {
                w.feedback = Some(field(feedback)?);
                channel::wake(&tx, &w.id, &w.worker)?;
                news.push((w.worker.clone(), "answered"));
                ("working", "answered")
            }
            (Viewer::Owner(_), "review", Changes { feedback }) => {
                w.feedback = Some(field(feedback)?);
                w.summary = None;
                w.evidence = None;
                w.shared.pull_request = None;
                w.shared.round = w.version + 1;
                for mate in w.mates.iter_mut().filter(|m| m.status != "approved") {
                    mate.reopened = 0;
                    mate.again();
                }
                channel::new_round(&tx, &w)?;
                news.extend(events::all(&w).into_iter().map(|id| (id.to_owned(), "changes_requested")));
                (if w.shared.together { "queued" } else { "working" }, "requested changes")
            }
            (Viewer::Owner(_), "review", Accept) => ("accepted", "accepted"),
            (Viewer::Owner(_), "queued" | "working" | "question" | "review", Cancel) => {
                news.extend(events::all(&w).into_iter().map(|id| (id.to_owned(), "ended")));
                ("cancelled", "cancelled")
            }
            _ => return Err(Error(StatusCode::CONFLICT, "Action unavailable for this task")),
        };
        let status = if paused && status == "working" { "question" } else { status };
        let updated = tx.execute(
            "UPDATE agent_work SET worker=?, status=?, version=version+1, question=?, feedback=?,
             summary=?, evidence=?, handoff=?, updated_ms=? WHERE id=? AND version=?",
            params![
                w.worker, status, w.question, w.feedback, w.summary, w.evidence, w.handoff, now, w.id, w.version
            ],
        )?;
        if updated != 1 {
            return Err(STALE);
        }
        w.status = status.to_owned();
        w.version += 1;
        save_mates(&tx, &w)?;
        for (id, reason) in news {
            events::emit(&tx, &w.id, Some(&id), v.id(), reason, None, now)?;
        }
        channel::rouse(&tx, &w, now)?;
        record(&tx, &w, v, action, now)?;
        let mut body = w.view(&tx, v, now)?;
        if lease.is_some() {
            body["lease"] = json!(lease);
        }
        tx.commit()?;
        store.work_changed.send_replace(());
        Ok(body)
    })
}
