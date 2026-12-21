//! Real-time subscriptions (API-38): Linear's `Subscription` type over a WebSocket at
//! `/graphql`, speaking `graphql-transport-ws` (or the older `graphql-ws`).
//!
//! - The socket authenticates with the same credentials as HTTP: an `Authorization` header on
//!   the upgrade, or `Authorization`/`authorization` in the `connection_init` payload.
//! - Events come from the store's change feed, so they include changes from the apps, the
//!   native API, webhooks and integrations, not only from this API.
//! - Every event is checked against the caller's access as it is when the event arrives: a
//!   person removed from a private team stops getting its events at once, and fields nested in
//!   an event resolve with that same access.
//! - `issueCreated` and `issueUpdated` take Linear's `IssueSubscriptionFilter`.
//! - A `…Deleted` event carries the record as it was before it was deleted.
//! - Subscriptions for things Tangent does not have (documents, initiatives, drafts, …) fail at
//!   once with a "feature not accessible" error rather than staying silent.

use super::model::{Kind, Obj};
use super::resolve::object;
use super::{CompatState, Env, authenticate, forbidden, invalid, unsupported};
use crate::store::Op;
use async_graphql::Result;
use async_graphql::dynamic::{FieldValue, ResolverContext, SubscriptionFieldFuture};
use async_graphql::http::{ClientMessage, WebSocket as GqlWebSocket, WebSocketProtocols as Protocols, WsMessage};
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Map, Value as Json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast::error::RecvError;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Event {
    Created,
    Updated,
    Archived,
    Unarchived,
    Deleted,
}

/// `issueCreated` → (Issue, Created). `None` for subscriptions Tangent has no records for.
fn parse(name: &str) -> Option<(Kind, Event)> {
    let events = [("Unarchived", Event::Unarchived), ("Archived", Event::Archived), ("Created", Event::Created), ("Updated", Event::Updated), ("Deleted", Event::Deleted)];
    let (prefix, event) = events.iter().find_map(|(suffix, e)| name.strip_suffix(suffix).map(|p| (p, *e)))?;
    let kind = match prefix {
        "comment" => Kind::Comment,
        "cycle" => Kind::Cycle,
        "favorite" => Kind::Favorite,
        "issue" => Kind::Issue,
        "issueLabel" => Kind::Label,
        "issueRelation" => Kind::Relation,
        "notification" => Kind::Notification,
        "project" => Kind::Project,
        "projectLabel" => Kind::ProjectLabel,
        "team" => Kind::Team,
        "teamMembership" => Kind::Membership,
        "user" => Kind::User,
        "workflowState" => Kind::State,
        _ => return None,
    };
    // Archive events only exist for records that Tangent archives.
    if matches!(event, Event::Archived | Event::Unarchived) && kind.archive_columns().is_empty() {
        return None;
    }
    Some((kind, event))
}

/// `IssueSubscriptionFilter` keys and the issue columns they compare.
const ISSUE_FILTER: &[(&str, &str)] = &[("assigneeId", "assignee_id"), ("parentId", "parent_id"), ("projectId", "project_id"), ("stateId", "state_id"), ("teamId", "team_id")];

fn check_filter(filter: &Json) -> Result<()> {
    let Some(obj) = filter.as_object() else { return Err(invalid("`filter` must be an object")) };
    for (k, v) in obj {
        if !ISSUE_FILTER.iter().any(|(key, _)| key == k) {
            return Err(invalid(format!("unknown filter field `{k}`")));
        }
        if !v.is_object() && !v.is_null() {
            return Err(invalid(format!("`{k}` must be a comparator such as {{ eq: \"…\" }}")));
        }
    }
    Ok(())
}

fn filter_matches(filter: &Json, row: &Json, now: i64) -> Result<bool> {
    for (key, column) in ISSUE_FILTER {
        let Some(cmp) = filter.get(*key).filter(|c| c.is_object()) else { continue };
        let value = super::filter::Val::Str(row[*column].as_str().map(str::to_string));
        if !super::filter::compare_at(cmp, &value, key, now)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// One live subscription: the caller, what it listens for, and events not yet handed out.
struct Feed {
    env: Arc<Env>,
    kind: Kind,
    event: Event,
    filter: Option<Json>,
    rx: tokio::sync::broadcast::Receiver<Arc<Vec<Op>>>,
    last: i64,
    queue: VecDeque<Obj>,
    done: bool,
}

impl Feed {
    /// Which event an op is, judged by the row before it (the op log) and after it.
    fn classify(&self, op: &Op) -> Option<(Event, Json)> {
        let prev = super::webhooks::previous(&self.env.store, op);
        match (&op.data, prev) {
            (None, Some(p)) => Some((Event::Deleted, p)),
            (None, None) => None,
            (Some(d), None) => Some((Event::Created, d.clone())),
            (Some(d), Some(p)) => {
                if !self.kind.archive_columns().is_empty() {
                    // An issue in the trash counts as archived (Linear's `trashed` issues are).
                    let gone = |r: &Json| self.kind.is_archived(r) || (self.kind == Kind::Issue && r["trashed_at"].is_string());
                    match (gone(&p), gone(d)) {
                        (false, true) => return Some((Event::Archived, d.clone())),
                        (true, false) => return Some((Event::Unarchived, d.clone())),
                        // Changes to a trashed issue are not news.
                        (true, true) if self.kind == Kind::Issue && d["trashed_at"].is_string() => return None,
                        _ => {}
                    }
                }
                Some((Event::Updated, d.clone()))
            }
        }
    }

    fn take(&mut self, ops: &[Op]) -> Result<()> {
        let table = self.kind.entity().map(|e| e.name).unwrap_or_default();
        for op in ops {
            if op.seq <= self.last {
                continue;
            }
            self.last = op.seq;
            if op.entity != table || !self.env.access.sees_op(op) {
                continue;
            }
            let Some((event, row)) = self.classify(op) else { continue };
            if event != self.event {
                continue;
            }
            // A live row must still be visible to the caller; a deleted one was checked through
            // its op's audience and scope above. A record deleted since this event (a burst of
            // writes the feed has not caught up with) still had the event: it is described as
            // the op wrote it, so a quick create-then-delete does not lose its `…Created`.
            let row = if event == Event::Deleted {
                Some(self.env.access.redact(table, row))
            } else {
                match self.env.row(self.kind, &op.id)? {
                    Some(current) => Some(current),
                    None if !self.exists(&op.id)? => Some(row),
                    None => None,
                }
            };
            let Some(row) = row else { continue };
            if let Some(f) = &self.filter
                && !filter_matches(f, &row, self.env.store.now_ms())?
            {
                continue;
            }
            self.queue.push_back(Obj::Row(self.kind, row));
        }
        Ok(())
    }

    /// Whether the record is still stored, visible to this caller or not.
    fn exists(&self, id: &str) -> Result<bool> {
        let Some(entity) = self.kind.entity() else { return Ok(true) };
        Ok(self.env.db(|c| crate::store::read_row(c, entity, id))?.is_some())
    }

    /// Recheck the caller before each batch, as `/api/sync` does.
    fn refresh(&mut self) -> Result<()> {
        let user = self.env.caller.user_id.clone();
        if !self.env.store.is_active(&user) {
            return Err(forbidden("your account is no longer active"));
        }
        let access = self.env.caller.access(&self.env.store).map_err(super::internal)?;
        if access != self.env.access {
            // Events already handed out keep the `Env` they were resolved with.
            self.env = Arc::new(Env { store: self.env.store.clone(), config: self.env.config.clone(), caller: self.env.caller.clone(), access, file_url_ttl: self.env.file_url_ttl, cache: super::RequestCache::off() });
        }
        Ok(())
    }

    async fn next(&mut self) -> Option<Result<Obj>> {
        loop {
            if let Some(o) = self.queue.pop_front() {
                return Some(Ok(o));
            }
            if self.done {
                return None;
            }
            let batch = match self.rx.recv().await {
                Ok(ops) => ops.to_vec(),
                // Fell behind the channel: catch up from the op log.
                Err(RecvError::Lagged(_)) => match self.env.store.ops_for(self.last, 5000, &self.env.caller.user_id) {
                    Ok(ops) => ops,
                    Err(e) => return Some(Err(super::internal(e))),
                },
                Err(RecvError::Closed) => return None,
            };
            if let Err(e) = self.refresh().and_then(|_| self.take(&batch)) {
                self.done = true;
                return Some(Err(e));
            }
        }
    }
}

/// The resolver for every `Subscription` field.
pub fn resolve<'a>(ctx: ResolverContext<'a>, name: &'static str, iface: bool) -> SubscriptionFieldFuture<'a> {
    SubscriptionFieldFuture::new(async move {
        let env = ctx.data::<Env>().map_err(|_| forbidden("Authentication required: send your API key in `connection_init`"))?;
        let Some((kind, event)) = parse(name) else {
            return Err(unsupported(format!("Tangent does not offer `{name}`: it has no such records (see docs/integrations/linear-compat.md)")));
        };
        if !env.caller.has("read") {
            return Err(forbidden("this token cannot read"));
        }
        let args: Map<String, Json> = super::resolve::args(&ctx);
        let filter = args.get("filter").cloned();
        if let Some(f) = &filter {
            check_filter(f)?;
        }
        let rx = env.store.events.subscribe();
        let last = env.store.with_conn(|c| c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get::<_, i64>(0))).map_err(super::internal)?;
        let feed = Feed {
            env: Arc::new(Env { store: env.store.clone(), config: env.config.clone(), caller: env.caller.clone(), access: env.access.clone(), file_url_ttl: env.file_url_ttl, cache: super::RequestCache::off() }),
            kind,
            event,
            filter,
            rx,
            last,
            queue: VecDeque::new(),
            done: false,
        };
        let stream = futures_util::stream::unfold(feed, move |mut feed| async move {
            let item = feed.next().await?;
            let env = feed.env.clone();
            Some((item.map(|obj| -> FieldValue<'static> { object(obj, iface, Some(&env)) }), feed))
        });
        Ok(stream)
    })
}

// ---- transport --------------------------------------------------------------------------

/// `GET /graphql` with a WebSocket upgrade.
pub async fn upgrade(State(st): State<CompatState>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let protocol = headers
        .get(axum::http::header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').find_map(|p| p.trim().parse::<Protocols>().ok()))
        .unwrap_or(Protocols::GraphQLWS);
    let caller = authenticate(&st.store, &headers);
    ws.protocols(["graphql-transport-ws", "graphql-ws"]).on_upgrade(move |socket| serve(st, socket, protocol, caller))
}

fn init_caller(st: &CompatState, payload: Option<&Json>) -> Option<super::Caller> {
    let p = payload?.as_object()?;
    let raw = p.get("Authorization").or_else(|| p.get("authorization")).and_then(Json::as_str)?;
    let mut headers = HeaderMap::new();
    headers.insert(axum::http::header::AUTHORIZATION, raw.parse().ok()?);
    authenticate(&st.store, &headers)
}

async fn serve(st: CompatState, socket: WebSocket, protocol: Protocols, header_caller: Option<super::Caller>) {
    let (mut tx, rx) = socket.split();
    let caller: Arc<Mutex<Option<super::Caller>>> = Arc::new(Mutex::new(header_caller));
    let (st2, slot) = (st.clone(), caller.clone());
    // Read client messages ourselves: `connection_init` sets the caller, and every `subscribe`
    // gets an `Env` built with the caller's access as it is now.
    let incoming = rx
        .take_while(|m| futures_util::future::ready(!matches!(m, Ok(Message::Close(_)) | Err(_))))
        .filter_map(|m| futures_util::future::ready(match m {
            Ok(Message::Text(t)) => Some(t.as_bytes().to_vec()),
            Ok(Message::Binary(b)) => Some(b.to_vec()),
            _ => None,
        }))
        .map(move |bytes| {
            let msg = ClientMessage::from_bytes(bytes)?;
            Ok(match msg {
                ClientMessage::ConnectionInit { payload } => {
                    let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
                    if slot.is_none() {
                        *slot = init_caller(&st2, payload.as_ref());
                    }
                    ClientMessage::ConnectionInit { payload }
                }
                ClientMessage::Start { id, payload } => {
                    let who = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let payload = match who.and_then(|c| c.access(&st2.store).ok().map(|a| (c, a))) {
                        Some((caller, access)) => payload.data(Env { store: st2.store.clone(), config: st2.config.clone(), caller, access, file_url_ttl: None, cache: super::RequestCache::off() }),
                        None => payload,
                    };
                    ClientMessage::Start { id, payload }
                }
                other => other,
            })
        });
    let authed = caller.clone();
    let mut out = GqlWebSocket::from_message_stream(super::schema::SCHEMA.clone(), incoming, protocol)
        .on_connection_init(move |_| async move {
            if authed.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                Ok(async_graphql::Data::default())
            } else {
                Err(async_graphql::Error::new("Authentication required: send your API key as `Authorization` in the connection_init payload"))
            }
        })
        .keepalive_timeout(std::time::Duration::from_secs(60));
    while let Some(msg) = out.next().await {
        let sent = match msg {
            WsMessage::Text(text) => tx.send(Message::Text(text.into())).await,
            WsMessage::Close(code, reason) => {
                let _ = tx.send(Message::Close(Some(axum::extract::ws::CloseFrame { code, reason: reason.into() }))).await;
                return;
            }
        };
        if sent.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_map_to_records_and_events() {
        assert_eq!(parse("issueCreated"), Some((Kind::Issue, Event::Created)));
        assert_eq!(parse("issueUnarchived"), Some((Kind::Issue, Event::Unarchived)));
        assert_eq!(parse("issueLabelDeleted"), Some((Kind::Label, Event::Deleted)));
        assert_eq!(parse("teamMembershipCreated"), Some((Kind::Membership, Event::Created)));
        assert_eq!(parse("documentCreated"), None);
        assert_eq!(parse("commentArchived"), None, "Tangent does not archive comments");
    }
}
