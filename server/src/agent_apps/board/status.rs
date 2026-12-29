//! What everyone in an issue's team may know about agents working on it: which issue, who started
//! it, which agents, how far they are, and the pull request. Never the brief, the messages, the
//! document or a result. Fields are listed one by one here, so that nothing new slips through.
use super::*;
use axum::extract::Query;

const OPEN: &str = "status IN ('queued','working','question','review')";
/// The most tasks in one answer.
const MOST: usize = 100;

/// Open work on this issue, whoever started it.
pub(super) fn on_issue(c: &Connection, issue: &str, now: i64) -> Result<Vec<Value>> {
    let mut q = c.prepare_cached(&format!("SELECT id,publisher FROM agent_work WHERE issue_id=? AND {OPEN} ORDER BY updated_ms DESC,rowid DESC"))?;
    let rows: Vec<(String, String)> = q.query_map([issue], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut out = vec![];
    for (id, publisher) in rows {
        // As its publisher sees it: work of someone who lost access to the team has ended.
        if let Ok(w) = channel::one(c, &Viewer::person(publisher), &id) {
            out.push(glance(c, &w, now)?);
        }
    }
    Ok(out)
}

fn glance(c: &Connection, w: &Work, now: i64) -> Result<Value> {
    let started: Option<i64> = c.query_row("SELECT min(at_ms) FROM agent_work_activity WHERE task=?", [&w.id], |r| r.get(0))?;
    let agents: Vec<Value> = channel::team(c, w, now)?.iter().map(|m| json!({"name":m.view["name"],"role":m.view["role"],"state":m.state})).collect();
    Ok(json!({"started_by":members::name(c, &w.publisher)?,"started_at":started.map(crate::time::format_ts),"status":w.status,"agents":agents,"pull_request":w.shared.pull_request}))
}

/// The same in a sentence.
pub(super) fn say(work: &Value) -> String {
    let agents: Vec<&str> = work["agents"].as_array().into_iter().flatten().filter_map(|a| a["name"].as_str()).collect();
    format!("{} for {} ({})", agents.join(", "), work["started_by"].as_str().unwrap_or("someone"), work["status"].as_str().unwrap_or_default())
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ask {
    /// Only this issue: ID or identifier.
    issue: Option<String>,
    /// Only tasks this agent is on: ID or name.
    agent: Option<String>,
    #[serde(default)]
    include_finished: bool,
}

/// Agents' work in all teams this person sees, latest first.
pub(super) fn seen(c: &Connection, v: &Viewer, ask: &Ask, now: i64) -> std::result::Result<Value, String> {
    let access = v.access(c)?;
    let issue = match &ask.issue {
        Some(key) => {
            let found = crate::lookup::issue(c, key)?;
            if !access.sees_team(found["team_id"].as_str().unwrap_or_default()) {
                return Err(format!("no issue matches '{key}'"));
            }
            Some(found["id"].as_str().unwrap_or_default().to_owned())
        }
        None => None,
    };
    list(c, v, &access, issue, ask, now).map_err(Into::into)
}

fn list(c: &Connection, v: &Viewer, access: &Access, issue: Option<String>, ask: &Ask, now: i64) -> Result<Value> {
    let wanted = |w: &Work| -> Result<bool> {
        let Some(who) = &ask.agent else { return Ok(true) };
        Ok(find(c, std::iter::once(w.worker.as_str()).chain(w.mates.iter().map(|m| m.id.as_str())), who)?.is_some())
    };
    let mut q = c.prepare_cached(&format!("SELECT id,publisher,team_id FROM agent_work WHERE (?1 IS NULL OR issue_id=?1) AND (?2 OR {OPEN}) ORDER BY updated_ms DESC,rowid DESC"))?;
    let rows = q.query_map(params![issue, ask.include_finished], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
    let (mut out, mut more) = (vec![], false);
    for row in rows {
        let (id, publisher, team) = row?;
        if !access.sees_team(&team) {
            continue;
        }
        let yours = publisher == v.id();
        let Ok(w) = channel::one(c, &Viewer::person(publisher), &id) else { continue };
        if !wanted(&w)? {
            continue;
        }
        if out.len() == MOST {
            more = true;
            break;
        }
        let mut item = glance(c, &w, now)?;
        tools::issue(c, &w, &mut item)?;
        if yours {
            (item["yours"], item["id"]) = (json!(true), json!(w.id));
        }
        out.push(item);
    }
    Ok(json!({"tasks":out,"more":more}))
}

pub(crate) async fn team_work(State(store): State<Arc<Store>>, h: HeaderMap, Query(ask): Query<Ask>) -> Response {
    let v = match Viewer::from(&store, &h) {
        Ok(v @ Viewer::Owner(_)) => v,
        Ok(_) => return DENIED.into_response(),
        Err(e) => return e.into_response(),
    };
    match store.with_conn(|c| seen(c, &v, &ask, store.now_ms())) {
        Ok(body) => ([(axum::http::header::CACHE_CONTROL, "private, no-store")], Json(body)).into_response(),
        Err(_) => HIDDEN.into_response(),
    }
}
