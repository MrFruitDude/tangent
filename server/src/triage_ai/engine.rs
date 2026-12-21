//! The suggestion engine (AI-43, AI-44, AI-47, AI-49, AI-50).
//!
//! A run looks for existing issues that read like this one (`embed`), tallies how those were
//! handled (search hints, which need no model), then asks the workspace's model through the AI
//! gateway to propose a team, project, assignee and labels from the allowed options, and to say
//! which similar issues are duplicates or related. Every proposal is checked against the
//! options and the similar issues it was shown, so a model can't invent an id. Each step is
//! written to the run's log as it happens, so the reasoning so far is readable while the run
//! is still processing.
//!
//! Runs start when an issue lands in triage of a team with suggestions on (only issues created
//! after the workspace turned them on), or on demand for any issue. The team's behaviour for
//! each property decides what happens to a proposal: hidden ones are dropped, auto-applied ones
//! are applied at once as the Triage AI system user, the rest wait for someone to accept or
//! decline them.

use super::embed;
use super::settings::{self, Effective};
use crate::Store;
use crate::store::Mutation;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::collections::{HashMap, HashSet};

pub const SYSTEM_USER_ID: &str = "system-triage-ai";
pub const SYSTEM_USER_NAME: &str = "Triage AI";
pub const FEATURE: &str = "triage_suggestions";
/// Issues compared per run, newest first.
const POOL: usize = 2000;
/// Below this an issue isn't "similar" at all.
const MIN_SIMILAR: f32 = 0.25;
/// Similar issues the model sees as duplicate or relation candidates.
const MAX_SIMILAR: usize = 8;

pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS triage_ai_runs (
            id TEXT PRIMARY KEY,
            issue_id TEXT NOT NULL,
            trigger TEXT NOT NULL,
            requested_by TEXT,
            status TEXT NOT NULL,
            log TEXT NOT NULL DEFAULT '[]',
            reasoning TEXT,
            error TEXT,
            model TEXT,
            session_id TEXT,
            created_ms INTEGER NOT NULL,
            finished_ms INTEGER
        );
        CREATE INDEX IF NOT EXISTS triage_ai_runs_issue ON triage_ai_runs (issue_id, created_ms);
        CREATE INDEX IF NOT EXISTS triage_ai_runs_status ON triage_ai_runs (status);
        CREATE TABLE IF NOT EXISTS triage_ai_suggestions (
            id TEXT PRIMARY KEY,
            run_id TEXT NOT NULL,
            issue_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            value_id TEXT NOT NULL,
            reason TEXT NOT NULL DEFAULT '',
            score REAL,
            mode TEXT NOT NULL DEFAULT 'show',
            state TEXT NOT NULL DEFAULT 'pending',
            decided_by TEXT,
            decided_ms INTEGER,
            created_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS triage_ai_suggestions_issue ON triage_ai_suggestions (issue_id, state);
        CREATE INDEX IF NOT EXISTS triage_ai_suggestions_run ON triage_ai_suggestions (run_id);",
    )
}

// ---- the issue and its neighbours ------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct IssueInfo {
    pub id: String,
    pub team_id: String,
    pub identifier: String,
    pub title: String,
    pub description: Option<String>,
    pub assignee_id: Option<String>,
    pub project_id: Option<String>,
    pub label_ids: Vec<String>,
    pub in_triage: bool,
    pub state_type: Option<String>,
}

const ISSUE_COLUMNS: &str = "i.id, i.team_id, t.key || '-' || i.number, i.title, i.description, i.assignee_id, i.project_id, i.label_ids, s.type";

fn issue_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<IssueInfo> {
    let labels: Option<String> = r.get(7)?;
    let state_type: Option<String> = r.get(8)?;
    Ok(IssueInfo {
        id: r.get(0)?,
        team_id: r.get(1)?,
        identifier: r.get(2)?,
        title: r.get(3)?,
        description: r.get(4)?,
        assignee_id: r.get(5)?,
        project_id: r.get(6)?,
        label_ids: labels.and_then(|l| serde_json::from_str(&l).ok()).unwrap_or_default(),
        in_triage: state_type.as_deref() == Some("triage"),
        state_type,
    })
}

pub fn issue(conn: &Connection, id: &str) -> rusqlite::Result<Option<IssueInfo>> {
    conn.query_row(
        &format!("SELECT {ISSUE_COLUMNS} FROM issues i JOIN teams t ON t.id = i.team_id LEFT JOIN workflow_states s ON s.id = i.state_id WHERE i.id = ?1 AND i.trashed_at IS NULL"),
        [id],
        issue_row,
    )
    .optional()
}

/// The teams whose issues a run may draw on for `team` ("Include suggestions from"): every
/// live team, or the team and its sub-teams; private teams only when it is the issue's own, so
/// nothing a run shows (reasons, similar issues) reaches people outside a private team.
pub fn source_teams(conn: &Connection, team: &str, scope: &str) -> rusqlite::Result<HashSet<String>> {
    let base: Vec<String> = if scope == "team" {
        let mut v = vec![team.to_string()];
        v.extend(crate::subteams::descendants(conn, team)?);
        v
    } else {
        conn.prepare_cached("SELECT id FROM teams WHERE deleted_at IS NULL")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    let mut out = HashSet::new();
    for t in base {
        let live: bool = conn.query_row("SELECT deleted_at IS NULL FROM teams WHERE id = ?1", [&t], |r| r.get(0)).optional()?.unwrap_or(false);
        if live && (t == team || !crate::access::team_is_private(conn, &t)?) {
            out.insert(t);
        }
    }
    Ok(out)
}

#[derive(Clone, Debug)]
pub struct Similar {
    pub issue: IssueInfo,
    pub score: f32,
}

/// Issues in `teams` that read most like `text`, best first.
/// The issues a run compares with: the newest in `teams`, `skip` left out.
pub fn pool(conn: &Connection, skip: Option<&str>, teams: &HashSet<String>) -> rusqlite::Result<Vec<IssueInfo>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {ISSUE_COLUMNS} FROM issues i JOIN teams t ON t.id = i.team_id LEFT JOIN workflow_states s ON s.id = i.state_id
         WHERE i.trashed_at IS NULL AND i.id != ?1 ORDER BY i.created_at DESC LIMIT {POOL}"
    ))?;
    let pool: Vec<IssueInfo> = stmt.query_map([skip.unwrap_or("")], issue_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(pool.into_iter().filter(|i| teams.contains(&i.team_id)).collect())
}

pub fn similar(conn: &Connection, skip: Option<&str>, text_vector: &[f32], teams: &HashSet<String>, limit: usize) -> rusqlite::Result<Vec<Similar>> {
    let mut out = vec![];
    for i in pool(conn, skip, teams)? {
        let v = embed::issue_vector(conn, &i.id, &i.title, i.description.as_deref())?;
        let score = embed::cosine(text_vector, &v);
        if score >= MIN_SIMILAR {
            out.push(Similar { issue: i, score });
        }
    }
    out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    out.truncate(limit);
    Ok(out)
}

/// A search-based hint: how strongly similar issues point at one value.
#[derive(Clone, Debug)]
pub struct Hint {
    pub property: String,
    pub value: String,
    /// Share of the similar issues' weight (0..1), plus a bonus for a label named in the text.
    pub weight: f32,
    /// How many of `of` similar issues carry the value.
    pub count: usize,
    pub of: usize,
}

/// Tally the properties of similar issues that are past triage (AI-50: no model involved).
/// `label_names` adds a label whose whole name appears in the text.
pub fn hints(similar: &[Similar], text: &str, label_names: &[(String, String)]) -> Vec<Hint> {
    let settled: Vec<&Similar> = similar.iter().filter(|s| !s.issue.in_triage).take(8).collect();
    let total: f32 = settled.iter().map(|s| s.score).sum();
    let mut tally: HashMap<(String, String), (f32, usize)> = HashMap::new();
    for s in &settled {
        let mut add = |p: &str, v: &str| {
            let e = tally.entry((p.to_string(), v.to_string())).or_insert((0.0, 0));
            e.0 += s.score;
            e.1 += 1;
        };
        add("team", &s.issue.team_id);
        if let Some(a) = &s.issue.assignee_id {
            add("assignee", a);
        }
        if let Some(p) = &s.issue.project_id {
            add("project", p);
        }
        for l in &s.issue.label_ids {
            add("label", l);
        }
    }
    let mut out: Vec<Hint> = tally
        .into_iter()
        .map(|((property, value), (w, count))| Hint { property, value, weight: if total > 0.0 { w / total } else { 0.0 }, count, of: settled.len() })
        .collect();
    let words: HashSet<String> = embed::tokens(text).into_iter().collect();
    for (id, name) in label_names {
        let name_words = embed::tokens(name);
        if !name_words.is_empty() && name_words.iter().all(|w| words.contains(w)) {
            match out.iter_mut().find(|h| h.property == "label" && &h.value == id) {
                Some(h) => h.weight += 0.5,
                None => out.push(Hint { property: "label".into(), value: id.clone(), weight: 0.5, count: 0, of: settled.len() }),
            }
        }
    }
    out.sort_by(|a, b| b.weight.partial_cmp(&a.weight).unwrap_or(std::cmp::Ordering::Equal).then(a.value.cmp(&b.value)));
    out
}

// ---- what can be suggested --------------------------------------------------------------------

/// Allowed values per property: (id, name).
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub by_property: HashMap<String, Vec<(String, String)>>,
}

impl Options {
    pub fn name(&self, property: &str, id: &str) -> Option<&str> {
        self.by_property.get(property)?.iter().find(|(i, _)| i == id).map(|(_, n)| n.as_str())
    }
}

fn strings(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> rusqlite::Result<Vec<(String, String)>> {
    conn.prepare(sql)?.query_map(p, |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
}

/// Every value a person could pick for the issue, before team behaviours.
pub fn all_options(conn: &Connection, issue: &IssueInfo, teams: &HashSet<String>) -> rusqlite::Result<Options> {
    let mut o = Options::default();
    let team_rows = strings(conn, "SELECT id, name FROM teams WHERE deleted_at IS NULL AND retired_at IS NULL ORDER BY name", [])?;
    o.by_property.insert("team".into(), team_rows.into_iter().filter(|(id, _)| teams.contains(id)).collect());
    let projects: Vec<(String, String, Option<String>)> = conn
        .prepare("SELECT id, name, team_ids FROM projects WHERE deleted_at IS NULL AND completed_at IS NULL AND canceled_at IS NULL ORDER BY name")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    o.by_property.insert(
        "project".into(),
        projects
            .into_iter()
            .filter(|(_, _, t)| {
                let ids: Vec<String> = t.as_deref().and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
                ids.iter().any(|id| teams.contains(id))
            })
            .map(|(id, name, _)| (id, name))
            .collect(),
    );
    o.by_property.insert(
        "assignee".into(),
        strings(
            conn,
            "SELECT u.id, u.name FROM team_members m JOIN users u ON u.id = m.user_id
             WHERE m.team_id = ?1 AND COALESCE(u.kind, '') != 'system' AND COALESCE(u.active, 1) = 1 ORDER BY u.name",
            [&issue.team_id],
        )?,
    );
    o.by_property.insert(
        "label".into(),
        strings(conn, "SELECT id, name FROM labels WHERE (team_id = ?1 OR team_id IS NULL) AND COALESCE(is_group, 0) = 0 AND archived_at IS NULL ORDER BY name", [&issue.team_id])?,
    );
    Ok(o)
}

/// Drop what the team hides and what the issue already has.
pub fn narrowed(o: &Options, eff: &Effective, issue: &IssueInfo) -> Options {
    let mut out = Options::default();
    for (p, values) in &o.by_property {
        let kept = values
            .iter()
            .filter(|(id, _)| eff.mode_for(p, id) != "hide")
            .filter(|(id, _)| match p.as_str() {
                "team" => *id != issue.team_id,
                "project" => issue.project_id.as_deref() != Some(id),
                "assignee" => issue.assignee_id.as_deref() != Some(id),
                "label" => !issue.label_ids.contains(id),
                _ => true,
            })
            .cloned()
            .collect();
        out.by_property.insert(p.clone(), kept);
    }
    out
}

// ---- runs --------------------------------------------------------------------------------------

/// Queue a run for `issue`, or return the one already queued or processing.
pub fn queue(conn: &Connection, issue: &str, trigger: &str, requested_by: Option<&str>, now: i64) -> rusqlite::Result<String> {
    if let Some(id) = conn
        .query_row("SELECT id FROM triage_ai_runs WHERE issue_id = ?1 AND status IN ('queued', 'processing') ORDER BY created_ms DESC LIMIT 1", [issue], |r| r.get::<_, String>(0))
        .optional()?
    {
        return Ok(id);
    }
    let id = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO triage_ai_runs (id, issue_id, trigger, requested_by, status, created_ms) VALUES (?1, ?2, ?3, ?4, 'queued', ?5)",
        params![id, issue, trigger, requested_by, now],
    )?;
    Ok(id)
}

/// Issues that landed in triage of a team with suggestions on, since they were turned on, and
/// have had no run yet: queue one each.
pub fn queue_arrivals(store: &Store) -> rusqlite::Result<usize> {
    let now = store.now_ms();
    store.with_conn(|c| -> rusqlite::Result<usize> {
        let w = settings::workspace(c)?;
        let Some(since) = w.enabled_ms.filter(|_| w.enabled) else { return Ok(0) };
        let since = crate::time::format_ts(since);
        let waiting: Vec<(String, String)> = c
            .prepare_cached(
                "SELECT i.id, i.team_id FROM issues i JOIN workflow_states s ON s.id = i.state_id AND s.type = 'triage'
                 WHERE i.trashed_at IS NULL AND i.created_at >= ?1
                   AND NOT EXISTS (SELECT 1 FROM triage_ai_runs r WHERE r.issue_id = i.id)",
            )?
            .query_map([&since], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut n = 0;
        for (issue, team) in waiting {
            if settings::effective(c, &team)?.enabled {
                queue(c, &issue, "triage", None, now)?;
                n += 1;
            }
        }
        Ok(n)
    })
}

fn log(store: &Store, run: &str, line: &str) {
    let _ = store.with_conn(|c| c.execute("UPDATE triage_ai_runs SET log = json_insert(log, '$[#]', ?2) WHERE id = ?1", params![run, line]));
}

fn finish(store: &Store, run: &str, status: &str, error: Option<&str>) {
    let now = store.now_ms();
    let _ = store.with_conn(|c| c.execute("UPDATE triage_ai_runs SET status = ?2, error = ?3, finished_ms = ?4 WHERE id = ?1", params![run, status, error, now]));
}

/// Process every queued run.
pub async fn run_pending(store: &Store) {
    loop {
        let next: Option<String> = store
            .with_conn(|c| c.query_row("SELECT id FROM triage_ai_runs WHERE status = 'queued' ORDER BY created_ms LIMIT 1", [], |r| r.get(0)).optional())
            .ok()
            .flatten();
        let Some(id) = next else { return };
        run(store, &id).await;
    }
}

fn pct(x: f32) -> String {
    format!("{}%", (x * 100.0).round() as i64)
}

/// Claim and process one queued run (no-op when someone else already claimed it).
pub async fn run(store: &Store, run_id: &str) {
    let claimed = store.with_conn(|c| c.execute("UPDATE triage_ai_runs SET status = 'processing' WHERE id = ?1 AND status = 'queued'", [run_id])).unwrap_or(0);
    if claimed == 0 {
        return;
    }
    if let Err(e) = process(store, run_id).await {
        finish(store, run_id, "failed", Some(&e));
    }
}

struct Prepared {
    issue: IssueInfo,
    eff: Effective,
    similar: Vec<Similar>,
    options: Options,
    hints: Vec<Hint>,
    declined: HashSet<(String, String)>,
    requested_by: Option<String>,
    scope_label: String,
    names: HashMap<String, String>,
}

fn prepare(store: &Store, run_id: &str, semantic: Option<Vec<Similar>>) -> Result<Prepared, String> {
    store
        .with_conn(|c| -> rusqlite::Result<Result<Prepared, String>> {
            let (issue_id, requested_by): (String, Option<String>) = c.query_row("SELECT issue_id, requested_by FROM triage_ai_runs WHERE id = ?1", [run_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let Some(issue) = issue(c, &issue_id)? else { return Ok(Err("The issue is gone.".into())) };
            let eff = settings::effective(c, &issue.team_id)?;
            if !eff.enabled {
                return Ok(Err("Triage suggestions are off for this team.".into()));
            }
            let teams = source_teams(c, &issue.team_id, &eff.scope)?;
            let team_name: String = c.query_row("SELECT name FROM teams WHERE id = ?1", [&issue.team_id], |r| r.get(0))?;
            let scope_label = if eff.scope == "team" { format!("{team_name} and its sub-teams") } else { "all teams".to_string() };
            let similar = match semantic {
                Some(s) => s,
                None => {
                    let vector = embed::issue_vector(c, &issue.id, &issue.title, issue.description.as_deref())?;
                    similar(c, Some(&issue.id), &vector, &teams, 12)?
                }
            };
            let all = all_options(c, &issue, &teams)?;
            let options = narrowed(&all, &eff, &issue);
            let text = embed::issue_text(&issue.title, issue.description.as_deref());
            let hints = hints(&similar, &text, all.by_property.get("label").map(Vec::as_slice).unwrap_or(&[]));
            let declined = c
                .prepare("SELECT kind, value_id FROM triage_ai_suggestions WHERE issue_id = ?1 AND state = 'declined'")?
                .query_map([&issue.id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut names = HashMap::new();
            for (id, name) in strings(c, "SELECT id, name FROM users", [])?.into_iter().chain(strings(c, "SELECT id, name FROM teams", [])?).chain(strings(c, "SELECT id, name FROM projects", [])?).chain(strings(c, "SELECT id, name FROM labels", [])?) {
                names.insert(id, name);
            }
            Ok(Ok(Prepared { issue, eff, similar, options, hints, declined, requested_by, scope_label, names }))
        })
        .map_err(|e| e.to_string())?
}

const SYSTEM_PROMPT: &str = "You help a software team triage incoming issues. From the issue, the allowed options and how similar past issues were handled, propose the team, project, assignee and labels the issue should get, and point out existing issues it duplicates or relates to. Use only ids that appear in the options or the similar issues. Leave a property out when nothing fits well; don't guess. Follow the guidance; when levels disagree, the first (most local) level wins.

Answer with one JSON object and nothing else:
{\"reasoning\": \"two or three sentences on what you looked at\", \"suggestions\": [{\"property\": \"team|project|assignee|label\", \"id\": \"<option id>\", \"reason\": \"one sentence\"}], \"relations\": [{\"issue\": \"<similar issue identifier>\", \"type\": \"duplicate|related\", \"reason\": \"one sentence\"}]}";

fn prompt(p: &Prepared) -> String {
    let name = |id: &str| p.names.get(id).cloned().unwrap_or_else(|| id.to_string());
    let mut out = String::new();
    if !p.eff.guidance.is_empty() {
        out.push_str("Guidance, most local first (it weighs most):\n");
        for (level, team, text) in &p.eff.guidance {
            let who = team.as_deref().map(name).unwrap_or_else(|| "workspace".into());
            out.push_str(&format!("- {level} ({who}): {}\n", text.trim()));
        }
        out.push('\n');
    }
    let options: Map<String, Json> = settings::PROPERTIES
        .iter()
        .filter(|prop| p.eff.property_visible(prop))
        .map(|prop| (prop.to_string(), json!(p.options.by_property.get(*prop).cloned().unwrap_or_default().into_iter().map(|(id, n)| json!({"id": id, "name": n})).collect::<Vec<_>>())))
        .collect();
    let similar: Vec<Json> = p
        .similar
        .iter()
        .take(MAX_SIMILAR)
        .map(|s| {
            json!({
                "identifier": s.issue.identifier, "title": s.issue.title, "similarity": (s.score * 100.0).round() / 100.0,
                "status": s.issue.state_type, "team": name(&s.issue.team_id),
                "assignee": s.issue.assignee_id.as_deref().map(name), "project": s.issue.project_id.as_deref().map(name),
                "labels": s.issue.label_ids.iter().map(|l| name(l)).collect::<Vec<_>>(),
            })
        })
        .collect();
    let hints: Vec<Json> = p.hints.iter().filter(|h| p.options.name(&h.property, &h.value).is_some()).take(12).map(|h| json!({"property": h.property, "id": h.value, "name": name(&h.value), "weight": (h.weight * 100.0).round() / 100.0, "count": h.count, "of": h.of})).collect();
    let declined: Vec<Json> = p.declined.iter().map(|(k, v)| json!({"property": k, "id": v})).collect();
    let context = json!({
        "issue": {"identifier": p.issue.identifier, "title": p.issue.title, "description": p.issue.description, "team": name(&p.issue.team_id),
                  "assignee": p.issue.assignee_id.as_deref().map(name), "project": p.issue.project_id.as_deref().map(name),
                  "labels": p.issue.label_ids.iter().map(|l| name(l)).collect::<Vec<_>>()},
        "options": options,
        "similar": similar,
        "search_hints": hints,
        "declined_before": declined,
    });
    out.push_str("Context:\n```json\n");
    out.push_str(&serde_json::to_string_pretty(&context).unwrap_or_default());
    out.push_str("\n```\n");
    out
}

/// The first JSON object in a model's answer.
pub fn parse_answer(text: &str) -> Option<Json> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    (end > start).then(|| serde_json::from_str::<Json>(&text[start..=end]).ok()).flatten().filter(Json::is_object)
}

async fn process(store: &Store, run_id: &str) -> Result<(), String> {
    // With an embeddings model set up, similar issues are those that mean the same (AI-47);
    // otherwise, or when it fails, those that share wording.
    let (semantic, compared_with) = match super::semantic::for_run(store, run_id).await {
        Some(Ok((list, model))) => (Some(list), Some(model)),
        Some(Err(e)) => {
            log(store, run_id, &format!("Couldn't compare meaning ({e}); compared wording instead."));
            (None, None)
        }
        None => (None, None),
    };
    let p = prepare(store, run_id, semantic)?;
    let name = |id: &str| p.names.get(id).cloned().unwrap_or_else(|| id.to_string());
    match &compared_with {
        Some(model) => log(store, run_id, &format!("Compared what {} means with recent issues in {} ({model}).", p.issue.identifier, p.scope_label)),
        None => log(store, run_id, &format!("Compared {} with recent issues in {}.", p.issue.identifier, p.scope_label)),
    }
    if p.similar.is_empty() {
        log(store, run_id, "No existing issue reads like this one.");
    } else {
        let top: Vec<String> = p.similar.iter().take(3).map(|s| format!("{} {} ({})", s.issue.identifier, s.issue.title, pct(s.score))).collect();
        log(store, run_id, &format!("Closest: {}.", top.join(", ")));
    }
    let strong: Vec<String> = p
        .hints
        .iter()
        .filter(|h| h.weight >= 0.3 && p.options.name(&h.property, &h.value).is_some())
        .take(4)
        .map(|h| if h.count > 0 { format!("{} {} ({} of {} similar issues)", h.property, name(&h.value), h.count, h.of) } else { format!("label {} (named in the issue)", name(&h.value)) })
        .collect();
    if !strong.is_empty() {
        log(store, run_id, &format!("Similar issues point to {}.", strong.join(", ")));
    }
    if !p.eff.guidance.is_empty() {
        let levels: Vec<String> = p.eff.guidance.iter().map(|(l, t, _)| match t { Some(t) => format!("{l} ({})", name(t)), None => l.clone() }).collect();
        log(store, run_id, &format!("Following guidance from {}.", levels.join(", then ")));
    }
    let model_label = crate::ai::gateway::resolve(store, None).map(|r| r.model.label).map_err(|e| format!("No model to ask: {e}"))?;
    log(store, run_id, &format!("Asking {model_label} to weigh it up…"));
    // Arrivals run as the Triage AI system user, so usage reads "Triage AI" in the explorer.
    if p.requested_by.is_none() {
        let _ = store.ensure_system_user(SYSTEM_USER_ID, SYSTEM_USER_NAME, "#8B5CF6");
    }
    let actor = p.requested_by.clone().unwrap_or_else(|| SYSTEM_USER_ID.to_string());
    let outcome = crate::ai::gateway::start(
        store,
        crate::ai::gateway::Run {
            user_id: actor,
            team_id: Some(p.issue.team_id.clone()),
            issue_id: Some(p.issue.id.clone()),
            feature: FEATURE.into(),
            system: Some(SYSTEM_PROMPT.into()),
            prompt: prompt(&p),
            ..Default::default()
        },
    )
    .await
    .map_err(|e| match e {
        crate::ai::gateway::RunError::Blocked { blocked, .. } => format!("The AI spend limit is reached ({}).", blocked.scope),
        crate::ai::gateway::RunError::Provider { message, .. } => format!("The model could not be reached: {message}"),
        crate::ai::gateway::RunError::Unavailable(m) | crate::ai::gateway::RunError::Invalid(m) | crate::ai::gateway::RunError::Internal(m) => m,
        crate::ai::gateway::RunError::NotFound => "The AI session is gone.".into(),
    })?;
    let _ = store.with_conn(|c| c.execute("UPDATE triage_ai_runs SET model = ?2, session_id = ?3 WHERE id = ?1", params![run_id, outcome.model, outcome.session_id]));
    let answer = parse_answer(&outcome.text).ok_or("The model's answer could not be read.")?;
    let reasoning = answer["reasoning"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    if let Some(r) = &reasoning {
        log(store, run_id, r);
        let _ = store.with_conn(|c| c.execute("UPDATE triage_ai_runs SET reasoning = ?2 WHERE id = ?1", params![run_id, r]));
    }

    // Keep only what was offered.
    let mut picked: Vec<(String, String, String, Option<f32>)> = vec![];
    for s in answer["suggestions"].as_array().cloned().unwrap_or_default() {
        let (Some(prop), Some(id)) = (s["property"].as_str(), s["id"].as_str()) else { continue };
        let prop = if prop == "labels" { "label" } else { prop };
        if !settings::PROPERTIES.contains(&prop) || p.options.name(prop, id).is_none() || p.declined.contains(&(prop.to_string(), id.to_string())) {
            continue;
        }
        // One team, project and assignee; any number of labels.
        if prop != "label" && picked.iter().any(|(k, _, _, _)| k == prop) {
            continue;
        }
        if picked.iter().any(|(k, v, _, _)| k == prop && v == id) {
            continue;
        }
        let weight = p.hints.iter().find(|h| h.property == prop && h.value == id).map(|h| h.weight);
        picked.push((prop.to_string(), id.to_string(), s["reason"].as_str().unwrap_or("").trim().to_string(), weight));
    }
    let related_now: HashSet<String> = store
        .with_conn(|c| -> rusqlite::Result<HashSet<String>> {
            c.prepare("SELECT related_issue_id FROM issue_relations WHERE issue_id = ?1 UNION SELECT issue_id FROM issue_relations WHERE related_issue_id = ?1")?
                .query_map([&p.issue.id], |r| r.get(0))?
                .collect()
        })
        .map_err(|e| e.to_string())?;
    for r in answer["relations"].as_array().cloned().unwrap_or_default() {
        let (Some(ident), Some(kind)) = (r["issue"].as_str(), r["type"].as_str()) else { continue };
        if !["duplicate", "related"].contains(&kind) {
            continue;
        }
        let Some(s) = p.similar.iter().take(MAX_SIMILAR).find(|s| s.issue.identifier.eq_ignore_ascii_case(ident) || s.issue.id == ident) else { continue };
        if related_now.contains(&s.issue.id) || p.declined.contains(&(kind.to_string(), s.issue.id.clone())) || picked.iter().any(|(k, v, _, _)| (k == "duplicate" || k == "related") && *v == s.issue.id) {
            continue;
        }
        picked.push((kind.to_string(), s.issue.id.clone(), r["reason"].as_str().unwrap_or("").trim().to_string(), Some(s.score)));
    }

    // Store them; earlier pending suggestions give way to this run's.
    let now = store.now_ms();
    let mut auto = vec![];
    store
        .with_conn(|c| -> rusqlite::Result<()> {
            c.execute("UPDATE triage_ai_suggestions SET state = 'superseded' WHERE issue_id = ?1 AND state = 'pending'", [&p.issue.id])?;
            for (kind, value, reason, score) in &picked {
                let mode = if kind == "duplicate" || kind == "related" { "show".to_string() } else { p.eff.mode_for(kind, value) };
                if mode == "hide" {
                    continue;
                }
                let id = uuid::Uuid::new_v4().to_string();
                c.execute(
                    "INSERT INTO triage_ai_suggestions (id, run_id, issue_id, kind, value_id, reason, score, mode, state, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', ?9)",
                    params![id, run_id, p.issue.id, kind, value, reason, score.map(|s| s as f64), mode, now],
                )?;
                if mode == "auto_apply" {
                    auto.push(id);
                }
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    let shown = picked.len();
    log(store, run_id, &if shown == 0 { "Nothing worth suggesting.".to_string() } else { format!("{shown} suggestion{} ready.", if shown == 1 { "" } else { "s" }) });
    if !auto.is_empty() {
        let _ = store.ensure_system_user(SYSTEM_USER_ID, SYSTEM_USER_NAME, "#8B5CF6");
        for id in auto {
            match apply(store, SYSTEM_USER_ID, &id) {
                Ok(()) => {
                    let _ = store.with_conn(|c| c.execute("UPDATE triage_ai_suggestions SET state = 'auto_applied', decided_by = ?2, decided_ms = ?3 WHERE id = ?1", params![id, SYSTEM_USER_ID, now]));
                }
                Err(e) => log(store, run_id, &format!("Could not apply a suggestion automatically: {e}")),
            }
        }
    }
    finish(store, run_id, "done", None);
    Ok(())
}

fn mutation(entity: &str, id: &str, kind: &str, data: Json) -> Mutation {
    Mutation { mutation_id: None, entity: entity.into(), id: id.into(), kind: kind.into(), data: data.as_object().cloned().unwrap_or_default() }
}

/// Apply a suggestion to its issue as `actor` (their access applies, so nobody gets more than
/// they could do by hand).
pub fn apply(store: &Store, actor: &str, suggestion: &str) -> Result<(), String> {
    let row: Option<(String, String, String)> = store
        .with_conn(|c| c.query_row("SELECT issue_id, kind, value_id FROM triage_ai_suggestions WHERE id = ?1", [suggestion], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional())
        .map_err(|e| e.to_string())?;
    let Some((issue, kind, value)) = row else { return Err("unknown suggestion".into()) };
    let result = match kind.as_str() {
        "team" => store.mutate(actor, None, &[mutation("issues", &issue, "update", json!({"team_id": value}))]),
        "project" => store.mutate(actor, None, &[mutation("issues", &issue, "update", json!({"project_id": value}))]),
        "assignee" => store.mutate(actor, None, &[mutation("issues", &issue, "update", json!({"assignee_id": value}))]),
        "label" => store.mutate_computed(actor, None, |c| {
            let current: Option<String> = c.query_row("SELECT label_ids FROM issues WHERE id = ?1", [&issue], |r| r.get(0)).optional()?.flatten();
            let mut ids: Vec<String> = current.and_then(|l| serde_json::from_str(&l).ok()).unwrap_or_default();
            if ids.contains(&value) {
                return Ok(vec![]);
            }
            ids.push(value.clone());
            Ok(vec![mutation("issues", &issue, "update", json!({"label_ids": ids}))])
        }),
        "duplicate" => store.mutate(actor, None, &[mutation("issues", &issue, "update", json!({"merge_into": value}))]),
        "related" => store.mutate(
            actor,
            None,
            &[mutation("issue_relations", &uuid::Uuid::new_v4().to_string(), "create", json!({"issue_id": issue, "related_issue_id": value, "type": "related"}))],
        ),
        _ => return Err("unknown suggestion kind".into()),
    };
    result.map(|_| ()).map_err(|e| e.message)
}
