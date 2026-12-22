//! The lead's teammates on one task. There is no limit on how many.
use super::*;

/// Tasks from before this table had one teammate, kept in the task itself. Clearing `peer` marks
/// them as moved, so this can run on every start.
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS agent_work_members (
 task TEXT NOT NULL, worker TEXT NOT NULL, position INTEGER NOT NULL, status TEXT NOT NULL,
 assignment TEXT, summary TEXT, evidence TEXT, reopened INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(task,worker)
);
CREATE INDEX IF NOT EXISTS agent_work_members_worker ON agent_work_members(worker);
SAVEPOINT agent_members;
INSERT OR IGNORE INTO agent_work_members(task,worker,position,status,assignment,summary,evidence)
 SELECT w.id,w.peer,0,
  CASE WHEN json_extract(s.state,'$.assignment') IS NULL THEN 'approved' ELSE coalesce(json_extract(s.state,'$.peer_status'),'queued') END,
  json_extract(s.state,'$.assignment'),json_extract(s.state,'$.peer_summary'),json_extract(s.state,'$.peer_evidence')
 FROM agent_work w LEFT JOIN agent_work_shared s ON s.task=w.id WHERE w.peer IS NOT NULL;
UPDATE agent_work SET peer=NULL WHERE peer IS NOT NULL;
RELEASE agent_members;";

/// `approved` agents see nothing yet. With an assignment they are `queued`, `working`, then `done`.
pub(super) struct Mate {
    pub id: String,
    pub status: String,
    pub assignment: Option<String>,
    pub summary: Option<String>,
    pub evidence: Option<String>,
    /// How often the lead called this agent back in this round.
    pub reopened: i64,
}
impl Mate {
    pub fn new(id: String) -> Self {
        Self { id, status: "approved".into(), assignment: None, summary: None, evidence: None, reopened: 0 }
    }
    pub fn assign(&mut self, text: String) {
        self.assignment = Some(text);
        self.status = "queued".into();
    }
    pub fn again(&mut self) {
        self.status = "queued".into();
        (self.summary, self.evidence) = (None, None);
    }
}

pub(super) fn load(c: &Connection, task: &str) -> Result<Vec<Mate>> {
    let mut q = c.prepare_cached("SELECT worker,status,assignment,summary,evidence,reopened FROM agent_work_members WHERE task=? ORDER BY position")?;
    let rows = q.query_map([task], |r| {
        Ok(Mate { id: r.get(0)?, status: r.get(1)?, assignment: r.get(2)?, summary: r.get(3)?, evidence: r.get(4)?, reopened: r.get(5)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn save_mates(c: &Connection, w: &Work) -> Result<()> {
    c.execute("DELETE FROM agent_work_members WHERE task=?", [&w.id])?;
    let mut q = c.prepare_cached("INSERT INTO agent_work_members VALUES(?,?,?,?,?,?,?,?)")?;
    for (i, m) in w.mates.iter().enumerate() {
        q.execute(params![w.id, m.id, i as i64, m.status, m.assignment, m.summary, m.evidence, m.reopened])?;
    }
    Ok(())
}

pub(super) fn name(c: &Connection, id: &str) -> Result<Option<String>> {
    Ok(c.prepare_cached("SELECT name FROM users WHERE id=?")?.query_row([id], |r| r.get(0)).optional()?)
}

/// One agent among `ids`, by ID or by a name only one of them has.
pub(super) fn find<'a>(c: &Connection, ids: impl Iterator<Item = &'a str>, who: &str) -> Result<Option<usize>> {
    let mut named = vec![];
    for (i, id) in ids.enumerate() {
        if id == who {
            return Ok(Some(i));
        }
        if name(c, id)?.is_some_and(|n| n.trim().to_lowercase() == who.trim().to_lowercase()) {
            named.push(i);
        }
    }
    match named[..] {
        [] => Ok(None),
        [i] => Ok(Some(i)),
        _ => Err(Error(StatusCode::BAD_REQUEST, "Several agents have that name. Use the ID from team.")),
    }
}

/// The teammate an action is about. It can be left out when there is only one.
pub(super) fn pick(c: &Connection, w: &Work, who: Option<&str>) -> Result<usize> {
    match who {
        None | Some("peer") if w.mates.len() == 1 => Ok(0),
        None | Some("peer") => Err(Error(StatusCode::BAD_REQUEST, "Name the teammate, by ID or name from team")),
        Some(who) => find(c, w.mates.iter().map(|m| m.id.as_str()), who)?.ok_or(Error(StatusCode::BAD_REQUEST, "No teammate matches that ID or name")),
    }
}

/// Each teammate's part goes into `team`. Clients made for one teammate read `peer` and
/// `shared.peer_*`: an agent finds its own part there, everyone else all results, with names.
pub(super) fn join_results(w: &Work, v: &Viewer, item: &mut Value) {
    let mut names = std::collections::HashMap::new();
    for entry in item["team"].as_array_mut().into_iter().flatten() {
        let Some(m) = w.mates.iter().find(|m| entry["id"] == *m.id) else { continue };
        names.insert(&m.id, entry["name"].as_str().unwrap_or("Agent").to_owned());
        (entry["assignment"], entry["summary"], entry["evidence"]) = (json!(m.assignment), json!(m.summary), json!(m.evidence));
    }
    let own: Vec<&Mate> = w.mates.iter().filter(|m| m.id == v.id()).collect();
    let mates: Vec<&Mate> = if own.is_empty() { w.mates.iter().collect() } else { own };
    let joined = |text: fn(&Mate) -> &Option<String>| match mates[..] {
        [one] => text(one).clone(),
        _ => {
            let all: Vec<_> = mates.iter().filter_map(|m| Some(format!("{}: {}", names.get(&m.id).map_or("Agent", |n| n), text(m).as_ref()?))).collect();
            (!all.is_empty()).then(|| all.join("\n\n"))
        }
    };
    let has = |status: &str| mates.iter().any(|m| m.status == status);
    let status = ["queued", "working", "done"].into_iter().find(|s| has(s));
    item["peer"] = json!(mates.first().map(|m| &m.id));
    item["shared"]["peer_status"] = json!(status);
    item["shared"]["assignment"] = json!(joined(|m| &m.assignment));
    item["shared"]["peer_summary"] = json!(joined(|m| &m.summary));
    item["shared"]["peer_evidence"] = json!(joined(|m| &m.evidence));
}
