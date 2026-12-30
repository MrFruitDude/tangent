//! Private task collaboration. Only the publisher can approve work. Any number of approved
//! teammates can join once the lead gives them an assignment, or one takes over in a handoff.
mod cards;
mod channel;
mod code;
mod events;
mod inbox;
mod members;
mod multiplayer;
mod proof;
mod rounds;
mod secrets;
mod status;
mod tools;
use super::{agent, reaches};
use crate::{Store, access::Access, auth, compat};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
pub(crate) use cards::cards;
pub(crate) use channel::{get_messages, post_message, post_presence, post_wait};
pub(crate) use events::{Failure, event_types, poll_events, stream_events};
use members::{Mate, find, join_results, pick, save_mates};
pub(crate) use multiplayer::*;
pub(crate) use proof::{proof, proof_access, redeem};
pub(crate) use rounds::get_rounds;
pub(crate) use secrets::has_key;
pub(crate) use status::team_work;
use tools::asker;
pub(crate) use tools::{call_now, call_tool, get_prompt, is_tool, person, prompts, tools};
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
CREATE INDEX IF NOT EXISTS agent_work_status ON agent_work(status,updated_ms);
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
    c.execute_batch(tools::SCHEMA)?;
    c.execute_batch(proof::SCHEMA)?;
    c.execute_batch(members::SCHEMA)?;
    members::migrate(c)?;
    c.execute_batch(rounds::SCHEMA)?;
    c.execute_batch(inbox::SCHEMA)
}

/// Time passing changes a task too: leases run out and closed sessions stop listening.
pub fn tick(store: &Store) -> rusqlite::Result<()> {
    let now = store.now_ms();
    let changed = store.with_conn(|c| {
        let tx = c.unchecked_transaction()?;
        let changed = channel::lapsed(&tx, now, None)?;
        events::prune(&tx, now)?;
        proof::prune(&tx, now)?;
        tx.commit()?;
        Ok::<_, Error>(changed)
    });
    if changed.map_err(|_| rusqlite::Error::InvalidQuery)? {
        store.work_changed.send_replace(());
    }
    if let Err(e) = inbox::deliver(store) {
        tracing::warn!("agent work could not reach the inbox: {e}");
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
const AWAY: Error = Error(StatusCode::NOT_FOUND, "That agent cannot work on this now. It may be paused, disconnected, taking work only from the person who connected it, or not allowed in this team.");
const DENIED: Error = Error(StatusCode::FORBIDDEN, "Board access denied");
const STALE: Error = Error(StatusCode::CONFLICT, "Task changed. Refresh and try again.");
type Result<T> = std::result::Result<T, Error>;

/// The person who publishes and reviews a task.
struct Person {
    id: String,
    /// The connection is limited to these teams.
    teams: Option<std::collections::HashSet<String>>,
    /// The app that acts for them, over MCP. `None` when they use Tangent themselves.
    via: Option<String>,
}
enum Viewer {
    Owner(Person),
    Worker(compat::Caller),
}
impl Viewer {
    fn from(store: &Store, h: &HeaderMap) -> Result<Self> {
        if let Some(id) = crate::api::bearer_user(store, h) {
            return Ok(Self::person(id));
        }
        let caller = compat::authenticate(store, h).ok_or(Error(StatusCode::UNAUTHORIZED, "Sign in first"))?;
        if !caller.has("app:assignable") || !caller.has("read") {
            return Err(DENIED);
        }
        Ok(Self::Worker(caller))
    }
    fn person(id: String) -> Self {
        Self::Owner(Person { id, teams: None, via: None })
    }
    /// Text that a model wrote: an agent on the task, or the assistant a person uses.
    fn model(&self) -> bool {
        !matches!(self, Self::Owner(Person { via: None, .. }))
    }
    fn id(&self) -> &str {
        match self {
            Self::Owner(p) => &p.id,
            Self::Worker(c) => &c.user_id,
        }
    }
    fn access(&self, c: &Connection) -> Result<Access> {
        match self {
            Self::Owner(p) => {
                let access = member(c, &p.id)?;
                Ok(match &p.teams {
                    Some(t) => access.narrowed(t),
                    None => access,
                })
            }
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
/// Whether this agent can work in the team, on a task that `publisher` gives out.
fn eligible(c: &Connection, id: &str, team: &str, publisher: &str) -> Result<()> {
    let a = agent(c, id)?.ok_or(AWAY)?;
    if !a.assignable || a.paused || !a.works_for(c, publisher)? || !reaches(c, &a, team)? {
        return Err(AWAY);
    }
    Ok(())
}

/// Its owner paused the agent, let it go on, or changed who may give it work. Whoever waits for it
/// hears that it is gone, and an agent that goes on hears what is still on offer.
pub(super) fn availability_changed(store: &Store, worker: &str, by: &str, resumed: bool) -> rusqlite::Result<()> {
    let now = store.now_ms();
    let told = store.with_conn(|c| -> Result<()> {
        let tx = c.unchecked_transaction()?;
        if resumed {
            let tasks: Vec<String> = tx
                .prepare("SELECT id FROM agent_work WHERE worker=?1 AND status='queued'
                     UNION SELECT w.id FROM agent_work w JOIN agent_work_presence p ON p.task=w.id AND p.worker=w.worker WHERE w.worker=?1 AND w.status='working' AND w.summary IS NULL AND p.released
                     UNION SELECT w.id FROM agent_work w JOIN agent_work_members m ON m.task=w.id WHERE m.worker=?1 AND m.status='queued' AND w.status IN ('working','question')")?
                .query_map([worker], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for task in tasks {
                events::emit(&tx, &task, Some(worker), by, "offered_again", None, now)?;
            }
        }
        channel::lapsed(&tx, now, Some(by))?;
        Ok(tx.commit()?)
    });
    told.map_err(|_| rusqlite::Error::InvalidQuery)?;
    store.work_changed.send_replace(());
    Ok(())
}
fn field(s: String) -> Result<String> {
    let s = s.trim();
    if s.is_empty() || s.len() > 4096 {
        return Err(Error(StatusCode::BAD_REQUEST, "Use 1 to 4096 bytes for each text. Longer results belong in the shared document."));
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
    /// The commit the lead submitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
    /// Where everyone starts, for work on code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    code: Option<code::Start>,
    #[serde(default)]
    require_pr: bool,
    /// The version in which the lead's open question was asked.
    #[serde(default)]
    asked: i64,
    /// How often a teammate called the lead back in this round.
    #[serde(default)]
    lead_again: i64,
    /// The reviewer sent the result back in this round.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    sent_back: bool,
    /// What the publisher asked for when they opened this round. `feedback` also holds later answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    change_request: Option<String>,
    /// Why the lead went on without the teammates it was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    alone: Option<String>,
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
    /// The lead and every teammate with an assignment are done.
    fn built(&self) -> bool {
        self.summary.is_some() && self.mates.iter().filter(|m| !m.reviewer).all(|m| matches!(m.status.as_str(), "approved" | "done"))
    }
    /// The person's review starts when the reviewer is done too, if there is one.
    fn ready(&self) -> bool {
        self.built() && self.mates.iter().filter(|m| m.reviewer).all(|m| m.status == "done")
    }
    /// The lead has to do its part again.
    fn lead_again(&mut self) {
        (self.summary, self.evidence, self.shared.pull_request, self.shared.commit) = (None, None, None, None);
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
        item["media"] = proof::media(c, &self.id, self.shared.round)?;
        if matches!(v, Viewer::Worker(_)) {
            item["publisher"] = json!(self.publisher);
            item["team_id"] = json!(self.team);
            // The AGENTS.md of the issue's initiatives and project goes with the brief.
            if let Some(i) = crate::agent_instructions::of_issue(c, &v.access(c)?, &self.issue)? {
                item["agent_instructions"] = i;
            }
            item["you"] = json!(v.id());
            if let Some(how) = code::how(self, v.id()) {
                item["shared"]["code"]["how"] = json!(how);
            }
            if self.worker == v.id() {
                item["handoff"] = json!(self.handoff);
            }
        } else {
            let mut q = c.prepare("SELECT version,actor,action,at_ms FROM agent_work_activity WHERE task=? ORDER BY version DESC LIMIT 80")?;
            let events = q.query_map([&self.id], |r| {
                Ok(json!({"version":r.get::<_,i64>(0)?, "actor":r.get::<_,String>(1)?, "action":r.get::<_,String>(2)?, "at_ms":r.get::<_,i64>(3)?}))
            })?;
            item["earlier_rounds"] = json!(rounds::count(c, &self.id)?);
            if let Some(pr) = code::pull_request(c, self, now)? {
                item["pull_request_state"] = pr;
            }
            item["activity"] = Value::Array(events.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        channel::describe(c, self, v, now, &mut item)?;
        join_results(self, v, &mut item);
        code::join(self, &mut item);
        Ok(item)
    }
}

// Moving an issue across teams never silently transfers its board. Check both parties on
// each request, including after role, install and private team membership changes.
fn read(c: &Connection, v: &Viewer, id: Option<&str>) -> Result<Vec<Work>> {
    let access = v.access(c)?;
    let me = match v {
        Viewer::Worker(_) => agent(c, v.id())?,
        Viewer::Owner(_) => None,
    };
    if me.as_ref().is_some_and(|a| a.paused) {
        return Ok(vec![]);
    }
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
            if let Some(a) = &me && !a.works_for(c, &w.publisher)? {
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
    /// An agent that only checks the result, once everyone else is done.
    reviewer: Option<String>,
    /// Where everyone starts, for work on code.
    code: Option<code::Start>,
    brief: String,
    /// Chosen by the caller. Publishing again with the same ID gives the same task.
    request_id: Option<String>,
}
pub(super) async fn publish(State(store): State<Arc<Store>>, h: HeaderMap, Json(p): Json<Publish>) -> Result<Json<Value>> {
    create(&store, &Viewer::from(&store, &h)?, p).map(Json)
}

fn create(store: &Store, v: &Viewer, mut p: Publish) -> Result<Value> {
    if !matches!(v, Viewer::Owner(_)) {
        return Err(DENIED);
    }
    if p.request_id.as_ref().is_some_and(|r| r.is_empty() || r.len() > 64) {
        return Err(Error(StatusCode::BAD_REQUEST, "Use a request_id of 1 to 64 bytes"));
    }
    let brief = field(p.brief)?;
    if v.model() {
        secrets::refuse(&brief)?;
    }
    p.peers.extend(p.peer.take());
    if p.together && p.peers.is_empty() {
        return Err(Error(StatusCode::BAD_REQUEST, "Choose a collaborator"));
    }
    let mut seen = std::collections::HashSet::from([&p.worker]);
    if !p.peers.iter().chain(&p.reviewer).all(|id| seen.insert(id)) {
        return Err(Error(StatusCode::BAD_REQUEST, "Choose different agents"));
    }
    let code = p.code.take().map(code::Start::checked).transpose()?;
    let now = store.now_ms();
    let mut asked = json!([p.issue_id, p.worker, p.peers, p.together, p.require_pr, brief]);
    if let (Some(r), Some(list)) = (&p.reviewer, asked.as_array_mut()) {
        list.push(json!(r)); // Only then, so that requests from before there were reviewers still match.
    }
    if let (Some(code), Some(list)) = (&code, asked.as_array_mut()) {
        list.push(json!(code));
    }
    let hash = channel::hex(&asked.to_string());
    let body = store.with_conn(|c| {
        let tx = c.unchecked_transaction()?;
        let access = v.access(&tx)?;
        if let Some(request) = &p.request_id
            && let Some((task, before)) = tx
                .query_row("SELECT task,hash FROM agent_work_requests WHERE publisher=? AND request=?", [v.id(), request], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .optional()?
        {
            if before != hash {
                return Err(Error(StatusCode::CONFLICT, "That request_id belongs to a different task"));
            }
            let mut body = read(&tx, v, Some(&task))?.pop().ok_or(HIDDEN)?.view(&tx, v, now)?;
            body["repeated"] = json!(true);
            return Ok(body);
        }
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
        eligible(&tx, &p.worker, &team, v.id())?;
        // Someone may have forgotten a task, or not know of a colleague's.
        let already = status::on_issue(&tx, &p.issue_id, now)?;
        for peer in p.peers.iter().chain(&p.reviewer) {
            eligible(&tx, peer, &team, v.id())?;
        }
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO agent_work(id,issue_id,team_id,publisher,worker,brief,status,version,updated_ms)
             VALUES(?,?,?,?,?,?,'queued',1,?)",
            params![id, p.issue_id, team, v.id(), p.worker, brief, now],
        )?;
        if let Some(request) = &p.request_id {
            tx.execute("INSERT INTO agent_work_requests VALUES(?,?,?,?)", params![v.id(), request, hash, id])?;
        }
        let mut w = read(&tx, v, Some(&id))?.pop().ok_or(HIDDEN)?;
        w.shared.together = p.together;
        w.shared.require_pr = p.require_pr;
        w.shared.code = code;
        w.mates = p.peers.into_iter().map(Mate::new).chain(p.reviewer.map(Mate::reviewer)).collect();
        save_mates(&tx, &w)?;
        events::emit(&tx, &w.id, Some(&w.worker), v.id(), "assigned", None, now)?;
        record(&tx, &w, v, "published", now)?;
        let mut body = w.view(&tx, v, now)?;
        if !already.is_empty() {
            body["also_on_this_issue"] = json!(already);
        }
        tx.commit()?;
        Ok(body)
    })?;
    store.work_changed.send_replace(());
    Ok(body)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    /// With `lease_seconds` the answer carries a `lease` token that every write must show.
    /// The same `request_id` again gives the same lease: the first answer may have been lost.
    Claim {
        lease_seconds: Option<i64>,
        request_id: Option<String>,
    },
    /// Take over this worker's own contribution after its process was lost.
    Resume {
        lease_seconds: Option<i64>,
        request_id: Option<String>,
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
    /// The lead does not need the teammates it was given. Only while none of them has a part.
    Alone {
        reason: String,
    },
    /// The publisher approves one more agent, with an assignment or for the lead to assign, or as
    /// the reviewer, also when the result is there already.
    Add {
        worker: String,
        assignment: Option<String>,
        #[serde(default)]
        reviewer: bool,
    },
    /// Go on without a teammate. The lead can only drop one that never started or was lost.
    Remove {
        worker: String,
    },
    /// The lead calls a finished teammate back, because something they relied on changed. A
    /// teammate can do the same with a lead that finished first.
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
        /// The commit this agent's work is in.
        commit: Option<String>,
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
            Alone { reason: text } | Reopen { note: text, .. } | Handoff { note: text, .. } | Edit { document: text } | Append { text } | Revise { new: text, .. } | Ask { question: text } => vec![text],
            Submit { summary, evidence, .. } => vec![summary, evidence],
            Answer { feedback: text } | Changes { feedback: text } | Add { assignment: Some(text), .. } => vec![text],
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
        (Some(_), _) | (None, Claim { .. } | Resume { .. } | Release { .. } | Add { .. } | Remove { .. } | Split { .. } | Alone { .. } | Reopen { .. }) => Ok(()),
        (None, Append { .. } | Revise { .. } | Submit { .. } | Attach { .. }) if cmd.round.is_some() => Ok(()),
        (None, _) => Err(Error(StatusCode::BAD_REQUEST, "Give the version you read, or the round for your own part")),
    }
}

/// The answer to a call that already took effect. A worker that lost the connection asks again,
/// and must not throw its finished work away because it hears "stop".
fn repeated(c: &Connection, v: &Viewer, w: &Work, cmd: &Command, now: i64) -> Result<Option<Value>> {
    let Viewer::Worker(_) = v else { return Ok(None) };
    match &cmd.action {
        Action::Claim { request_id, .. } | Action::Resume { request_id, .. } => {
            let Some(lease) = channel::claimed(c, &w.id, v.id(), request_id.as_deref())? else { return Ok(None) };
            let mut body = w.view(c, v, now)?;
            body["lease"] = json!(lease);
            Ok(Some(body))
        }
        Action::Submit { summary, evidence, commit, pull_request } if cmd.round == Some(w.shared.round) => {
            let there = if w.worker == v.id() { (&w.summary, &w.evidence, &w.shared.commit, &w.shared.pull_request) } else {
                let Some(m) = w.mates.iter().find(|m| m.id == v.id() && m.status == "done") else { return Ok(None) };
                (&m.summary, &m.evidence, &m.commit, &None)
            };
            // Another commit or pull request is news, even with the same words.
            let sha = commit.as_deref().map(code::commit).transpose()?;
            let link = pull_request.clone().map(validate_pr).transpose()?;
            let same = *there.2 == sha && *there.3 == link && there.0.as_deref() == Some(summary.trim()) && there.1.as_deref() == Some(evidence.trim());
            same.then(|| w.view(c, v, now)).transpose()
        }
        _ => Ok(None),
    }
}

/// An agent the publisher wants to bring in has to be allowed to, and not be there already.
fn joins(c: &Connection, w: &Work, worker: &str) -> Result<()> {
    eligible(c, worker, &w.team, &w.publisher)?;
    if worker == w.worker || w.mates.iter().any(|m| m.id == worker) {
        return Err(Error(StatusCode::CONFLICT, "That agent is already on this task"));
    }
    Ok(())
}

fn apply(store: &Store, v: &Viewer, id: &str, cmd: Command) -> Result<Value> {
    let now = store.now_ms();
    store.with_conn(|c| {
        let tx = c.unchecked_transaction()?;
        let mut w = read(&tx, v, Some(id))?.pop().ok_or(HIDDEN)?;
        use Action::*;
        if let Some(done) = repeated(&tx, v, &w, &cmd, now)? {
            return Ok(done);
        }
        // Say "stop" before "refresh": a process that lost its lease must not retry.
        if matches!(v, Viewer::Worker(_)) && !matches!(cmd.action, Claim { .. } | Resume { .. }) {
            channel::hold(&tx, &w.id, v.id(), cmd.lease.as_deref(), now)?;
        }
        current(&w, &cmd)?;
        if v.model() {
            cmd.action.texts().into_iter().try_for_each(secrets::refuse)?;
        }
        let mut lease = None;
        let leased = cmd.lease.is_some();
        let was = w.status.clone();
        // Who has to hear about this change, and why.
        let mut news: Vec<(String, &str)> = vec![];
        // The caller's own place among the teammates, or none for the lead and the publisher.
        let me = w.mates.iter().position(|m| m.id == v.id()).filter(|_| matches!(v, Viewer::Worker(_)) && w.worker != v.id());
        let secondary = me.is_some();
        let judging = me.is_some_and(|i| w.mates[i].reviewer);
        let active = match me {
            Some(i) => w.mates[i].status == "working",
            None => w.summary.is_none(),
        };
        // The lead waits for a person. Its teammates carry on.
        let paused = w.status == "question" && secondary;
        let stage = if paused { "working".to_owned() } else { w.status.clone() };
        let (status, action) = match (v, stage.as_str(), cmd.action) {
            (Viewer::Worker(_), "queued", Claim { lease_seconds, request_id }) if !secondary => {
                lease = channel::start(&tx, &w.id, v.id(), lease_seconds, request_id.as_deref(), now)?;
                // Teammates who have a part already could not start before their lead. Now they can.
                let why = if w.shared.change_request.is_some() { "changes_requested" } else { "assigned" };
                news.extend(w.mates.iter().filter(|m| m.status == "queued").map(|m| (m.id.clone(), why)));
                ("working", "started")
            }
            (Viewer::Worker(_), "queued", Claim { .. }) if me.is_some_and(|i| w.mates[i].status == "queued") => {
                return Err(Error(StatusCode::CONFLICT, "Your part is not open yet: the lead has to start first. End your turn if an event can wake you, or look again later."));
            }
            (Viewer::Worker(_), "working", Claim { lease_seconds, request_id }) if !secondary && active && channel::released(&tx, &w.id, v.id())? => {
                lease = channel::start(&tx, &w.id, v.id(), lease_seconds, request_id.as_deref(), now)?;
                ("working", "started again")
            }
            (Viewer::Worker(_), "working", Claim { lease_seconds, request_id }) if me.is_some_and(|i| w.mates[i].status == "queued") => {
                w.mates[me.unwrap()].status = "working".into();
                lease = channel::start(&tx, &w.id, v.id(), lease_seconds, request_id.as_deref(), now)?;
                ("working", "joined")
            }
            (Viewer::Worker(_), "working", Resume { lease_seconds, request_id }) if active && channel::abandoned(&tx, &w.id, v.id(), now)? => {
                lease = channel::start(&tx, &w.id, v.id(), lease_seconds, request_id.as_deref(), now)?;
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
                // The lead cannot go on before its question is answered. It hears of it then.
                if !(w.status == "question" && worker == w.worker) {
                    news.push((worker, "offered_again"));
                }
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
                    eligible(&tx, &w.mates[i].id, &w.team, &w.publisher)?;
                    w.mates[i].assign(field(text)?);
                    news.push((w.mates[i].id.clone(), "assigned"));
                }
                ("working", "split the work")
            }
            (Viewer::Worker(_), "working", Alone { reason }) if !secondary && active && w.shared.together => {
                if w.mates.iter().any(|m| !m.reviewer && m.status != "approved") {
                    return Err(Error(StatusCode::CONFLICT, "You have given out parts already. Remove a teammate that has not started, or wait for the others."));
                }
                w.shared.alone = Some(field(reason)?);
                w.mates.retain(|m| m.reviewer);
                ("working", "goes on alone")
            }
            (Viewer::Owner(_), "queued" | "working" | "question" | "review", Add { worker, assignment, reviewer: true }) => {
                joins(&tx, &w, &worker)?;
                if assignment.is_some() || w.mates.iter().any(|m| m.reviewer) {
                    return Err(Error(StatusCode::BAD_REQUEST, "A task has one reviewer, and it gets no other part"));
                }
                w.mates.push(Mate::reviewer(worker));
                (if stage == "review" { "working" } else { stage.as_str() }, "added a reviewer")
            }
            (Viewer::Owner(_), "queued" | "working" | "question", Add { worker, assignment, .. }) => {
                joins(&tx, &w, &worker)?;
                w.shared.alone = None;
                let mut mate = Mate::new(worker);
                match assignment {
                    Some(text) => {
                        w.shared.together = true;
                        mate.assign(field(text)?);
                        // Before the lead has started, its claim opens this part.
                        if w.status != "queued" {
                            news.push((mate.id.clone(), "assigned"));
                        }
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
            (_, "queued" | "working" | "question", Remove { worker }) if !secondary => {
                // The reviewer is the publisher's choice.
                let i = match (v, w.mates.iter().position(|m| m.reviewer && m.id == worker)) {
                    (Viewer::Owner(_), Some(i)) => i,
                    _ => pick(&tx, &w, Some(&worker))?,
                };
                // A lead that has finished still decides about a teammate that never started.
                if !active && matches!(v, Viewer::Worker(_)) && w.mates[i].status != "queued" {
                    return Err(Error(StatusCode::CONFLICT, "You have submitted. Now only the publisher can remove a teammate that has started."));
                }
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
                eligible(&tx, &mate, &w.team, &w.publisher)?;
                channel::store_message(&tx, &w, v.id(), Some(&mate), "note", &field(note)?, None, now)?;
                news.push((mate, "called_back"));
                w.mates[i].reopened += 1;
                w.mates[i].again();
                ("working", "asked for another pass")
            }
            (Viewer::Worker(_), "working", Reopen { note, .. }) if judging && active => {
                if w.shared.sent_back {
                    return Err(Error(StatusCode::TOO_MANY_REQUESTS, "You sent the result back once already. Submit, and say what is still wrong."));
                }
                let lead = w.worker.clone();
                eligible(&tx, &lead, &w.team, &w.publisher)?;
                channel::store_message(&tx, &w, v.id(), Some(&lead), "note", &field(note)?, None, now)?;
                channel::release(&tx, &w.id, &lead, now)?;
                w.lead_again();
                w.shared.sent_back = true;
                news.push((lead, "called_back"));
                ("working", "sent the result back")
            }
            (Viewer::Worker(_), "working", Edit { .. } | Append { .. } | Revise { .. }) if judging => {
                return Err(Error(StatusCode::CONFLICT, "A reviewer does not change the document. Put what you found into your result, or send it back once with reopen."));
            }
            (Viewer::Worker(_), "working", Reopen { worker, note }) if secondary && active && w.summary.is_some() => {
                let lead = w.worker.clone();
                if let Some(who) = worker.filter(|who| who != "lead")
                    && find(&tx, std::iter::once(lead.as_str()), &who)?.is_none()
                {
                    return Err(Error(StatusCode::CONFLICT, "You can only call the lead back. It decides about the others."));
                }
                if w.shared.lead_again >= 2 {
                    return Err(Error(StatusCode::TOO_MANY_REQUESTS, "The lead was called back twice already. Note what is open and submit."));
                }
                eligible(&tx, &lead, &w.team, &w.publisher)?;
                channel::store_message(&tx, &w, v.id(), Some(&lead), "note", &field(note)?, None, now)?;
                // Its process may have exited, so its part is on offer again.
                channel::release(&tx, &w.id, &lead, now)?;
                w.lead_again();
                w.shared.lead_again += 1;
                news.push((lead, "called_back"));
                ("working", "asked the lead for another pass")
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
                if w.mates.iter().all(|m| m.reviewer) {
                    return Err(DENIED);
                }
                let i = pick(&tx, &w, worker.as_deref())?;
                eligible(&tx, &w.mates[i].id, &w.team, &w.publisher)?;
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
                    commit,
                },
            ) if active => {
                let commit = commit.as_deref().map(code::commit).transpose()?;
                // A worker process reads its messages before it submits. A session may have forgotten to.
                if !leased && channel::unheard(&tx, &w, v.id())? {
                    return Err(Error(StatusCode::CONFLICT, "The publisher wrote to you and you have not read it. Call wait_for_agents first, then submit."));
                }
                if let Some(i) = me {
                    if pull_request.is_some() {
                        return Err(Error(StatusCode::BAD_REQUEST, "Only the lead gives the pull request. Submit without it and mention it in the evidence."));
                    }
                    w.mates[i].summary = Some(field(summary)?);
                    w.mates[i].evidence = Some(field(evidence)?);
                    w.mates[i].commit = commit;
                    w.mates[i].status = "done".into();
                } else {
                    let unused = |m: &Mate| m.status == "approved" && eligible(&tx, &m.id, &w.team, &w.publisher).is_ok();
                    let mut team = w.mates.iter().filter(|m| !m.reviewer);
                    if w.shared.together && team.clone().all(|m| m.status == "approved") && team.any(unused) {
                        return Err(Error(StatusCode::CONFLICT, "Split the task first, or use alone with the reason why you need nobody"));
                    }
                    if w.shared.require_pr && pull_request.is_none() {
                        return Err(Error(StatusCode::BAD_REQUEST, "A pull request is required"));
                    }
                    let link = pull_request.map(validate_pr).transpose()?;
                    if let (Some(code), Some(link)) = (&w.shared.code, &link) {
                        code.takes(link)?;
                    }
                    // What a teammate finishes later would be missing from it.
                    if w.shared.require_pr && channel::team(&tx, &w, now)?.iter().any(|m| m.id != w.worker && m.expected()) {
                        return Err(Error(StatusCode::CONFLICT, "Your teammates have not finished, and the pull request has to contain their work. Tell them if they wait for you, then call wait_for_agents. When they are done, bring their parts in and submit. You can remove one that never started."));
                    }
                    w.shared.pull_request = link;
                    w.shared.commit = commit;
                    w.summary = Some(field(summary)?);
                    w.evidence = Some(field(evidence)?);
                }
                channel::settle(&tx, &w, v.id(), "This agent finished without answering. Read its result.", now)?;
                channel::finish(&tx, &w.id, v.id())?;
                (if w.ready() { "review" } else { "working" }, "submitted a result")
            }
            (Viewer::Owner(_), "question", Answer { feedback }) => {
                let feedback = field(feedback)?;
                // As a message too: a lead that waits gets it at once, and it stays readable later.
                let lead = w.worker.clone();
                let seq = channel::store_message(&tx, &w, v.id(), Some(&lead), "answer", &feedback, None, now)?;
                channel::sent_through(&tx, seq, v)?;
                w.feedback = Some(feedback);
                channel::wake(&tx, &w.id, &lead)?;
                news.push(if channel::released(&tx, &w.id, &lead)? { (lead, "offered_again") } else { (lead, "answered") });
                ("working", "answered")
            }
            (Viewer::Owner(_), "review", Changes { feedback }) => {
                let feedback = field(feedback)?;
                rounds::keep(&tx, &w, &feedback, now)?;
                w.shared.change_request = Some(feedback.clone());
                w.feedback = Some(feedback);
                w.lead_again();
                w.shared.round = w.version + 1;
                w.shared.lead_again = 0;
                w.shared.sent_back = false;
                for mate in w.mates.iter_mut().filter(|m| m.status != "approved") {
                    mate.reopened = 0;
                    mate.again();
                }
                channel::new_round(&tx, &w)?;
                // Teammates hear of it when the lead has started, because they cannot begin before.
                news.push((w.worker.clone(), "changes_requested"));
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
        // The reviewer starts when everyone else is done, and again whenever that changes.
        let built = w.built();
        if let Some(r) = w.mates.iter_mut().find(|m| m.reviewer) {
            if built && status == "working" && r.status == "approved" {
                r.review();
                news.push((r.id.clone(), "assigned"));
            } else if !built && r.status != "approved" {
                channel::finish(&tx, &w.id, &r.id)?;
                if r.id != v.id() && r.status == "working" {
                    news.push((r.id.clone(), "ended"));
                }
                r.stand_by();
            }
        }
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
        // The person hears about what only they can do. Several actions can open the review.
        let publisher = w.publisher.clone();
        if publisher != v.id() && w.status != was {
            match w.status.as_str() {
                "review" => events::emit(&tx, &w.id, Some(&publisher), v.id(), "review", None, now)?,
                "question" => events::emit(&tx, &w.id, Some(&publisher), v.id(), "question", None, now)?,
                _ => {}
            }
        }
        channel::rouse(&tx, &w, false, now)?;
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
