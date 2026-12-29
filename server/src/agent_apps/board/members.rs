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

/// Added after the first version of the table: `role` is `reviewer`, or NULL for a teammate, and
/// `sha` the commit it submitted.
pub(super) fn migrate(c: &Connection) -> rusqlite::Result<()> {
    for column in ["role", "sha"] {
        let known = c.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('agent_work_members') WHERE name=?)", [column], |r| r.get::<_, bool>(0))?;
        if !known {
            c.execute_batch(&format!("ALTER TABLE agent_work_members ADD COLUMN {column} TEXT"))?;
        }
    }
    Ok(())
}

/// What a reviewer is asked to do.
const REVIEW: &str = "Check the finished result against the brief, on your own. Look at what was really made, not only at what the summaries say. You cannot see what the others wrote to each other, so whatever the result itself does not show counts as not shown. If something has to be fixed, send it back with reopen and a note that says what: you can do that once. Otherwise submit what you checked, what holds, and what is still wrong or unproven. Do not change the document.";

/// `approved` agents see nothing yet. With an assignment they are `queued`, `working`, then `done`.
pub(super) struct Mate {
    pub id: String,
    pub status: String,
    pub assignment: Option<String>,
    pub summary: Option<String>,
    pub evidence: Option<String>,
    pub commit: Option<String>,
    /// How often the lead called this agent back in this round.
    pub reopened: i64,
    /// Checks the result once everyone else is done, and is not part of the team's talk.
    pub reviewer: bool,
}
impl Mate {
    pub fn new(id: String) -> Self {
        Self { id, status: "approved".into(), assignment: None, summary: None, evidence: None, commit: None, reopened: 0, reviewer: false }
    }
    pub fn reviewer(id: String) -> Self {
        Self { reviewer: true, ..Self::new(id) }
    }
    /// Everyone else is done: the reviewer's turn.
    pub fn review(&mut self) {
        self.assign(REVIEW.into());
    }
    /// The reviewer waits again until the others are done.
    pub fn stand_by(&mut self) {
        self.again();
        self.assignment = None;
        self.status = "approved".into();
    }
    pub fn assign(&mut self, text: String) {
        self.assignment = Some(text);
        self.status = "queued".into();
    }
    pub fn again(&mut self) {
        self.status = "queued".into();
        (self.summary, self.evidence, self.commit) = (None, None, None);
    }
}

pub(super) fn load(c: &Connection, task: &str) -> Result<Vec<Mate>> {
    let mut q = c.prepare_cached("SELECT worker,status,assignment,summary,evidence,reopened,role IS NOT NULL,sha FROM agent_work_members WHERE task=? ORDER BY position")?;
    let rows = q.query_map([task], |r| {
        Ok(Mate { id: r.get(0)?, status: r.get(1)?, assignment: r.get(2)?, summary: r.get(3)?, evidence: r.get(4)?, reopened: r.get(5)?, reviewer: r.get(6)?, commit: r.get(7)? })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn save_mates(c: &Connection, w: &Work) -> Result<()> {
    c.execute("DELETE FROM agent_work_members WHERE task=?", [&w.id])?;
    let mut q = c.prepare_cached("INSERT INTO agent_work_members(task,worker,position,status,assignment,summary,evidence,reopened,role,sha) VALUES(?,?,?,?,?,?,?,?,?,?)")?;
    for (i, m) in w.mates.iter().enumerate() {
        q.execute(params![w.id, m.id, i as i64, m.status, m.assignment, m.summary, m.evidence, m.reopened, m.reviewer.then_some("reviewer"), m.commit])?;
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
    // The reviewer is nobody's teammate: agents cannot give it a part, or take it off.
    let there: Vec<usize> = (0..w.mates.len()).filter(|i| !w.mates[*i].reviewer).collect();
    match who {
        None | Some("peer") if there.len() == 1 => Ok(there[0]),
        None | Some("peer") => Err(Error(StatusCode::BAD_REQUEST, "Name the teammate, by ID or name from team")),
        Some(who) => {
            let i = find(c, there.iter().map(|i| w.mates[*i].id.as_str()), who)?;
            Ok(there[i.ok_or(Error(StatusCode::BAD_REQUEST, "No teammate matches that ID or name"))?])
        }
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
