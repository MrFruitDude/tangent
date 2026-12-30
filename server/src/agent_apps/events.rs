//! Agent session events: a background task follows the op log and, for each new session and
//! each person's prompt, POSTs an `AgentSessionEvent` (`created` / `prompted`) to the agent
//! app's webhook URL, signed with the app's webhook secret like every webhook.
//! Calls go through `outbound.rs` (address guard, pinned client, retries).

use super::{AGENT_ACTIVITIES, AGENT_SESSIONS, guidance_for};
use crate::Store;
use crate::store::{Op, read_row};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value as Json, json};
use std::sync::Arc;
use std::time::Duration;

/// Where the dispatcher resumes (`compat_meta`).
const SEQ_KEY: &str = "agent_event_seq";

fn s<'a>(row: &'a Json, k: &str) -> Option<&'a str> {
    row.get(k).and_then(Json::as_str)
}

fn user_json(c: &Connection, id: Option<&str>) -> Json {
    match id.and_then(|i| read_row(c, &crate::schema::USERS, i).ok().flatten()) {
        Some(u) => json!({ "id": u["id"], "name": u["name"], "email": u["email"], "url": Json::Null }),
        None => Json::Null,
    }
}

fn comment_json(c: &Connection, id: Option<&str>) -> Json {
    match id.and_then(|i| read_row(c, &crate::schema::COMMENTS, i).ok().flatten()) {
        Some(cm) => json!({ "id": cm["id"], "body": cm["body"], "userId": cm["user_id"], "issueId": cm["issue_id"] }),
        None => Json::Null,
    }
}

fn identifier(c: &Connection, issue: &Json) -> String {
    crate::lookup::identifier(c, issue)
}

/// The session as `AgentSessionWebhookPayload`.
pub fn session_payload(c: &Connection, public_url: &str, row: &Json) -> Json {
    let issue = s(row, "issue_id").and_then(|i| read_row(c, &crate::schema::ISSUES, i).ok().flatten());
    let org = crate::compat::db::organization_id(c).unwrap_or_default();
    let issue_json = issue.as_ref().map(|i| {
        let ident = identifier(c, i);
        let team = s(i, "team_id").and_then(|t| read_row(c, &crate::schema::TEAMS, t).ok().flatten());
        json!({
            "id": i["id"], "identifier": ident, "title": i["title"], "description": i["description"],
            "url": format!("{public_url}/issue/{ident}"),
            "teamId": i["team_id"],
            "team": team.map(|t| json!({ "id": t["id"], "key": t["key"], "name": t["name"] })),
        })
    });
    json!({
        "id": row["id"],
        "appUserId": row["app_user_id"],
        "organizationId": org,
        "issueId": row["issue_id"],
        "issue": issue_json,
        "commentId": row["comment_id"],
        "comment": comment_json(c, s(row, "comment_id")),
        "sourceCommentId": row["source_comment_id"],
        "creatorId": row["creator_id"],
        "creator": user_json(c, s(row, "creator_id")),
        "status": row["status"],
        "summary": row["summary"],
        "createdAt": row["created_at"],
        "updatedAt": row["updated_at"],
        "endedAt": row["ended_at"],
        "archivedAt": Json::Null,
        "url": issue.as_ref().map(|i| format!("{public_url}/issue/{}#agent-session-{}", identifier(c, i), s(row, "id").unwrap_or_default())),
    })
}

/// The activity as `AgentActivityWebhookPayload`.
pub fn activity_payload(c: &Connection, row: &Json) -> Json {
    let mut content = json!({ "type": row["type"] });
    for (k, col) in [("body", "body"), ("action", "action"), ("parameter", "parameter"), ("result", "result"), ("reasonCode", "reason_code")] {
        if !row[col].is_null() {
            content[k] = row[col].clone();
        }
    }
    json!({
        "id": row["id"],
        "agentSessionId": row["session_id"],
        "content": content,
        "signal": row["signal"],
        "signalMetadata": row["signal_metadata"],
        "sourceCommentId": row["source_comment_id"],
        "userId": row["user_id"],
        "user": user_json(c, s(row, "user_id")),
        "createdAt": row["created_at"],
        "updatedAt": row["updated_at"],
        "archivedAt": Json::Null,
    })
}

/// The context an agent gets when a session starts: the issue, the thread so far and the
/// guidance, as Markdown.
fn prompt_context(c: &Connection, session: &Json, guidance: &[Json]) -> String {
    let mut out = String::new();
    if let Some(issue) = s(session, "issue_id").and_then(|i| read_row(c, &crate::schema::ISSUES, i).ok().flatten()) {
        out.push_str(&format!("<issue identifier=\"{}\">\n<title>{}</title>\n", identifier(c, &issue), s(&issue, "title").unwrap_or("")));
        if let Some(d) = s(&issue, "description").filter(|d| !d.trim().is_empty()) {
            out.push_str(&format!("<description>{d}</description>\n"));
        }
        out.push_str("</issue>\n");
    }
    if let Some(root) = s(session, "comment_id") {
        let thread: Vec<(String, String)> = c
            .prepare("SELECT COALESCE(u.name, ''), c.body FROM comments c LEFT JOIN users u ON u.id = c.user_id WHERE c.id = ?1 OR c.parent_id = ?1 ORDER BY c.created_at")
            .and_then(|mut st| st.query_map([root], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .unwrap_or_default();
        if !thread.is_empty() {
            out.push_str("<thread>\n");
            for (who, body) in thread {
                out.push_str(&format!("<comment author=\"{who}\">{body}</comment>\n"));
            }
            out.push_str("</thread>\n");
        }
    }
    // The AGENTS.md of the issue's initiatives and project, as far as this agent may see them.
    if let (Some(issue), Some(me)) = (s(session, "issue_id"), s(session, "app_user_id"))
        && let Ok(access) = crate::access::Access::for_user(c, me)
        && let Ok(Some(i)) = crate::agent_instructions::of_issue(c, &access, issue)
    {
        out.push_str(&format!("<agent-instructions>\n{}\n</agent-instructions>\n", crate::agent_instructions::text(&i)));
    }
    for g in guidance {
        let kind = g["origin"]["type"].as_str().unwrap_or("organization");
        out.push_str(&format!("<guidance origin=\"{kind}\">{}</guidance>\n", g["body"].as_str().unwrap_or("")));
    }
    out
}

/// The event for one op, and the app it goes to: (client id, payload).
fn event(c: &Connection, public_url: &str, op: &Op) -> Option<(String, Json)> {
    let data = op.data.as_ref()?;
    let (session, activity, action) = match op.entity.as_str() {
        "agent_sessions" => {
            // Only a session's first op: later ones are status changes.
            let first: Option<i64> = c.query_row("SELECT MIN(seq) FROM ops WHERE entity = 'agent_sessions' AND entity_id = ?1", [&op.id], |r| r.get(0)).ok().flatten();
            // A session the app started itself (`agentSessionCreateOn…`) needs no event.
            if first != Some(op.seq) || s(data, "source") == Some("api") {
                return None;
            }
            (data.clone(), None, "created")
        }
        "agent_activities" if s(data, "type") == Some("prompt") => {
            let first: Option<i64> = c.query_row("SELECT MIN(seq) FROM ops WHERE entity = 'agent_activities' AND entity_id = ?1", [&op.id], |r| r.get(0)).ok().flatten();
            if first != Some(op.seq) {
                return None;
            }
            let session = read_row(c, &AGENT_SESSIONS, s(data, "session_id")?).ok().flatten()?;
            (session, Some(data.clone()), "prompted")
        }
        _ => return None,
    };
    let app_user = s(&session, "app_user_id")?;
    // An agent that can no longer work on the session (uninstalled, or its reach narrowed since
    // the op was written) hears nothing more about it.
    let current = read_row(c, &AGENT_SESSIONS, s(&session, "id")?).ok().flatten()?;
    if s(&current, "status") == Some("stale") {
        return None;
    }
    let agent = super::agent(c, app_user).ok().flatten()?;
    if !super::reaches(c, &agent, s(&current, "team_id").unwrap_or_default()).unwrap_or(false) {
        return None;
    }
    let client: String = c.query_row("SELECT client_id FROM oauth_apps WHERE actor_user_id = ?1", [app_user], |r| r.get(0)).optional().ok().flatten()?;
    let guidance = guidance_for(c, s(&session, "team_id"));
    let mut payload = json!({
        "type": "AgentSessionEvent",
        "action": action,
        "createdAt": crate::time::format_ts(crate::compat::db::now_ms()),
        "organizationId": crate::compat::db::organization_id(c).unwrap_or_default(),
        "oauthClientId": client,
        "appUserId": app_user,
        "agentSession": session_payload(c, public_url, &session),
        "guidance": guidance,
    });
    match activity {
        Some(a) => payload["agentActivity"] = activity_payload(c, &a),
        None => {
            payload["promptContext"] = json!(prompt_context(c, &session, &guidance));
            // A session started in a reply: the thread's earlier comments.
            if let (Some(root), Some(src)) = (s(&session, "comment_id"), s(&session, "source_comment_id"))
                && root != src
            {
                let prev: Vec<Json> = c
                    .prepare("SELECT id, body, user_id, issue_id FROM comments WHERE (id = ?1 OR parent_id = ?1) AND id != ?2 ORDER BY created_at")
                    .and_then(|mut st| st.query_map([root, src], |r| Ok(json!({ "id": r.get::<_, String>(0)?, "body": r.get::<_, String>(1)?, "userId": r.get::<_, Option<String>>(2)?, "issueId": r.get::<_, Option<String>>(3)? })))?.collect())
                    .unwrap_or_default();
                payload["previousComments"] = json!(prev);
            }
        }
    }
    Some((client, payload))
}

/// POST one event to the app, signed and retried (`outbound::send`).
async fn deliver(store: Arc<Store>, client: String, payload: Json, retries: Vec<Duration>, timeout: Duration) {
    let hook: Option<(Option<String>, Option<String>)> = store
        .with_conn(|c| c.query_row("SELECT webhook_url, webhook_secret FROM oauth_apps WHERE client_id = ?1", [&client], |r| Ok((r.get(0)?, r.get(1)?))).optional())
        .ok()
        .flatten();
    let Some((Some(url), Some(secret))) = hook else { return };
    if url.is_empty() {
        return;
    }
    let (host, addr) = match crate::outbound::guard(&store, &url).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(app = %client, "agent event not sent: {e}");
            return;
        }
    };
    let http = crate::outbound::pinned_client(&host, addr, timeout);
    let delivery = uuid::Uuid::new_v4().to_string();
    let result = crate::outbound::send(&store, None, &retries, || {
        let mut p = payload.clone();
        let ts = crate::compat::db::now_ms();
        p["webhookTimestamp"] = json!(ts);
        p["webhookId"] = json!(format!("agent-{client}"));
        let body = serde_json::to_vec(&p).unwrap_or_default();
        http.post(&url)
            .header("Content-Type", "application/json; charset=utf-8")
            .header("User-Agent", "Tangent-Webhook/1")
            .header("Linear-Delivery", &delivery)
            .header("Linear-Event", "AgentSessionEvent")
            .header("Linear-Timestamp", ts.to_string())
            .header("Linear-Signature", crate::compat::webhooks::sign(&secret, &body))
            .body(body)
    })
    .await;
    if let Err(e) = result {
        tracing::warn!(app = %client, "agent event delivery failed: {}", e.status_only());
    }
}

/// Start the dispatcher. It resumes where it stopped; on first start it begins at the end of
/// the op log.
pub fn spawn(store: Arc<Store>, config: Arc<crate::compat::Config>) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    let saved = store.with_conn(|c| crate::compat::db::meta_get(c, SEQ_KEY)).ok().flatten().and_then(|s| s.parse::<i64>().ok());
    let mut last = match saved {
        Some(s) => s,
        None => store.with_conn(|c| c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0))).unwrap_or(0),
    };
    tokio::spawn(async move {
        loop {
            loop {
                let Ok(batch) = store.ops_since(last, 500) else { break };
                let Some(end) = batch.last().map(|o| o.seq) else { break };
                for op in batch.iter().filter(|o| o.entity == AGENT_SESSIONS.name || o.entity == AGENT_ACTIVITIES.name) {
                    if let Some((client, payload)) = store.with_conn(|c| event(c, &config.public_url, op)) {
                        tokio::spawn(deliver(store.clone(), client, payload, config.webhook_retries.clone(), config.webhook_timeout));
                    }
                }
                last = end;
                let _ = store.with_conn(|c| crate::compat::db::meta_set(c, SEQ_KEY, &last.to_string()));
            }
            match rx.recv().await {
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    })
}
