//! Meeting-note adapters for the inbound endpoint: `POST /api/inbound/<token>/fireflies`,
//! `/readai` and `/circleback`. A note-taker's own webhook (no OAuth app on the vendor's side)
//! turns a finished meeting's action items into issues in the address's team.
//!
//! All three share one path, [`file_action_items`]: each open action item becomes one issue
//! filed by the Inbound user through `inbound::file_issue` (so address presets, triage, sync and
//! webhooks behave as for every inbound delivery), with
//!
//! - the item as the title and its detail, owner, meeting and summary in the description;
//! - the owner as assignee when their email belongs to a member of the team;
//! - a link attachment to the meeting's transcript or report, the evidence the item came from;
//! - `(vendor, "<meeting id>#<item>")` remembered, so a retried or repeated delivery files
//!   nothing twice (Circleback retries up to nine times; Fireflies resends on reprocessing).
//!
//! Vendors, from their public webhook docs:
//!
//! - **Circleback** (circleback.ai/docs/webhook-integration): the whole meeting in the body
//!   (`id`, `name`, `createdAt`, `attendees`, `notes`, `actionItems[{id, title, description,
//!   assignee{name, email}, status}]`, `transcript[{speaker, text, timestamp}]`), signed with
//!   `X-Signature`, hex HMAC-SHA256 of the raw body. Items already `DONE` are skipped.
//! - **Read AI** (support.read.ai, "Getting Started with Webhooks"): `session_id`, `trigger`
//!   (`meeting_end`; `meeting_start` carries no notes and is skipped), `title`, `start_time`,
//!   `participants[{name, email}]`, `summary`, `action_items`, `report_url`, signed with
//!   `X-Read-Signature`.
//! - **Fireflies** (docs.fireflies.ai, webhooks V1 and V2): the body names only the meeting
//!   (`meetingId` / `meeting_id`, `eventType` / `event`), signed with `X-Hub-Signature`
//!   (`sha256=<hex>`). Tangent then reads the transcript through Fireflies' GraphQL API
//!   (`transcript(id) { title date transcript_url meeting_attendees summary { action_items
//!   overview } }`) with the workspace's Fireflies API key, saved as a workspace connection
//!   (`POST /api/integrations/connections {"provider": "fireflies", "credentials": {"api_key"}}`).
//!   That call goes through the outbound guard with a pinned client; a failure is reported by
//!   its status only. Because a delivery spends the workspace's key, a Fireflies address must
//!   have a signing secret: unsigned deliveries are refused even when the address has none.

use crate::adapters::check_signature;
use crate::compat::CompatState;
use crate::inbound::{self, Delivery, Target};
use crate::store::Store;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value as Json, json};
use std::time::Duration;

/// The adapter names this module answers.
pub const NAMES: &[&str] = &["fireflies", "readai", "circleback"];
pub const FIREFLIES_PROVIDER: &str = "fireflies";
pub const FIREFLIES_API: &str = "https://api.fireflies.ai";
/// Adapters whose delivery only names a meeting, which Tangent then reads from the vendor with
/// the workspace's API key: these addresses must have a signing secret.
pub const FETCHES_WITH_WORKSPACE_KEY: &[&str] = &["fireflies"];

type Err = (StatusCode, String);

/// One action item from a meeting.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActionItem {
    /// Stable within the meeting (the vendor's id, else its position).
    pub id: String,
    pub text: String,
    pub detail: Option<String>,
    pub owner_name: Option<String>,
    pub owner_email: Option<String>,
    /// Seconds into the meeting, when the vendor says.
    pub at: Option<i64>,
    pub done: bool,
}

/// A finished meeting as the vendors describe it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Meeting {
    /// The vendor's display name (`Circleback`).
    pub vendor: String,
    /// The `inbound_sources` source (`circleback`).
    pub source: String,
    pub id: String,
    pub title: String,
    /// The transcript or report page.
    pub link: Option<String>,
    pub date: Option<String>,
    pub summary: Option<String>,
    /// `(name, email)`.
    pub attendees: Vec<(Option<String>, Option<String>)>,
    pub items: Vec<ActionItem>,
}

fn text(v: &Json, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| v.get(*k).and_then(Json::as_str)).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn clock(secs: i64) -> String {
    crate::gong::clock(secs)
}

/// The issue description for one action item.
fn description(m: &Meeting, item: &ActionItem) -> String {
    let mut out = String::new();
    if let Some(d) = item.detail.as_deref().filter(|d| !d.trim().is_empty() && d.trim() != item.text.trim()) {
        out.push_str(&format!("{}\n\n", d.trim()));
    }
    if let Some(owner) = item.owner_name.as_deref().or(item.owner_email.as_deref()) {
        out.push_str(&format!("**Owner:** {owner}\n\n"));
    }
    let meeting = match &m.link {
        Some(l) => format!("[{}]({l})", m.title),
        None => m.title.clone(),
    };
    let when = m.date.as_deref().and_then(|d| d.get(..10)).map(|d| format!(" on {d}")).unwrap_or_default();
    let at = item.at.map(|s| format!(", at {}", clock(s))).unwrap_or_default();
    out.push_str(&format!("Action item from the meeting {meeting}{when}{at}, sent by {}.", m.vendor));
    if let Some(s) = m.summary.as_deref().filter(|s| !s.trim().is_empty()) {
        let short: String = s.trim().chars().take(800).collect();
        out.push_str(&format!("\n\n**Meeting summary**\n\n{short}{}", if s.trim().chars().count() > 800 { "…" } else { "" }));
    }
    if !m.attendees.is_empty() {
        let names: Vec<String> = m.attendees.iter().filter_map(|(n, e)| n.clone().or(e.clone())).collect();
        if !names.is_empty() {
            out.push_str(&format!("\n\nAttendees: {}", names.join(", ")));
        }
    }
    out
}

/// File each open action item of `m` as an issue (the shared path). Answers
/// `{meeting, filed: [{id, identifier, url}], duplicates, skipped}`.
pub fn file_action_items(store: &Store, public_url: &str, target: &Target, m: &Meeting) -> Result<(StatusCode, Json), Err> {
    if m.id.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "the delivery names no meeting".into()));
    }
    let (mut filed, mut duplicates, mut skipped) = (vec![], 0, 0);
    for item in &m.items {
        if item.done || item.text.trim().is_empty() {
            skipped += 1;
            continue;
        }
        let mut input = Map::new();
        input.insert("title".into(), json!(item.text.trim().chars().take(250).collect::<String>()));
        input.insert("description".into(), json!(description(m, item)));
        if let Some(e) = &item.owner_email {
            input.insert("assignee".into(), json!(e));
        }
        let links = m.link.iter().map(|l| (format!("{} transcript: {}", m.vendor, m.title), l.clone())).collect();
        let delivery = Delivery { source: Some((m.source.clone(), format!("{}#{}", m.id, item.id))), links, ..Default::default() };
        let (status, body) = inbound::file_issue(store, public_url, target, &input, delivery)?;
        if status == StatusCode::CREATED {
            filed.push(json!({ "id": body["id"], "identifier": body["identifier"], "url": body["url"], "ignored": body["ignored"] }));
        } else {
            duplicates += 1;
        }
    }
    let status = if filed.is_empty() { StatusCode::OK } else { StatusCode::CREATED };
    Ok((status, json!({ "meeting": m.id, "filed": filed, "duplicates": duplicates, "skipped": skipped })))
}

// ---- vendors -----------------------------------------------------------------------------------

/// Circleback's meeting webhook.
pub fn circleback(v: &Json) -> Result<Meeting, Err> {
    let id = v["id"].as_i64().map(|n| n.to_string()).or_else(|| text(v, &["id"])).ok_or_else(|| crate::adapters::bad("a Circleback meeting needs an `id`"))?;
    let items = v["actionItems"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(n, a)| ActionItem {
            id: a["id"].as_i64().map(|i| i.to_string()).or_else(|| text(a, &["id"])).unwrap_or_else(|| (n + 1).to_string()),
            text: text(a, &["title"]).unwrap_or_default(),
            detail: text(a, &["description"]),
            owner_name: text(&a["assignee"], &["name"]),
            owner_email: text(&a["assignee"], &["email"]),
            at: None,
            done: a["status"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("done")),
        })
        .collect();
    Ok(Meeting {
        vendor: "Circleback".into(),
        source: "circleback".into(),
        title: text(v, &["name"]).unwrap_or_else(|| "Meeting".into()),
        link: Some(format!("https://circleback.ai/meetings/{id}")),
        date: text(v, &["createdAt"]),
        summary: text(v, &["notes"]),
        attendees: v["attendees"].as_array().into_iter().flatten().map(|a| (text(a, &["name"]), text(a, &["email"]))).collect(),
        items,
        id,
    })
}

/// Read AI's meeting webhook. `Ok(None)` for a trigger without notes (`meeting_start`).
pub fn readai(v: &Json) -> Result<Option<Meeting>, Err> {
    if v["trigger"].as_str().is_some_and(|t| t != "meeting_end") {
        return Ok(None);
    }
    let id = text(v, &["session_id"]).ok_or_else(|| crate::adapters::bad("a Read AI delivery needs a `session_id`"))?;
    let items = v["action_items"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(n, a)| ActionItem {
            id: text(a, &["id"]).unwrap_or_else(|| (n + 1).to_string()),
            text: a.as_str().map(str::to_string).or_else(|| text(a, &["text", "title", "description"])).unwrap_or_default(),
            owner_name: text(a, &["owner", "assignee"]),
            owner_email: text(a, &["owner_email", "assignee_email"]),
            ..Default::default()
        })
        .collect();
    let summary = v["summary"].as_str().map(str::to_string).or_else(|| text(&v["summary"], &["text", "summary"]));
    Ok(Some(Meeting {
        vendor: "Read AI".into(),
        source: "readai".into(),
        title: text(v, &["title"]).unwrap_or_else(|| "Meeting".into()),
        link: text(v, &["report_url"]),
        date: text(v, &["start_time"]),
        summary,
        attendees: v["participants"].as_array().into_iter().flatten().map(|a| (text(a, &["name"]), text(a, &["email"]))).collect(),
        items,
        id,
    }))
}

/// Fireflies' `summary.action_items`: Markdown text with `**Owner**` lines followed by that
/// owner's items, each optionally ending in a `(mm:ss)` timestamp; or a list of strings.
pub fn fireflies_items(v: &Json, attendees: &[(Option<String>, Option<String>)]) -> Vec<ActionItem> {
    let lines: Vec<String> = match v {
        Json::String(s) => s.lines().map(str::to_string).collect(),
        Json::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
        _ => vec![],
    };
    let mut owner: Option<String> = None;
    let mut out = vec![];
    for raw in lines {
        let line = raw.trim().trim_start_matches(['-', '*', '•']).trim();
        let raw_t = raw.trim();
        if raw_t.starts_with("**") && raw_t.ends_with("**") && raw_t.len() > 4 {
            owner = Some(raw_t.trim_matches('*').trim().to_string());
            continue;
        }
        if line.is_empty() {
            continue;
        }
        let (text, at) = match line.rfind('(') {
            Some(i) if line.ends_with(')') && line[i + 1..line.len() - 1].split(':').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) => {
                (line[..i].trim().to_string(), Some(crate::gong::parse_at(&json!(&line[i + 1..line.len() - 1]))))
            }
            _ => (line.to_string(), None),
        };
        let email = owner.as_deref().and_then(|o| attendees.iter().find(|(n, _)| n.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(o) || n.to_lowercase().starts_with(&o.to_lowercase()))).and_then(|(_, e)| e.clone()));
        out.push(ActionItem { id: item_key(owner.as_deref(), &text), text, owner_name: owner.clone(), owner_email: email, at, ..Default::default() });
    }
    out
}

/// A stable id for an action item that has none of its own (Fireflies' Markdown list): a hash
/// of its owner and text, ignoring case, spacing and the timestamp. Reprocessing a meeting that
/// adds, removes or reorders items then neither skips an item (a new item taking an old one's
/// position) nor files one again (an old item moving to a new position). The meeting id is the
/// key's prefix (`<meeting>#<item>`, `file_action_items`).
pub fn item_key(owner: Option<&str>, text: &str) -> String {
    use sha2::{Digest, Sha256};
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let digest = Sha256::digest(format!("{}\n{}", norm(owner.unwrap_or_default()), norm(text)).as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// A Fireflies transcript (the GraphQL `transcript` object) as a meeting.
pub fn fireflies(t: &Json, id: &str) -> Meeting {
    let attendees: Vec<(Option<String>, Option<String>)> = t["meeting_attendees"].as_array().into_iter().flatten().map(|a| (text(a, &["displayName", "name"]), text(a, &["email"]))).collect();
    let date = match &t["date"] {
        Json::Number(n) => n.as_i64().map(crate::time::format_ts),
        Json::String(s) => Some(s.clone()),
        _ => None,
    };
    Meeting {
        vendor: "Fireflies".into(),
        source: "fireflies".into(),
        id: id.to_string(),
        title: text(t, &["title"]).unwrap_or_else(|| "Meeting".into()),
        link: text(t, &["transcript_url"]),
        date,
        summary: text(&t["summary"], &["overview", "short_summary"]),
        items: fireflies_items(&t["summary"]["action_items"], &attendees),
        attendees,
    }
}

const FIREFLIES_QUERY: &str = "query Transcript($transcriptId: String!) { transcript(id: $transcriptId) { id title date duration transcript_url participants meeting_attendees { displayName email name } summary { action_items overview } } }";

/// Read one transcript from Fireflies with the workspace's API key.
async fn fireflies_transcript(store: &Store, id: &str) -> Result<Json, Err> {
    let connection: Option<String> = store
        .with_conn(|c| c.query_row("SELECT id FROM integration_connections WHERE provider = ?1 AND user_id IS NULL ORDER BY created_at LIMIT 1", [FIREFLIES_PROVIDER], |r| r.get(0)))
        .ok();
    let Some(connection) = connection else {
        return Err((StatusCode::FAILED_DEPENDENCY, "add the workspace's Fireflies API key first: POST /api/integrations/connections with provider \"fireflies\"".into()));
    };
    let creds = crate::connections::credentials(store, &connection).ok().flatten().unwrap_or(Json::Null);
    let key = creds["api_key"].as_str().unwrap_or_default().to_string();
    let base = creds["base_url"].as_str().filter(|b| !b.is_empty()).unwrap_or(FIREFLIES_API).trim_end_matches('/').to_string();
    let url = format!("{base}/graphql");
    let (host, addr) = crate::outbound::guard(store, &url).await.map_err(|e| (StatusCode::BAD_GATEWAY, format!("Fireflies can't be called at that address: {e}")))?;
    let http = crate::outbound::pinned_client(&host, addr, Duration::from_secs(20));
    let body = json!({ "query": FIREFLIES_QUERY, "variables": { "transcriptId": id } });
    let res = crate::outbound::send(store, None, &[Duration::from_millis(300), Duration::from_secs(2)], || http.post(&url).bearer_auth(&key).header("content-type", "application/json").body(body.to_string())).await;
    let res = match res {
        Ok(r) => {
            crate::connections::record_success(store, &connection);
            r
        }
        Err(e) => {
            let why = format!("Fireflies {}", e.status_only().trim_start_matches("the server "));
            crate::connections::record_failure(store, &connection, &why);
            return Err((StatusCode::BAD_GATEWAY, why));
        }
    };
    let v: Json = res.text().await.ok().and_then(|t| serde_json::from_str(&t).ok()).ok_or(()).map_err(|_| (StatusCode::BAD_GATEWAY, "Fireflies' answer was not the JSON Tangent expects".to_string()))?;
    let t = v["data"]["transcript"].clone();
    if t.is_null() {
        return Err((StatusCode::BAD_GATEWAY, "Fireflies has no transcript with that id for this API key".into()));
    }
    Ok(t)
}

/// `POST /api/inbound/<token>/<fireflies|readai|circleback>` (called by `adapters::receive`).
pub async fn receive(st: CompatState, token: String, adapter: String, headers: HeaderMap, body: Bytes) -> Response {
    inbound::respond(handle(&st, &token, &adapter, &headers, &body).await)
}

async fn handle(st: &CompatState, token: &str, adapter: &str, headers: &HeaderMap, body: &[u8]) -> Result<(StatusCode, Json), Err> {
    let store = st.store.clone();
    let Some(target) = inbound::target_by_token(&store, token) else { return Err((StatusCode::NOT_FOUND, "unknown inbound token".into())) };
    let sig_header: &[&str] = match adapter {
        "circleback" => &["x-signature"],
        "readai" => &["x-read-signature"],
        _ => &["x-hub-signature"],
    };
    // A Fireflies delivery makes Tangent read a transcript with the workspace's Fireflies key, so
    // only a signed one is taken: without a secret, anyone holding the address could have any
    // transcript that key reaches read in. (Circleback and Read AI send the whole meeting in
    // the body and fetch nothing.)
    if FETCHES_WITH_WORKSPACE_KEY.contains(&adapter) && target.signing_secret.is_none() {
        return Err((StatusCode::UNAUTHORIZED, format!("{adapter} deliveries must be signed: add a signing secret to this address (the same one as in {adapter}'s webhook settings)")));
    }
    check_signature(&target, headers, sig_header, body)?;
    let v: Json = serde_json::from_slice(body).map_err(|_| crate::adapters::bad("the body must be JSON"))?;
    let meeting = match adapter {
        "circleback" => circleback(&v)?,
        "readai" => match readai(&v)? {
            Some(m) => m,
            None => return Ok((StatusCode::OK, json!({ "skipped": "the meeting has not ended yet" }))),
        },
        _ => {
            let event = text(&v, &["event", "eventType"]).unwrap_or_default();
            if event.eq_ignore_ascii_case("meeting.bot_joined") {
                return Ok((StatusCode::OK, json!({ "skipped": "the bot joined; notes come when the meeting is transcribed" })));
            }
            let id = text(&v, &["meeting_id", "meetingId"]).ok_or_else(|| crate::adapters::bad("a Fireflies delivery needs a `meetingId`"))?;
            fireflies(&fireflies_transcript(&store, &id).await?, &id)
        }
    };
    let public_url = st.config.public_url.clone();
    tokio::task::spawn_blocking(move || file_action_items(&store, &public_url, &target, &meeting)).await.map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

// ---- meeting notes to the built-in agent ---------------------------------------------------------

/// The request a note-taker's notes start in the agent: the person's own chat, with the notes
/// quoted along, so the agent files follow-up work as that person with their access.
pub const AGENT_REQUEST: &str = "These are notes from a meeting I was in, sent by {app}. Turn the action items and follow-ups into issues: one issue per piece of work, in the team it belongs to, assigned to its owner when they are a member, with the meeting linked. Skip anything already done or already tracked. Then list what you filed.";

fn caller(store: &Store, headers: &HeaderMap) -> Option<crate::compat::Caller> {
    let raw = headers.get(axum::http::header::AUTHORIZATION)?.to_str().ok()?.trim();
    let token = raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")).unwrap_or(raw).trim();
    crate::compat::oauth::access_caller(store, token).or_else(|| crate::compat::keys::caller(store, token))
}

/// `POST /api/agent/notes` `{title?, notes, link?}`: an app the person authorized (OAuth with
/// `write`, or their personal API key) hands meeting notes to the built-in agent (DIR-051). The
/// agent works in a new chat of that person's, visible in their agent panel; the answer is the
/// chat (`{id, title, status, …}`). The agent's switch, guest rule and spend limits apply, and
/// it works within the credential's teams and scopes, not the person's full access.
pub async fn agent_notes(axum::extract::State(st): axum::extract::State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let err = |status: StatusCode, m: &str| inbound::respond(Err((status, m.to_string())));
    let Some(c) = caller(&st.store, &headers) else { return err(StatusCode::UNAUTHORIZED, "send an OAuth access token or a personal API key") };
    if c.scopes.as_ref().is_some_and(|s| !s.iter().any(|x| x == "write" || x == "admin")) {
        return err(StatusCode::FORBIDDEN, "handing notes to the agent needs the `write` scope");
    }
    let Ok(input) = serde_json::from_slice::<Json>(&body) else { return err(StatusCode::BAD_REQUEST, "send a JSON object") };
    let Some(notes) = text(&input, &["notes"]) else { return err(StatusCode::BAD_REQUEST, "`notes` is required") };
    let app = match &c.credential {
        crate::compat::Credential::OAuth(client) => st.store.with_conn(|cn| cn.query_row("SELECT name FROM oauth_apps WHERE client_id = ?1", [client], |r| r.get::<_, String>(0)).ok()),
        _ => None,
    }
    .unwrap_or_else(|| "a meeting app".into());
    let mut context = String::new();
    if let Some(t) = text(&input, &["title"]) {
        context.push_str(&format!("Meeting: {t}\n"));
    }
    if let Some(l) = text(&input, &["link"]) {
        context.push_str(&format!("Link: {l}\n"));
    }
    context.push_str(&format!("\n{notes}"));
    let request = AGENT_REQUEST.replace("{app}", &app);
    // The agent runs with the credential's own limits: a team-limited key or grant files only
    // in its teams, as on `/mcp` (DIR-051).
    match crate::agent::start_chat_limited(&st.store, &st.config.public_url, &c.user_id, &request, &context, Some(&c)) {
        Ok(chat) => inbound::respond(Ok((StatusCode::CREATED, chat))),
        Err(m) => err(StatusCode::FORBIDDEN, &m),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fireflies_action_items_read_owners_and_times() {
        let attendees = vec![(Some("Dana Ruiz".to_string()), Some("dana@acme.com".to_string())), (Some("Sam Lee".to_string()), Some("sam@example.com".to_string()))];
        let items = fireflies_items(&json!("**Sam Lee**\nShip the CSV fix to Acme (03:10)\nWrite the release note\n\n**Dana**\nSend sample files (12:01)\n"), &attendees);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].text, "Ship the CSV fix to Acme");
        assert_eq!(items[0].at, Some(190));
        assert_eq!(items[0].owner_email.as_deref(), Some("sam@example.com"));
        assert_eq!(items[1].at, None);
        assert_eq!(items[2].owner_email.as_deref(), Some("dana@acme.com"));
        assert_eq!(fireflies_items(&json!(["Book the venue"]), &[])[0].text, "Book the venue");
    }

    /// Wave 21 fix: an item keeps its id when the list around it changes, and two different
    /// items never share one.
    #[test]
    fn fireflies_items_keep_their_ids_when_the_list_changes() {
        let first = fireflies_items(&json!("**Sam Lee**\nShip the CSV fix to Acme (03:10)\nWrite the release note\n"), &[]);
        let again = fireflies_items(&json!("**Sam Lee**\nBook the venue\nWrite the  release note\nShip the CSV fix to Acme (03:12)\n"), &[]);
        let id = |items: &[ActionItem], t: &str| items.iter().find(|i| i.text.replace("  ", " ") == t).unwrap().id.clone();
        assert_eq!(id(&first, "Ship the CSV fix to Acme"), id(&again, "Ship the CSV fix to Acme"));
        assert_eq!(id(&first, "Write the release note"), id(&again, "Write the release note"));
        assert!(first.iter().all(|i| i.id != id(&again, "Book the venue")), "a new item never takes an old item's id");
        let other_owner = fireflies_items(&json!("**Dana**\nWrite the release note\n"), &[]);
        assert_ne!(other_owner[0].id, id(&first, "Write the release note"), "the same text for another owner is another item");
    }
}
