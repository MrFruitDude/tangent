//! Puts what only the publisher can do into their inbox, and from there into push and email: an
//! agent's question, a finished result, an agent that is gone or never came.
//!
//! The event is stored with the change itself, and a cursor says how far the inbox has read. So
//! nothing is lost when the server stops in between, and nothing arrives twice. When something goes
//! wrong the cursor stays and the next look tries again, for a while: one event that never works
//! must not hold up the others.
use super::*;

const GIVE_UP: i64 = 10 * 60_000;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS agent_work_inbox (one INTEGER PRIMARY KEY CHECK(one=1), seq INTEGER NOT NULL);
INSERT OR IGNORE INTO agent_work_inbox SELECT 1,coalesce(max(seq),0) FROM agent_work_events;";

pub(super) fn deliver(store: &Store) -> anyhow::Result<()> {
    type Row = (i64, String, String, String, String, Option<i64>, i64);
    let (seen, head, due) = store.with_conn(|c| {
        let seen: i64 = c.query_row("SELECT seq FROM agent_work_inbox", [], |r| r.get(0))?;
        let mut q = c.prepare_cached(
            "SELECT e.seq,e.task,w.publisher,e.actor,e.reason,e.message,e.at_ms FROM agent_work_events e JOIN agent_work w ON w.id=e.task AND w.publisher=e.recipient
             WHERE e.seq>? AND e.reason IN ('question','review','agent_stalled','not_started') ORDER BY e.seq",
        )?;
        let due: Vec<Row> = q.query_map([seen], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok::<_, rusqlite::Error>((seen, events::head(c).map_err(|_| rusqlite::Error::InvalidQuery)?, due))
    })?;
    for (seq, task, publisher, actor, reason, message, at) in due {
        let now = store.now_ms();
        let last = now - at > GIVE_UP;
        let found = match store.with_conn(|c| still(c, &task, &publisher, &actor, &reason, message, now)) {
            Ok(found) => found,
            Err(e) if e.0.is_server_error() && !last => anyhow::bail!("{}", e.1),
            Err(_) => None, // They may not see the task any more.
        };
        let sent = store.write_internal(&actor, |tx, ctx| {
            tx.execute("UPDATE agent_work_inbox SET seq=?", [seq])?;
            let Some((issue, data)) = &found else { return Ok(()) };
            crate::inbox::notify_about(tx, ctx, &publisher, "agent_work", &[crate::targets::Target::Issue(issue.clone())], None, data.clone(), None).map(|_| ())
        });
        if let Err(e) = sent {
            if !last {
                return Err(e.into());
            }
            tracing::warn!("an agent's {reason} did not reach the inbox: {e}");
            store.with_conn(|c| c.execute("UPDATE agent_work_inbox SET seq=?", [seq]))?;
        }
    }
    if head > seen {
        store.with_conn(|c| c.execute("UPDATE agent_work_inbox SET seq=max(seq,?)", [head]))?;
    }
    Ok(())
}

/// The issue and the words, if this still needs the person. They may have answered already.
fn still(c: &Connection, task: &str, publisher: &str, actor: &str, reason: &str, message: Option<i64>, now: i64) -> Result<Option<(String, Value)>> {
    let w = channel::one(c, &Viewer::person(publisher.into()), task)?;
    let name = members::name(c, actor)?;
    let needs = tools::needs(c, &w, &channel::team(c, &w, now)?)?;
    let Some(need) = needs.iter().find(|n| {
        n["reason"] == reason
            && match reason {
                "question" => n["reply_to"].as_i64() == message,
                "review" => true,
                _ => n["agent"] == json!(name),
            }
    }) else {
        return Ok(None);
    };
    let mut data = json!({"task":w.id,"reason":reason,"agent":name});
    if let Some(text) = need["question"].as_str() {
        data["text"] = json!(text);
    }
    Ok(Some((w.issue, data)))
}
