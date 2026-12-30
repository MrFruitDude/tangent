//! Tasks as cards on the board of everyone's agents (agent_board.rs): one per agent on a task.
//!
//! What a card says follows status.rs: everyone who sees the issue's team gets the issue, who
//! started the task, the agents, how far they are and the pull request. The words (a question,
//! what an agent is doing, a result) are the publisher's alone.
use super::*;
use crate::agent_live::Phase as Lane;

const LINE: usize = 240;

pub(crate) struct TaskCard {
    pub task: String,
    pub issue: String,
    pub team: String,
    pub worker: String,
    pub publisher: String,
    pub state: Lane,
    /// Only for the publisher.
    pub line: Option<String>,
    /// What the person has to do: `question`, `review`, `agent_stalled` or `not_started`.
    pub need: Option<&'static str>,
    /// It waits for another agent.
    pub teammate: bool,
    pub since_ms: i64,
    pub seen_ms: i64,
    pub pull_request: Option<String>,
}

/// The tasks in teams that `access` sees: all open ones, and those closed since `from`.
pub(crate) fn cards(c: &Connection, viewer: &str, access: &Access, from: i64, now: i64) -> rusqlite::Result<Vec<TaskCard>> {
    let mut out = vec![];
    let mut q = c.prepare_cached("SELECT id,publisher,team_id,updated_ms FROM agent_work WHERE status IN ('queued','working','question','review')")?;
    let rows: Vec<(String, String, String, i64)> = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
    for (id, publisher, team, updated) in rows {
        if !access.sees_team(&team) {
            continue;
        }
        // As its publisher sees it: work of someone who lost access to the team has ended.
        let Ok(w) = channel::one(c, &Viewer::person(publisher), &id) else { continue };
        out.extend(open(c, viewer, w, updated, now).map_err(|_| rusqlite::Error::InvalidQuery)?);
    }
    let mut q = c.prepare_cached(
        "SELECT w.id,w.issue_id,w.team_id,w.publisher,a.worker,w.updated_ms,json_extract(s.state,'$.pull_request'),w.summary FROM agent_work w
         JOIN (SELECT id AS task,worker FROM agent_work UNION SELECT task,worker FROM agent_work_members WHERE status<>'approved') a ON a.task=w.id
         LEFT JOIN agent_work_shared s ON s.task=w.id WHERE w.status IN ('accepted','cancelled') AND w.updated_ms>=?",
    )?;
    let closed = q.query_map([from], |r| {
        let (at, summary): (i64, Option<String>) = (r.get(5)?, r.get(7)?);
        Ok(TaskCard {
            task: r.get(0)?, issue: r.get(1)?, team: r.get(2)?, publisher: r.get(3)?, worker: r.get(4)?,
            state: Lane::Closed, line: summary, need: None, teammate: false, since_ms: at, seen_ms: at, pull_request: r.get(6)?,
        })
    })?;
    for card in closed {
        let mut card = card?;
        if access.sees_team(&card.team) {
            card.line = card.line.filter(|_| card.publisher == viewer).map(|l| short(&l));
            out.push(card);
        }
    }
    Ok(out)
}

fn open(c: &Connection, viewer: &str, w: Work, updated: i64, now: i64) -> Result<Vec<TaskCard>> {
    let yours = w.publisher == viewer;
    let asked = channel::open_questions(c, &w, &w.publisher)?;
    let mut out = vec![];
    for m in channel::team(c, &w, now)? {
        let lead = m.id == w.worker;
        // A question to the publisher in particular, sent as a message.
        let message = asked.iter().find(|q| q["from"] == *m.id && q["to"] == *w.publisher).and_then(|q| q["body"].as_str());
        let question = if lead && w.status == "question" { w.question.as_deref() } else { message };
        let doing = m.view["doing"].as_str();
        let (state, need, line) = match m.state {
            "approved" => continue,
            _ if question.is_some() => (Lane::Waiting, Some("question"), question),
            _ if lead && w.status == "review" => (Lane::Waiting, Some("review"), w.summary.as_deref()),
            "stalled" => (Lane::Waiting, Some("agent_stalled"), doing),
            "queued" if m.late => (Lane::Waiting, Some("not_started"), None),
            // On offer: its computer has not answered yet.
            "queued" => (Lane::Idle, None, None),
            "done" => (Lane::Closed, None, if lead { w.summary.as_deref() } else { w.mates.iter().find(|x| x.id == m.id).and_then(|x| x.summary.as_deref()) }),
            _ if m.view["waiting"] == true || m.view["asleep"] == true => (Lane::Waiting, None, doing),
            _ => (Lane::Working, None, doing),
        };
        let began: Option<i64> = c.prepare_cached("SELECT max(at_ms) FROM agent_work_activity WHERE task=? AND actor=? AND action IN ('claim','resume')")?.query_row([&w.id, &m.id], |r| r.get(0))?;
        let since_ms = if state == Lane::Working { began.unwrap_or(updated) } else { updated };
        out.push(TaskCard {
            teammate: state == Lane::Waiting && need.is_none(),
            line: line.filter(|_| yours).map(short),
            seen_ms: m.view["seen_ms"].as_i64().unwrap_or(since_ms),
            task: w.id.clone(), issue: w.issue.clone(), team: w.team.clone(), publisher: w.publisher.clone(), worker: m.id,
            state, need, since_ms, pull_request: w.shared.pull_request.clone(),
        });
    }
    Ok(out)
}

fn short(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= LINE { flat } else { format!("{}…", flat.chars().take(LINE).collect::<String>().trim_end()) }
}
