//! Wakes agents through MCP Events (`io.modelcontextprotocol/events`).
//!
//! Every change that concerns an agent adds one row in the same transaction, so an agent that was
//! away reads on from its cursor and misses nothing. An event only points at a task: the agent
//! reads the content with its tools, where its access is checked again.
use super::*;
use axum::response::sse::{Event, Sse};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS agent_work_events (
 seq INTEGER PRIMARY KEY AUTOINCREMENT, task TEXT NOT NULL, recipient TEXT, actor TEXT NOT NULL,
 reason TEXT NOT NULL, message INTEGER, at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS agent_work_events_recipient ON agent_work_events(recipient,seq);
CREATE INDEX IF NOT EXISTS agent_work_events_at ON agent_work_events(at_ms);
CREATE TABLE IF NOT EXISTS agent_work_listeners (
 worker TEXT NOT NULL, task TEXT NOT NULL, seen_ms INTEGER NOT NULL, PRIMARY KEY(worker,task)
);";

/// The one event type. Its name and fields are a contract with subscribed clients.
const NAME: &str = "work.update";
/// How long after its last sign of life a subscription still counts.
pub(super) const GRACE: i64 = 120_000;
const KEEP: i64 = 7 * 24 * 3600 * 1000;
const PAGE: usize = 200;

/// Why an agent is woken, and what it should do. The first six can end an agent's sleep.
const REASONS: [(&str, &str); 10] = [
    ("message", "Call wait_for_agents for this task to read your new messages."),
    ("answered", "The publisher answered. Read the feedback with list_agent_work and carry on."),
    ("ended", "You are no longer on this task. Stop working on it."),
    ("nobody_to_answer", "Everyone you could wait for has finished. Decide with what you know, or call a teammate back if you lead the task."),
    ("teammate_stalled", "The agent you wait for is gone. Carry on without it."),
    ("teammate_waiting", "Your teammates are waiting for you. Answer them, or decide and carry on."),
    ("assigned", "There is work for you. Read it with list_agent_work, then claim it."),
    ("called_back", "Your finished part needs another pass. Read the messages, then claim it again."),
    ("changes_requested", "The publisher asked for changes. Read the feedback with list_agent_work, then claim it again if it is queued."),
    ("offered_again", "Your part is on offer again. Claim it to continue."),
];
const WAKING: usize = 6;

/// Add an event to the transaction that causes it. No recipient means everyone on the task.
pub(super) fn emit(c: &Connection, task: &str, to: Option<&str>, actor: &str, reason: &str, message: Option<i64>, now: i64) -> Result<()> {
    debug_assert!(REASONS.iter().any(|(known, _)| *known == reason));
    c.prepare_cached("INSERT INTO agent_work_events(task,recipient,actor,reason,message,at_ms) VALUES(?,?,?,?,?,?)")?
        .execute(params![task, to, actor, reason, message, now])?;
    Ok(())
}

/// Old events go, except the newest: its number marks where the feed is.
pub(super) fn prune(c: &Connection, now: i64) -> Result<()> {
    c.prepare_cached("DELETE FROM agent_work_events WHERE at_ms<? AND seq<(SELECT max(seq) FROM agent_work_events)")?.execute([now - KEEP])?;
    c.prepare_cached("DELETE FROM agent_work_listeners WHERE seen_ms<?")?.execute([now - GRACE])?;
    Ok(())
}

/// Nobody could reach a server that was down. Everyone who listened or held a lease then
/// gets the usual time to come back. Who was gone already stays gone.
pub(super) fn restarted(c: &Connection, now: i64) -> Result<()> {
    c.execute("UPDATE agent_work_listeners SET seen_ms=?", [now])?;
    c.execute("UPDATE agent_work_presence SET expires_ms=max(expires_ms,?1+lease_ms) WHERE lease IS NOT NULL AND told_ms IS NOT expires_ms", [now])?;
    Ok(())
}

pub(super) fn head(c: &Connection) -> Result<i64> {
    Ok(c.prepare_cached("SELECT coalesce(max(seq),0) FROM agent_work_events")?.query_row([], |r| r.get(0))?)
}

pub(super) fn cursor(seq: i64) -> String {
    format!("w{seq}")
}

/// Whether something would wake this agent for this task.
pub(super) fn listening(c: &Connection, worker: &str, task: &str, now: i64) -> Result<bool> {
    Ok(c.prepare_cached("SELECT EXISTS(SELECT 1 FROM agent_work_listeners WHERE worker=?1 AND task IN ('',?2) AND seen_ms>?3)")?
        .query_row(params![worker, task, now - GRACE], |r| r.get(0))?)
}

/// A JSON-RPC error: code, message and data.
pub(crate) struct Failure(pub i64, pub &'static str, pub Value);
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        match e.0 {
            StatusCode::INTERNAL_SERVER_ERROR => Self(-32603, e.1, json!({})),
            StatusCode::BAD_REQUEST => Self(-32602, e.1, json!({})),
            _ => Self(-32024, "Forbidden", json!({"reason":e.1})),
        }
    }
}
impl From<rusqlite::Error> for Failure {
    fn from(e: rusqlite::Error) -> Self {
        Error::from(e).into()
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Filter {
    task: Option<String>,
    reasons: Option<Vec<String>>,
}
impl Filter {
    fn wants(&self, task: &str, reason: &str) -> bool {
        self.task.as_deref().is_none_or(|t| t == task) && self.reasons.as_ref().is_none_or(|all| all.iter().any(|r| r == reason))
    }
    /// Keep the agent's place as someone who can be woken, if this subscription can do that.
    fn touch(&self, c: &Connection, worker: &str, now: i64) -> Result<()> {
        if REASONS[..WAKING].iter().all(|(reason, _)| self.reasons.as_ref().is_none_or(|all| all.iter().any(|r| r == reason))) {
            c.prepare_cached("INSERT INTO agent_work_listeners VALUES(?1,?2,?3) ON CONFLICT(worker,task) DO UPDATE SET seen_ms=?3")?
                .execute(params![worker, self.task.as_deref().unwrap_or_default(), now])?;
            // Back again. Look at its tasks once more: it may have missed that others are gone, and
            // if it disappears again itself, they hear about that too.
            c.prepare_cached(
                "UPDATE agent_work_presence SET told_ms=NULL WHERE told_ms IS NOT NULL AND task IN
                 (SELECT task FROM agent_work_presence WHERE worker=?1 AND ?2 IN ('',task) AND asleep AND told_ms IS NOT NULL)",
            )?
                .execute(params![worker, self.task.as_deref().unwrap_or_default()])?;
        }
        Ok(())
    }
}

/// The parameters `events/poll` and `events/stream` share. Unknown ones are left alone, as MCP asks.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ask {
    name: String,
    #[serde(default)]
    arguments: Option<Filter>,
    cursor: Option<String>,
    max_age_ms: Option<i64>,
    max_events: Option<usize>,
    heartbeat_ms: Option<u64>,
}

fn ask(params: &Value) -> std::result::Result<(Ask, Filter), Failure> {
    let mut ask: Ask = serde_json::from_value(params.clone()).map_err(|_| Failure(-32602, "Check name, arguments and cursor", json!({})))?;
    if ask.name != NAME {
        return Err(Failure(-32023, "NotFound", json!({"kind":"event"})));
    }
    let filter = ask.arguments.take().unwrap_or_default();
    if filter.reasons.iter().flatten().any(|r| !REASONS.iter().any(|(known, _)| known == r)) {
        return Err(Failure(-32602, "Unknown reason", json!({"reasons":REASONS.map(|(reason, _)| reason)})));
    }
    Ok((ask, filter))
}

/// Where to start reading, and whether that skips events the client did not get.
fn position(c: &Connection, ask: &Ask, now: i64) -> Result<(i64, bool)> {
    let head = head(c)?;
    let Some(given) = &ask.cursor else { return Ok((head, false)) };
    let from: i64 = given.strip_prefix('w').and_then(|n| n.parse().ok()).filter(|n| *n >= 0).ok_or(Error(StatusCode::BAD_REQUEST, "Unknown cursor"))?;
    if from > head {
        return Ok((head, true)); // From before a backup was restored.
    }
    let oldest: Option<i64> = c.query_row("SELECT min(seq) FROM agent_work_events", [], |r| r.get(0))?;
    let mut start = oldest.map_or(from, |seq| from.max(seq - 1));
    if let Some(age) = ask.max_age_ms {
        let old: Option<i64> = c.query_row("SELECT max(seq) FROM agent_work_events WHERE at_ms<?", [now.saturating_sub(age.max(0))], |r| r.get(0))?;
        start = start.max(old.unwrap_or(0));
    }
    Ok((start, start > from))
}

struct Page {
    events: Vec<(i64, Value)>,
    /// Everything up to here was looked at, also what did not concern this agent.
    seen: i64,
    more: bool,
}

fn page(c: &Connection, v: &Viewer, filter: &Filter, after: i64, max: usize) -> Result<Page> {
    type Row = (i64, String, String, String, Option<i64>, i64);
    let rows: Vec<Row> = c
        .prepare_cached(
            "SELECT seq,task,actor,reason,message,at_ms FROM agent_work_events WHERE seq>?1 AND actor<>?2 AND (recipient=?2 OR recipient IS NULL AND
             (EXISTS(SELECT 1 FROM agent_work w WHERE w.id=task AND w.worker=?2) OR EXISTS(SELECT 1 FROM agent_work_members m WHERE m.task=agent_work_events.task AND m.worker=?2)))
             ORDER BY seq LIMIT ?3",
        )?
        .query_map(params![after, v.id(), PAGE as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let full = rows.len() == PAGE;
    let mut out = Page { events: vec![], seen: after, more: false };
    let mut tasks: HashMap<String, Option<Work>> = HashMap::new();
    for (seq, task, actor, reason, message, at) in rows {
        if out.events.len() == max {
            out.more = true;
            return Ok(out);
        }
        out.seen = seq;
        if !filter.wants(&task, &reason) {
            continue;
        }
        let mut data = json!({"task":task,"reason":reason,"next":REASONS.iter().find(|(known, _)| *known == reason).map(|(_, next)| next)});
        if reason != "ended" {
            if !tasks.contains_key(&task) {
                tasks.insert(task.clone(), read(c, v, Some(&task))?.pop());
            }
            // Hidden from this agent by now, or no longer news to it.
            let Some(Some(w)) = tasks.get(&task) else { continue };
            if !current(c, w, v.id(), &reason, message)? {
                continue;
            }
            if !actor.is_empty() {
                data["from"] = json!(actor);
                data["from_name"] = json!(members::name(c, &actor)?);
                data["from_kind"] = json!(if actor == w.publisher { "person" } else { "agent" });
            }
            if let Some(seq) = message {
                data["message"] = json!(seq);
                data["kind"] = json!(c.query_row("SELECT kind FROM agent_work_messages WHERE seq=?", [seq], |r| r.get::<_, String>(0)).optional()?);
            }
        }
        out.events.push((seq, json!({"eventId":format!("evt_{seq}"),"name":NAME,"timestamp":crate::time::format_ts(at),"data":data})));
    }
    if full {
        out.more = true;
    } else {
        out.seen = head(c)?.max(after);
    }
    Ok(out)
}

fn current(c: &Connection, w: &Work, me: &str, reason: &str, message: Option<i64>) -> Result<bool> {
    let stage = channel::stage_of(c, w, me)?;
    Ok(match reason {
        "message" => stage == "working" && message > Some(channel::handed(c, &w.id, me)?),
        "changes_requested" => matches!(stage, "queued" | "working"),
        "assigned" | "called_back" | "offered_again" => stage == "queued",
        _ => stage == "working",
    })
}

pub(crate) fn event_types() -> Value {
    json!([{
        "name":NAME,"title":"Work on your tasks","delivery":["push","poll"],
        "description":"Fires when a task needs this agent: new work, a message from a teammate or the publisher, an answer, requested changes, or a teammate that waits for it or is gone. Read the content with the tools named in next.",
        "inputSchema":{"type":"object","additionalProperties":false,"properties":{
            "task":{"type":"string","description":"Only this task. Leave it out to hear about new work too"},
            "reasons":{"type":"array","items":{"type":"string","enum":REASONS.map(|(reason, _)| reason)},"description":"Only these reasons. Leave it out to be able to sleep: every reason that ends a wait is needed for that"}}},
        "payloadSchema":{"type":"object","required":["task","reason"],"properties":{
            "task":{"type":"string"},"reason":{"type":"string","enum":REASONS.map(|(reason, _)| reason)},
            "from":{"type":"string"},"from_name":{"type":["string","null"]},"from_kind":{"type":"string","enum":["agent","person"]},
            "message":{"type":"integer"},"kind":{"type":["string","null"]},"next":{"type":"string"}}}
    }])
}

pub(crate) fn poll_events(store: &Store, caller: &compat::Caller, params: &Value) -> std::result::Result<Value, Failure> {
    let (ask, filter) = ask(params)?;
    let (v, now) = (Viewer::Worker(caller.clone()), store.now_ms());
    store.with_conn(|c| {
        v.access(c)?;
        filter.touch(c, v.id(), now)?;
        let (from, truncated) = position(c, &ask, now)?;
        let page = page(c, &v, &filter, from, ask.max_events.unwrap_or(50).clamp(1, 100))?;
        let events: Vec<_> = page.events.into_iter().map(|(_, event)| event).collect();
        Ok(json!({"events":events,"cursor":cursor(page.seen),"truncated":truncated,"hasMore":page.more,"nextPollMs":5000}))
    })
}

struct Feed {
    store: Arc<Store>,
    headers: HeaderMap,
    changed: tokio::sync::watch::Receiver<()>,
    id: Value,
    filter: Filter,
    seen: i64,
    heartbeat: Duration,
    sent: Instant,
    ready: VecDeque<Value>,
    more: bool,
    over: bool,
}
impl Feed {
    fn say(&mut self, method: &str, mut params: Value) {
        params["_meta"] = json!({"io.modelcontextprotocol/subscriptionId":self.id});
        self.ready.push_back(json!({"jsonrpc":"2.0","method":format!("notifications/events/{method}"),"params":params}));
    }
    /// Look for events. Rights are checked each time: they can end while the stream is open.
    fn look(&mut self) -> Result<()> {
        let v = Viewer::from(&self.store, &self.headers)?;
        if !matches!(v, Viewer::Worker(_)) {
            return Err(DENIED);
        }
        let now = self.store.now_ms();
        let page = self.store.with_conn(|c| {
            v.access(c)?;
            self.filter.touch(c, v.id(), now)?;
            page(c, &v, &self.filter, self.seen, 100)
        })?;
        (self.seen, self.more) = (page.seen, page.more);
        for (seq, mut event) in page.events {
            event["cursor"] = json!(cursor(seq));
            self.say("event", event);
        }
        Ok(())
    }
    fn end(&mut self, e: Error) {
        // A busy database is no reason to drop a subscription.
        if e.0 == StatusCode::INTERNAL_SERVER_ERROR {
            return self.say("error", json!({"error":{"code":-32603,"message":e.1}}));
        }
        self.say("terminated", json!({"error":{"code":-32024,"message":"Forbidden","data":{"reason":"Access revoked"}}}));
        self.ready.push_back(json!({"jsonrpc":"2.0","id":self.id,"result":{"resultType":"complete","_meta":{"io.modelcontextprotocol/subscriptionId":self.id}}}));
        self.over = true;
    }
    async fn next(mut self) -> Option<(std::result::Result<Event, std::convert::Infallible>, Self)> {
        loop {
            if let Some(frame) = self.ready.pop_front() {
                self.sent = Instant::now();
                return Some((Ok(Event::default().data(frame.to_string())), self));
            }
            if self.over {
                return None;
            }
            if !std::mem::take(&mut self.more) {
                let left = self.heartbeat.saturating_sub(self.sent.elapsed());
                if matches!(tokio::time::timeout(left, self.changed.changed()).await, Ok(Err(_))) {
                    return None;
                }
            }
            if let Err(e) = self.look() {
                self.end(e);
            }
            if self.ready.is_empty() && self.sent.elapsed() >= self.heartbeat {
                self.say("heartbeat", json!({"cursor":cursor(self.seen)}));
            }
        }
    }
}

/// A stream for one subscription. Listen for changes before reading, so none falls in between.
pub(crate) fn stream_events(store: Arc<Store>, headers: HeaderMap, id: Value, params: &Value) -> std::result::Result<Response, Failure> {
    let changed = store.work_changed.subscribe();
    let (ask, filter) = ask(params)?;
    let v = Viewer::from(&store, &headers)?;
    let now = store.now_ms();
    let (seen, truncated) = store.with_conn(|c| {
        v.access(c)?;
        filter.touch(c, v.id(), now)?;
        position(c, &ask, now)
    })?;
    let heartbeat = ask.heartbeat_ms.unwrap_or(30_000).clamp(5_000, 60_000);
    let mut feed =
        Feed { store, headers, changed, id, filter, seen, heartbeat: Duration::from_millis(heartbeat), sent: Instant::now(), ready: VecDeque::new(), more: true, over: false };
    feed.say("active", json!({"cursor":cursor(seen),"truncated":truncated,"heartbeatMs":heartbeat}));
    let headers = [(axum::http::header::CACHE_CONTROL, "private, no-store"), (axum::http::HeaderName::from_static("x-accel-buffering"), "no")];
    Ok((headers, Sse::new(futures_util::stream::unfold(feed, Feed::next))).into_response())
}

/// Who gets told when a task ends for everyone.
pub(super) fn all(w: &Work) -> HashSet<&str> {
    std::iter::once(w.worker.as_str()).chain(w.mates.iter().filter(|m| m.status != "approved").map(|m| m.id.as_str())).collect()
}
