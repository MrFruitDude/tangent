//! Private task collaboration. Only the publisher can approve work. A peer can participate
//! after an explicit split, or take over through a traditional handoff.
mod multiplayer;
use super::{agent, reaches};
use crate::{Store, access::Access, auth, compat};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
pub(crate) use multiplayer::*;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) const SCHEMA: &str = "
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
    assignment: Option<String>,
    peer_status: Option<String>,
    peer_summary: Option<String>,
    peer_evidence: Option<String>,
    document: Option<String>,
    pull_request: Option<String>,
    #[serde(default)]
    require_pr: bool,
}
struct Work {
    shared: Shared,
    id: String,
    issue: String,
    team: String,
    publisher: String,
    worker: String,
    peer: Option<String>,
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
    fn view(&self, c: &Connection, v: &Viewer) -> Result<Value> {
        let mut item = json!({"id":self.id,"issue_id":self.issue,"worker":self.worker,"peer":self.peer,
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
        Ok(item)
    }
}

// Moving an issue across teams never silently transfers its board. Check both parties on
// each request, including after role, install and private team membership changes.
fn read(c: &Connection, v: &Viewer, id: Option<&str>) -> Result<Vec<Work>> {
    let access = v.access(c)?;
    let column = match v {
        Viewer::Owner(_) => "w.publisher=?1",
        Viewer::Worker(_) => "(w.worker=?1 OR s.participant=?1)",
    };
    let mut stmt = c.prepare(&format!(
        "SELECT w.id,w.issue_id,w.team_id,w.publisher,w.worker,w.peer,w.brief,w.status,w.version,
        w.question,w.feedback,w.summary,w.evidence,w.handoff,s.state
        FROM agent_work w LEFT JOIN agent_work_shared s ON s.task=w.id JOIN issues i ON i.id=w.issue_id AND i.team_id=w.team_id
        WHERE {column} AND (?2 IS NULL OR w.id=?2) AND i.trashed_at IS NULL AND i.archived_at IS NULL
        ORDER BY w.updated_ms DESC,w.rowid DESC"
    ))?;
    let rows = stmt.query_map(params![v.id(), id], |r| {
        Ok(Work {
            shared: r
                .get::<_, Option<String>>(14)?
                .map(|s| serde_json::from_str(&s).map_err(|_| rusqlite::Error::InvalidQuery))
                .transpose()?
                .unwrap_or_default(),
            id: r.get(0)?,
            issue: r.get(1)?,
            team: r.get(2)?,
            publisher: r.get(3)?,
            worker: r.get(4)?,
            peer: r.get(5)?,
            brief: r.get(6)?,
            status: r.get(7)?,
            version: r.get(8)?,
            question: r.get(9)?,
            feedback: r.get(10)?,
            summary: r.get(11)?,
            evidence: r.get(12)?,
            handoff: r.get(13)?,
        })
    })?;
    let mut out = vec![];
    let mut owners = std::collections::HashMap::new();
    for row in rows {
        let w = row?;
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
    peer: Option<String>,
    brief: String,
}
pub(super) async fn publish(State(store): State<Arc<Store>>, h: HeaderMap, Json(p): Json<Publish>) -> Result<Json<Value>> {
    let v = Viewer::from(&store, &h)?;
    let Viewer::Owner(owner) = &v else {
        return Err(DENIED);
    };
    let brief = field(p.brief)?;
    if p.together && p.peer.is_none() {
        return Err(Error(StatusCode::BAD_REQUEST, "Choose a collaborator"));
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
        if let Some(peer) = &p.peer {
            if peer == &p.worker {
                return Err(Error(StatusCode::BAD_REQUEST, "Choose two different agents"));
            }
            eligible(&tx, peer, &team)?;
        }
        let id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO agent_work(id,issue_id,team_id,publisher,worker,peer,brief,status,version,updated_ms)
             VALUES(?,?,?,?,?,?,?,'queued',1,?)",
            params![id, p.issue_id, team, owner, p.worker, p.peer, brief, now],
        )?;
        let mut w = read(&tx, &v, Some(&id))?.pop().ok_or(HIDDEN)?;
        w.shared.together = p.together;
        w.shared.require_pr = p.require_pr;
        record(&tx, &w, &v, "published", now)?;
        let body = w.view(&tx, &v)?;
        tx.commit()?;
        store.work_changed.send_replace(());
        Ok(Json(body))
    })
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Claim,
    #[serde(skip)]
    Attach {
        file: String,
    },
    Split {
        assignment: String,
    },
    Edit {
        document: String,
    },
    Ask {
        question: String,
    },
    Answer {
        feedback: String,
    },
    Handoff {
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
#[derive(Deserialize)]
pub(super) struct Command {
    version: i64,
    #[serde(flatten)]
    action: Action,
}
pub(super) async fn change(State(store): State<Arc<Store>>, h: HeaderMap, Path(id): Path<String>, Json(cmd): Json<Command>) -> Result<Json<Value>> {
    let v = Viewer::from(&store, &h)?;
    apply(&store, &v, &id, cmd).map(Json)
}

fn apply(store: &Store, v: &Viewer, id: &str, cmd: Command) -> Result<Value> {
    let now = store.now_ms();
    store.with_conn(|c| {
        let tx = c.unchecked_transaction()?;
        let mut w = read(&tx, v, Some(id))?.pop().ok_or(HIDDEN)?;
        if w.version != cmd.version {
            return Err(STALE);
        }
        use Action::*;
        let secondary = matches!(v, Viewer::Worker(_)) && w.worker != v.id();
        let active = if secondary {
            w.shared.peer_status.as_deref() == Some("working")
        } else {
            w.summary.is_none()
        };
        let (status, action) = match (v, w.status.as_str(), cmd.action) {
            (Viewer::Worker(_), "queued", Claim) if !secondary => ("working", "started"),
            (Viewer::Worker(_), "working", Claim) if secondary && w.shared.peer_status.as_deref() == Some("queued") => {
                w.shared.peer_status = Some("working".into());
                ("working", "joined")
            }
            (Viewer::Worker(_), "working", Split { assignment }) if !secondary && active && w.shared.together && w.shared.assignment.is_none() => {
                eligible(&tx, w.peer.as_deref().ok_or(DENIED)?, &w.team)?;
                w.shared.assignment = Some(field(assignment)?);
                w.shared.peer_status = Some("queued".into());
                ("working", "split the work")
            }
            (Viewer::Worker(_), "working", Attach { file }) if active => {
                let count: i64 = tx.query_row(
                    "SELECT count(*) FROM agent_work_media WHERE task=? AND version>?",
                    params![w.id, w.shared.round],
                    |r| r.get(0),
                )?;
                if count >= 12 {
                    return Err(Error(StatusCode::BAD_REQUEST, "At most 12 attachments per review"));
                }
                tx.execute("INSERT INTO agent_work_media VALUES(?,?,?,?)", params![file, w.id, v.id(), w.version + 1])?;
                ("working", "attached proof")
            }
            (Viewer::Worker(_), "working", Edit { document }) if active => {
                let body = document.trim();
                if body.is_empty() || body.len() > 32768 {
                    return Err(Error(StatusCode::BAD_REQUEST, "Use 1 to 32768 bytes for the document"));
                }
                w.shared.document = Some(body.to_owned());
                ("working", "edited the document")
            }
            (Viewer::Worker(_), "working", Ask { question }) if !secondary && active => {
                w.question = Some(field(question)?);
                w.feedback = None;
                ("question", "asked a question")
            }
            (Viewer::Worker(_), "working", Handoff { note }) if !secondary && !w.shared.together && active => {
                let peer = w.peer.take().ok_or(DENIED)?;
                eligible(&tx, &peer, &w.team)?;
                w.peer = Some(std::mem::replace(&mut w.worker, peer));
                w.handoff = Some(field(note)?);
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
                if secondary {
                    if pull_request.is_some() {
                        return Err(DENIED);
                    }
                    w.shared.peer_summary = Some(field(summary)?);
                    w.shared.peer_evidence = Some(field(evidence)?);
                    w.shared.peer_status = Some("done".into());
                } else {
                    if w.shared.together && w.shared.assignment.is_none() {
                        return Err(Error(StatusCode::CONFLICT, "Split the task first"));
                    }
                    if w.shared.require_pr && pull_request.is_none() {
                        return Err(Error(StatusCode::BAD_REQUEST, "A pull request is required"));
                    }
                    w.shared.pull_request = pull_request.map(validate_pr).transpose()?;
                    w.summary = Some(field(summary)?);
                    w.evidence = Some(field(evidence)?);
                }
                let ready = w.summary.is_some() && (!w.shared.together || w.shared.peer_summary.is_some());
                (if ready { "review" } else { "working" }, "submitted a result")
            }
            (Viewer::Owner(_), "question", Answer { feedback }) => {
                w.feedback = Some(field(feedback)?);
                ("working", "answered")
            }
            (Viewer::Owner(_), "review", Changes { feedback }) => {
                w.feedback = Some(field(feedback)?);
                w.summary = None;
                w.evidence = None;
                w.shared.pull_request = None;
                w.shared.round = w.version + 1;
                if w.shared.together {
                    w.shared.peer_summary = None;
                    w.shared.peer_evidence = None;
                    w.shared.peer_status = Some("queued".into());
                }
                (if w.shared.together { "queued" } else { "working" }, "requested changes")
            }
            (Viewer::Owner(_), "review", Accept) => ("accepted", "accepted"),
            (Viewer::Owner(_), "queued" | "working" | "question" | "review", Cancel) => ("cancelled", "cancelled"),
            _ => return Err(Error(StatusCode::CONFLICT, "Action unavailable for this task")),
        };
        let updated = tx.execute(
            "UPDATE agent_work SET worker=?, peer=?, status=?, version=version+1, question=?, feedback=?,
             summary=?, evidence=?, handoff=?, updated_ms=? WHERE id=? AND version=?",
            params![
                w.worker, w.peer, status, w.question, w.feedback, w.summary, w.evidence, w.handoff, now, w.id, w.version
            ],
        )?;
        if updated != 1 {
            return Err(STALE);
        }
        w.status = status.to_owned();
        w.version += 1;
        record(&tx, &w, v, action, now)?;
        let body = w.view(&tx, v)?;
        tx.commit()?;
        store.work_changed.send_replace(());
        Ok(body)
    })
}
