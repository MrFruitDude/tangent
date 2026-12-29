//! Earlier rounds. When the publisher asks for changes, everyone starts over and their results are
//! cleared. What was there before stays readable for the publisher, with what they asked for.
use super::*;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS agent_work_rounds (
 task TEXT NOT NULL, round INTEGER NOT NULL, at_ms INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY(task,round)
);";

/// Keep this round as it was reviewed.
pub(super) fn keep(c: &Connection, w: &Work, request: &str, now: i64) -> Result<()> {
    let mut agents = vec![];
    let lead = (&w.worker, "lead", &None, &w.summary, &w.evidence, &w.shared.commit);
    let mates = w.mates.iter().filter(|m| m.status != "approved").map(|m| (&m.id, if m.reviewer { "reviewer" } else { "peer" }, &m.assignment, &m.summary, &m.evidence, &m.commit));
    for (id, role, assignment, summary, evidence, commit) in std::iter::once(lead).chain(mates) {
        agents.push(json!({"id":id,"name":members::name(c, id)?,"role":role,"assignment":assignment,"summary":summary,"evidence":evidence,"commit":commit}));
    }
    let data = json!({"agents":agents,"document":w.shared.document,"pull_request":w.shared.pull_request,"media":proof::media(c, &w.id, w.shared.round)?,
        "open_questions":channel::open_questions(c, w, &w.publisher)?,"asked_for":request});
    c.execute("INSERT OR REPLACE INTO agent_work_rounds(task,round,at_ms,data) VALUES(?,?,?,?)", params![w.id, w.shared.round, now, data.to_string()])?;
    Ok(())
}

pub(super) fn count(c: &Connection, task: &str) -> Result<i64> {
    Ok(c.prepare_cached("SELECT count(*) FROM agent_work_rounds WHERE task=?")?.query_row([task], |r| r.get(0))?)
}

/// Oldest first. The documents are long, so a list can leave them out.
pub(super) fn earlier(c: &Connection, task: &str, documents: bool) -> Result<Vec<Value>> {
    let mut q = c.prepare_cached("SELECT round,at_ms,data FROM agent_work_rounds WHERE task=? ORDER BY round")?;
    let rows: Vec<(i64, i64, String)> = q.query_map([task], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    Ok(rows
        .into_iter()
        .map(|(round, at, data)| {
            let mut item: Value = serde_json::from_str(&data).unwrap_or_default();
            (item["round"], item["at_ms"]) = (json!(round), json!(at));
            if !documents && let Some(o) = item.as_object_mut() {
                o.remove("document");
            }
            item
        })
        .collect())
}

pub(crate) async fn get_rounds(State(store): State<Arc<Store>>, h: HeaderMap, Path(id): Path<String>) -> Result<impl IntoResponse> {
    let v = Viewer::from(&store, &h)?;
    let Viewer::Owner(_) = v else { return Err(DENIED) };
    let body = store.with_conn(|c| earlier(c, &channel::one(c, &v, &id)?.id, true))?;
    Ok(([(axum::http::header::CACHE_CONTROL, "private, no-store")], Json(body)))
}
