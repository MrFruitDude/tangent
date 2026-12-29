//! Gong connector (INT-81, INT-82): customer calls recorded in Gong become triage issues.
//!
//! A workspace admin connects Gong with an API access key and secret (Gong › Company settings ›
//! API), turns on **recording intake** and picks the team that receives the issues. Tangent then
//! polls Gong for new calls. A call is reviewed only when it is a customer call (`scope`
//! `External`), not private, and at least ten minutes long; everything else is recorded as
//! skipped with the reason. For a reviewed call Tangent reads its participants and transcript and
//! asks the workspace's model (`ai::gateway`, usage feature `gong`) for the actionable findings:
//! bugs, feature requests and friction a customer raised. Sales questions, beta-access requests,
//! general questions and internal remarks are dropped. Each finding becomes one issue, created by
//! the Gong system user, so it starts in the receiving team's Triage:
//!
//! - a short summary and the customer's reason for asking;
//! - transcript excerpts, each with its speaker and a link that opens the recording at that
//!   moment (Gong's embedded player, `embedded-call?call-id=…&from=…&to=…`);
//! - a link attachment to the call (source `gong`, external id `<call id>:<finding>`), so a
//!   second poll never files the same finding again;
//! - a customer request for each quoted customer when customer requests are on: the customer
//!   whose domain matches the speaker's email, or a new customer for that domain.
//!
//! Admins may write **routing guidance** (which team or template a kind of finding belongs to;
//! the model gets it with the teams and templates it may pick) and switch on **mention call
//! participants**, which mentions the call's internal participants who have a Tangent account,
//! so they follow the issue. Recordings and transcripts stay in Gong. Issues are made only while
//! the workspace agent is on (Settings › Agent), where the intake runs as its
//! agent: calls wait, unreviewed, until it is switched back on.
//!
//! ```text
//! GET    /api/integrations/gong            connection (no secret), settings, counts and recent calls
//! POST   /api/integrations/gong            {accessKey, accessKeySecret, baseUrl?}: check the key, save it
//! PUT    /api/integrations/gong/settings   {intake?, teamId?, guidance?, mentionParticipants?}
//! POST   /api/integrations/gong/sync       poll now: {calls, reviewed, skipped, issues, waiting?}
//! DELETE /api/integrations/gong            disconnect (filed issues stay)
//! ```
//!
//! Gong endpoints used, all with HTTP Basic auth (key:secret): `GET /v2/workspaces` (checking
//! the key), `GET /v2/calls?fromDateTime=…&toDateTime=…&cursor=…`, `POST /v2/calls/extensive`
//! (parties) and `POST /v2/calls/transcript`. Calls go through `outbound.rs`: each URL is checked
//! by the outbound guard and sent with a client pinned to the checked address that follows no
//! redirects; a failure is recorded and returned by its status only, never with what Gong wrote.
//! Polling runs every 15 minutes.

use crate::Store;
use crate::compat::CompatState;
use crate::store::Mutation;
use axum::Json as AxumJson;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use std::sync::Arc;
use std::time::Duration;

pub const PROVIDER: &str = "gong";
pub const DEFAULT_BASE: &str = "https://api.gong.io";
/// The system user that creates Gong's issues.
pub const GONG_USER_ID: &str = "system-gong";
/// The usage feature model calls are recorded under.
pub const FEATURE: &str = "gong";
/// Calls shorter than this are not reviewed.
pub const MIN_SECONDS: i64 = 10 * 60;
/// How far back each poll looks (never before intake was switched on).
const LOOKBACK_MS: i64 = 7 * crate::time::DAY_MS;
const POLL_EVERY: Duration = Duration::from_secs(15 * 60);
const SETTINGS_KEY: &str = "gong_settings";
/// Findings filed from one call, at most.
const MAX_FINDINGS: usize = 8;
/// Transcript characters sent to the model, at most.
const MAX_TRANSCRIPT: usize = 60_000;

const TABLE: &str = "CREATE TABLE IF NOT EXISTS gong_calls (
  call_id TEXT PRIMARY KEY,
  title TEXT,
  url TEXT,
  started TEXT,
  status TEXT NOT NULL,
  reason TEXT,
  issues TEXT NOT NULL DEFAULT '[]',
  reviewed_at TEXT NOT NULL
)";

/// Polls that may fail on one call before it is given up (each later poll retries it).
pub const MAX_ATTEMPTS: i64 = 5;

fn table(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(TABLE)?;
    // `attempts`: failed reviews so far; `findings`: the model's answer, kept once it came so a
    // retry files the same findings (and skips those already filed) without asking again.
    for (column, decl) in [("attempts", "INTEGER NOT NULL DEFAULT 0"), ("findings", "TEXT")] {
        let has: i64 = c.query_row("SELECT COUNT(*) FROM pragma_table_info('gong_calls') WHERE name = ?1", [column], |r| r.get(0))?;
        if has == 0 {
            c.execute_batch(&format!("ALTER TABLE gong_calls ADD COLUMN {column} {decl}"))?;
        }
    }
    Ok(())
}

// ---- settings ----------------------------------------------------------------------------------

/// What an admin set in Settings › Integrations › Gong.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    /// Recording intake on.
    pub intake: bool,
    /// The team that receives issues.
    pub team_id: Option<String>,
    /// Routing guidance for the model.
    pub guidance: String,
    pub mention_participants: bool,
    /// When intake was switched on (ms): calls before it are never reviewed.
    pub since_ms: i64,
}

impl Settings {
    fn json(&self) -> Json {
        json!({ "intake": self.intake, "team_id": self.team_id, "guidance": self.guidance, "mention_participants": self.mention_participants, "since_ms": self.since_ms })
    }

    fn from(v: &Json) -> Settings {
        Settings {
            intake: v["intake"].as_bool().unwrap_or(false),
            team_id: v["team_id"].as_str().map(str::to_string),
            guidance: v["guidance"].as_str().unwrap_or_default().to_string(),
            mention_participants: v["mention_participants"].as_bool().unwrap_or(false),
            since_ms: v["since_ms"].as_i64().unwrap_or(0),
        }
    }
}

pub fn settings(c: &Connection) -> Settings {
    crate::audit::setting(c, SETTINGS_KEY).ok().flatten().and_then(|s| serde_json::from_str::<Json>(&s).ok()).map(|v| Settings::from(&v)).unwrap_or_default()
}

fn save_settings(c: &Connection, s: &Settings) -> rusqlite::Result<()> {
    crate::audit::set_setting(c, SETTINGS_KEY, Some(&s.json().to_string()))
}

// ---- Gong API ----------------------------------------------------------------------------------

struct Creds {
    key: String,
    secret: String,
    base: String,
}

impl Creds {
    fn basic(&self) -> String {
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", self.key, self.secret)))
    }
}

fn creds(store: &Store, id: &str) -> anyhow::Result<Creds> {
    let c = crate::connections::credentials(store, id)?.ok_or_else(|| anyhow::anyhow!("the Gong connection is gone"))?;
    let s = |k: &str| c[k].as_str().unwrap_or_default().to_string();
    let base = s("base_url");
    Ok(Creds { key: s("access_key"), secret: s("access_key_secret"), base: if base.is_empty() { DEFAULT_BASE.into() } else { base.trim_end_matches('/').to_string() } })
}

/// Why a call to Gong failed, by status only: never what Gong wrote back.
pub fn reason(e: &crate::outbound::OutboundError) -> String {
    match e.status {
        Some(401 | 403) => format!("Gong refused the access key (HTTP {}): it may have been revoked or lack API access. Connect again with a new key", e.status.unwrap_or(401)),
        Some(429) => "Gong is limiting requests (HTTP 429): try again later".into(),
        Some(s) if (300..400).contains(&s) => format!("Gong answered with a redirect (HTTP {s}), which Tangent doesn't follow: check the base URL"),
        Some(s) => format!("Gong answered HTTP {s}"),
        None => "Gong could not be reached".into(),
    }
}

enum Body<'a> {
    Get(&'a [(&'a str, String)]),
    Post(&'a Json),
}

/// One call to Gong, guarded and pinned, without redirects. `Ok(None)` for a 404 (Gong answers
/// 404 when a call list or transcript filter matches nothing).
async fn call(store: &Store, creds: &Creds, path: &str, body: Body<'_>) -> anyhow::Result<Option<Json>> {
    let url = format!("{}{path}", creds.base);
    let (host, addr) = crate::outbound::guard(store, &url).await.map_err(|e| anyhow::anyhow!("Gong can't be called at that address: {e}"))?;
    let http = crate::outbound::pinned_client(&host, addr, Duration::from_secs(30));
    let auth = creds.basic();
    let res = crate::outbound::send(store, None, &[Duration::from_millis(300), Duration::from_secs(2)], || match &body {
        Body::Get(q) => http.get(&url).query(q).header("authorization", &auth),
        Body::Post(b) => http.post(&url).header("authorization", &auth).header("content-type", "application/json").body(b.to_string()),
    })
    .await;
    let res = match res {
        Ok(r) => r,
        Err(e) if e.status == Some(404) => return Ok(None),
        Err(e) => return Err(anyhow::anyhow!(reason(&e))),
    };
    let text = res.text().await.map_err(|_| anyhow::anyhow!("Gong's answer could not be read"))?;
    serde_json::from_str(&text).map(Some).map_err(|_| anyhow::anyhow!("Gong's answer was not the JSON Tangent expects"))
}

/// A participant of a call.
#[derive(Debug, Clone, Default)]
struct Party {
    speaker_id: String,
    name: String,
    email: Option<String>,
    internal: bool,
}

/// One call as the model and the issues see it.
#[derive(Debug, Clone, Default)]
struct Call {
    id: String,
    title: String,
    url: String,
    started: String,
    duration: i64,
    parties: Vec<Party>,
    /// `(start seconds, speaker id, text)`.
    lines: Vec<(i64, String, String)>,
}

impl Call {
    fn party(&self, speaker: &str) -> Option<&Party> {
        self.parties.iter().find(|p| p.speaker_id == speaker && !speaker.is_empty())
    }

    fn party_named(&self, name: &str) -> Option<&Party> {
        let n = name.trim().to_lowercase();
        self.parties.iter().find(|p| p.name.to_lowercase() == n).or_else(|| self.parties.iter().find(|p| !n.is_empty() && p.name.to_lowercase().starts_with(&n)))
    }

    /// The recording at `secs`: Gong's embedded player for a 30-second snippet, on the host of
    /// the call's own page (customer-specific subdomains keep working).
    fn at(&self, secs: i64) -> String {
        let origin = match self.url.find("://").and_then(|i| self.url[i + 3..].find('/').map(|j| &self.url[..i + 3 + j])) {
            Some(o) => o.to_string(),
            None => "https://app.gong.io".into(),
        };
        format!("{origin}/embedded-call?call-id={}&from={}&to={}", self.id, secs.max(0), secs.max(0) + 30)
    }

    fn transcript(&self) -> String {
        let mut out = String::new();
        for (secs, speaker, text) in &self.lines {
            let who = self.party(speaker).map(|p| format!("{} ({})", p.name, if p.internal { "our team" } else { "customer" })).unwrap_or_else(|| "Unknown speaker".into());
            out.push_str(&format!("[{}] {who}: {text}\n", clock(*secs)));
            if out.len() > MAX_TRANSCRIPT {
                out.push_str("[transcript cut here]\n");
                break;
            }
        }
        out
    }
}

/// `754` → `12:34`; an hour or more `1:02:03`.
pub fn clock(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// Why a listed call is not reviewed, or `None` when it qualifies.
pub fn skip_reason(call: &Json) -> Option<&'static str> {
    if call["isPrivate"].as_bool() == Some(true) {
        return Some("private");
    }
    if !call["scope"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("external")) {
        return Some("internal");
    }
    if call["duration"].as_f64().unwrap_or(0.0) < MIN_SECONDS as f64 {
        return Some("shorter than 10 minutes");
    }
    None
}

async fn list_calls(store: &Store, creds: &Creds, from: &str, to: &str) -> anyhow::Result<Vec<Json>> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..50 {
        let mut q = vec![("fromDateTime", from.to_string()), ("toDateTime", to.to_string())];
        if let Some(c) = &cursor {
            q.push(("cursor", c.clone()));
        }
        let Some(page) = call(store, creds, "/v2/calls", Body::Get(&q)).await? else { break };
        out.extend(page["calls"].as_array().cloned().unwrap_or_default());
        cursor = page["records"]["cursor"].as_str().filter(|c| !c.is_empty()).map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    Ok(out)
}

async fn details(store: &Store, creds: &Creds, listed: &[Json]) -> anyhow::Result<Vec<Call>> {
    let ids: Vec<&str> = listed.iter().filter_map(|c| c["id"].as_str()).collect();
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let ext = json!({"filter": {"callIds": ids}, "contentSelector": {"exposedFields": {"parties": true}}});
    let extensive = call(store, creds, "/v2/calls/extensive", Body::Post(&ext)).await?.unwrap_or(Json::Null);
    let tr = json!({"filter": {"callIds": ids}});
    let transcripts = call(store, creds, "/v2/calls/transcript", Body::Post(&tr)).await?.unwrap_or(Json::Null);
    let mut out = Vec::new();
    for c in listed {
        let id = c["id"].as_str().unwrap_or_default().to_string();
        let parties = extensive["calls"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|e| e["metaData"]["id"].as_str() == Some(&id))
            .and_then(|e| e["parties"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .map(|p| Party {
                speaker_id: p["speakerId"].as_str().unwrap_or_default().to_string(),
                name: p["name"].as_str().or(p["emailAddress"].as_str()).unwrap_or("Someone").to_string(),
                email: p["emailAddress"].as_str().map(str::to_string),
                internal: p["affiliation"].as_str().is_some_and(|a| a.eq_ignore_ascii_case("internal")),
            })
            .collect();
        let mut lines = Vec::new();
        if let Some(t) = transcripts["callTranscripts"].as_array().into_iter().flatten().find(|t| t["callId"].as_str() == Some(&id)) {
            for block in t["transcript"].as_array().into_iter().flatten() {
                let speaker = block["speakerId"].as_str().unwrap_or_default().to_string();
                for s in block["sentences"].as_array().into_iter().flatten() {
                    let text = s["text"].as_str().unwrap_or_default().trim().to_string();
                    if !text.is_empty() {
                        lines.push((s["start"].as_i64().unwrap_or(0) / 1000, speaker.clone(), text));
                    }
                }
            }
        }
        lines.sort_by_key(|l| l.0);
        out.push(Call {
            id,
            title: c["title"].as_str().unwrap_or("Untitled call").to_string(),
            url: c["url"].as_str().unwrap_or_default().to_string(),
            started: c["started"].as_str().unwrap_or_default().to_string(),
            duration: c["duration"].as_f64().unwrap_or(0.0) as i64,
            parties,
            lines,
        });
    }
    Ok(out)
}

// ---- the review --------------------------------------------------------------------------------

pub const SYSTEM: &str = "You review recordings of customer calls for a product team and pick out the findings the team can act on: \
a bug the customer hit, a feature or improvement they asked for, or friction that slowed them down. \
Leave out anything else: sales or pricing questions, requests for beta access, general questions, small talk and remarks between our own team members. \
Several distinct findings in one call are separate findings; one finding repeated is one. \
Answer with JSON only, in this shape: \
{\"findings\": [{\"title\": \"short issue title\", \"summary\": \"two or three sentences on what the customer needs\", \"reason\": \"why the customer asked, in their terms\", \
\"quotes\": [{\"speaker\": \"name as in the transcript\", \"text\": \"the customer's words, verbatim\", \"at\": \"mm:ss from the transcript\"}], \
\"team\": \"team key from the list, or null\", \"template\": \"template name from the list, or null\"}]}. \
Use {\"findings\": []} when nothing is actionable. Pick a team or template only when the routing guidance or the finding clearly calls for one.";

/// One finding the model returned, checked.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Finding {
    pub title: String,
    pub summary: String,
    pub reason: String,
    /// `(speaker, text, seconds)`.
    pub quotes: Vec<(String, String, i64)>,
    pub team: Option<String>,
    pub template: Option<String>,
}

/// `12:34`, `1:02:03` or a number of seconds.
pub fn parse_at(v: &Json) -> i64 {
    if let Some(n) = v.as_f64() {
        return n as i64;
    }
    let s = v.as_str().unwrap_or_default().trim().trim_start_matches('[').trim_end_matches(']');
    s.split(':').try_fold(0i64, |acc, p| p.trim().parse::<i64>().ok().map(|n| acc * 60 + n)).unwrap_or(0)
}

fn json_in(text: &str) -> Option<Json> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    serde_json::from_str(text.get(start..=end)?).ok()
}

/// The findings in a model answer; malformed ones (no title) are dropped.
pub fn findings(answer: &str) -> Option<Vec<Finding>> {
    let v = json_in(answer)?;
    let list = v["findings"].as_array()?;
    let s = |f: &Json, k: &str| f[k].as_str().map(str::trim).filter(|t| !t.is_empty() && *t != "null").map(str::to_string);
    Some(
        list.iter()
            .filter_map(|f| {
                let title = s(f, "title")?;
                Some(Finding {
                    title: title.chars().take(200).collect(),
                    summary: s(f, "summary").unwrap_or_default(),
                    reason: s(f, "reason").unwrap_or_default(),
                    quotes: f["quotes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|q| Some((q["speaker"].as_str().unwrap_or_default().trim().to_string(), q["text"].as_str()?.trim().to_string(), parse_at(&q["at"]))))
                        .filter(|q| !q.1.is_empty())
                        .take(6)
                        .collect(),
                    team: s(f, "team"),
                    template: s(f, "template"),
                })
            })
            .take(MAX_FINDINGS)
            .collect(),
    )
}

/// The teams and templates the model may route to: `(id, key, name)` and `(id, team id, name)`.
fn routing_options(c: &Connection) -> rusqlite::Result<(Vec<(String, String, String)>, Vec<(String, Option<String>, String)>)> {
    let teams = c
        .prepare("SELECT id, key, name FROM teams ORDER BY key")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    let templates = c
        .prepare("SELECT id, team_id, name FROM templates WHERE COALESCE(kind, 'standard') = 'standard' ORDER BY name")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok((teams, templates))
}

fn prompt(call: &Call, s: &Settings, teams: &[(String, String, String)], templates: &[(String, Option<String>, String)]) -> String {
    let default_key = teams.iter().find(|t| Some(&t.0) == s.team_id.as_ref()).map(|t| t.1.clone()).unwrap_or_default();
    let team_lines: Vec<String> = teams.iter().map(|t| format!("- {} ({})", t.1, t.2)).collect();
    let template_lines: Vec<String> = templates
        .iter()
        .map(|t| format!("- {}{}", t.2, t.1.as_ref().and_then(|id| teams.iter().find(|x| &x.0 == id)).map(|x| format!(" (team {})", x.1)).unwrap_or_default()))
        .collect();
    let people: Vec<String> = call.parties.iter().map(|p| format!("- {} ({})", p.name, if p.internal { "our team" } else { "customer" })).collect();
    format!(
        "Call: {title}\nStarted: {started}\nLength: {len}\n\nParticipants:\n{people}\n\nIssues go to team {default_key} unless the routing guidance says otherwise.\nTeams:\n{teams}\nTemplates:\n{templates}\n\nRouting guidance from the workspace admins:\n{guidance}\n\nTranscript:\n{transcript}",
        title = call.title,
        started = call.started,
        len = clock(call.duration),
        people = if people.is_empty() { "unknown".into() } else { people.join("\n") },
        teams = team_lines.join("\n"),
        templates = if template_lines.is_empty() { "none".into() } else { template_lines.join("\n") },
        guidance = if s.guidance.trim().is_empty() { "none" } else { s.guidance.trim() },
        transcript = call.transcript(),
    )
}

/// What one poll did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncResult {
    /// Calls listed that were new.
    pub calls: usize,
    pub reviewed: usize,
    pub skipped: usize,
    /// Identifiers of the issues filed.
    pub issues: Vec<String>,
    /// Calls whose review failed this time; each is retried by the next poll.
    pub failed: usize,
    /// Why nothing was reviewed this time (intake off, agent off, no team).
    pub waiting: Option<String>,
}

impl SyncResult {
    pub fn json(&self) -> Json {
        json!({ "calls": self.calls, "reviewed": self.reviewed, "skipped": self.skipped, "issues": self.issues, "failed": self.failed, "waiting": self.waiting })
    }
}

/// Poll Gong once and review the new calls. Health is recorded on the connection.
pub async fn sync(store: &Store, connection: &str) -> anyhow::Result<SyncResult> {
    let result = sync_inner(store, connection).await;
    match &result {
        Ok(_) => crate::connections::record_success(store, connection),
        Err(e) => crate::connections::record_failure(store, connection, &e.to_string()),
    }
    result
}

async fn sync_inner(store: &Store, connection: &str) -> anyhow::Result<SyncResult> {
    let (s, agent_on) = store.with_conn(|c| (settings(c), crate::agent::enabled(c)));
    let mut result = SyncResult::default();
    let waiting = if !s.intake {
        Some("Recording intake is off")
    } else if s.team_id.is_none() {
        Some("Pick the team that receives issues")
    } else if !agent_on {
        Some("The workspace agent is off; calls are reviewed once it is on")
    } else {
        None
    };
    if let Some(w) = waiting {
        result.waiting = Some(w.into());
        return Ok(result);
    }
    let creds = creds(store, connection)?;
    let now = store.now_ms();
    let from = crate::time::format_ts(s.since_ms.max(now - LOOKBACK_MS));
    let listed = list_calls(store, &creds, &from, &crate::time::format_ts(now)).await?;
    let fresh: Vec<Json> = store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
        table(c)?;
        let mut out = vec![];
        for call in &listed {
            let Some(id) = call["id"].as_str() else { continue };
            // New calls, and calls whose review failed fewer than `MAX_ATTEMPTS` times.
            let known: Option<i64> = c.query_row("SELECT 1 FROM gong_calls WHERE call_id = ?1 AND NOT (status IN ('failed', 'reviewing') AND attempts < ?2)", params![id, MAX_ATTEMPTS], |r| r.get(0)).optional()?;
            if known.is_none() {
                out.push(call.clone());
            }
        }
        Ok(out)
    })?;
    result.calls = fresh.len();
    let mut review = vec![];
    for call in fresh {
        match skip_reason(&call) {
            Some(why) => {
                record_call(store, &call["id"], &call["title"], &call["url"], &call["started"], "skipped", Some(why), &[])?;
                result.skipped += 1;
            }
            None => review.push(call),
        }
    }
    let actor: String = store.with_conn(|c| c.query_row("SELECT created_by FROM integration_connections WHERE id = ?1", [connection], |r| r.get(0)))?;
    for call in details(store, &creds, &review).await? {
        // One call failing (the model, a bad answer, a write) is recorded with its attempt count
        // and retried by the next poll; the other calls go on.
        match review_call(store, &actor, &s, &call).await {
            Ok(issues) => {
                result.reviewed += 1;
                result.issues.extend(issues);
            }
            Err(e) => {
                tracing::warn!("gong call {}: {e}", call.id);
                record_failure(store, &call, &e.to_string())?;
                result.failed += 1;
            }
        }
    }
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
fn record_call(store: &Store, id: &Json, title: &Json, url: &Json, started: &Json, status: &str, reason: Option<&str>, issues: &[String]) -> anyhow::Result<()> {
    store.with_conn(|c| -> rusqlite::Result<()> {
        table(c)?;
        c.execute(
            "INSERT INTO gong_calls (call_id, title, url, started, status, reason, issues, reviewed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
             ON CONFLICT(call_id) DO UPDATE SET title = excluded.title, url = excluded.url, started = excluded.started, status = excluded.status, \
             reason = excluded.reason, issues = excluded.issues, reviewed_at = excluded.reviewed_at",
            params![id.as_str(), title.as_str(), url.as_str(), started.as_str(), status, reason, json!(issues).to_string(), crate::store::now()],
        )?;
        Ok(())
    })?;
    Ok(())
}

/// A failed review: counted, with the reason, so the next poll retries it (until
/// `MAX_ATTEMPTS`). Issues already filed from it stay listed.
fn record_failure(store: &Store, call: &Call, why: &str) -> anyhow::Result<()> {
    let filed: Vec<String> = store.with_conn(|c| filed_from(c, &call.id))?;
    store.with_conn(|c| -> rusqlite::Result<()> {
        table(c)?;
        let reason: String = why.chars().take(300).collect();
        c.execute(
            "INSERT INTO gong_calls (call_id, title, url, started, status, reason, issues, reviewed_at, attempts) VALUES (?1, ?2, ?3, ?4, 'failed', ?5, ?6, ?7, 1) \
             ON CONFLICT(call_id) DO UPDATE SET status = 'failed', reason = excluded.reason, issues = excluded.issues, reviewed_at = excluded.reviewed_at, attempts = gong_calls.attempts + 1",
            params![call.id, call.title, call.url, call.started, reason, json!(filed).to_string(), crate::store::now()],
        )?;
        Ok(())
    })?;
    Ok(())
}

/// Identifiers of the issues already filed from a call (its `gong` attachments).
fn filed_from(c: &Connection, call: &str) -> rusqlite::Result<Vec<String>> {
    let prefix = format!("{call}:");
    let rows: Vec<String> = c
        .prepare("SELECT issue_id FROM attachments WHERE source = ?1 AND substr(external_id, 1, length(?2)) = ?2 ORDER BY CAST(substr(external_id, length(?2) + 1) AS INTEGER)")?
        .query_map(params![PROVIDER, prefix], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows.iter().filter_map(|id| crate::store::read_row(c, &crate::schema::ISSUES, id).ok().flatten().map(|r| crate::lookup::identifier(c, &r))).collect())
}

/// Ask the model about one call and file its findings. Returns the identifiers filed.
async fn review_call(store: &Store, actor: &str, s: &Settings, call: &Call) -> anyhow::Result<Vec<String>> {
    let (teams, templates) = store.with_conn(routing_options)?;
    if call.lines.is_empty() {
        record_call(store, &json!(call.id), &json!(call.title), &json!(call.url), &json!(call.started), "skipped", Some("no transcript"), &[])?;
        return Ok(vec![]);
    }
    // A retried call files the findings the model gave the first time, so the findings already
    // filed are skipped by their numbers (`file_finding`) and none is filed twice.
    let cached: Option<String> = store.with_conn(|c| -> rusqlite::Result<Option<String>> {
        table(c)?;
        Ok(c.query_row("SELECT findings FROM gong_calls WHERE call_id = ?1", [&call.id], |r| r.get::<_, Option<String>>(0)).optional()?.flatten())
    })?;
    let text = match cached {
        Some(t) => t,
        None => {
            let run = crate::ai::gateway::Run {
                user_id: actor.to_string(),
                team_id: s.team_id.clone(),
                feature: FEATURE.into(),
                system: Some(SYSTEM.into()),
                prompt: prompt(call, s, &teams, &templates),
                ..Default::default()
            };
            let outcome = crate::ai::gateway::start(store, run).await.map_err(|e| anyhow::anyhow!(match e {
                crate::ai::gateway::RunError::Unavailable(m) | crate::ai::gateway::RunError::Invalid(m) => m,
                crate::ai::gateway::RunError::Blocked { blocked, .. } => blocked.message_for(None),
                crate::ai::gateway::RunError::Provider { message, .. } => format!("the model failed: {message}"),
                other => format!("{other:?}"),
            }))?;
            findings(&outcome.text).ok_or_else(|| anyhow::anyhow!("the model did not answer with findings"))?;
            store.with_conn(|c| -> rusqlite::Result<()> {
                c.execute(
                    "INSERT INTO gong_calls (call_id, title, url, started, status, issues, reviewed_at, findings) VALUES (?1, ?2, ?3, ?4, 'reviewing', '[]', ?5, ?6) \
                     ON CONFLICT(call_id) DO UPDATE SET findings = excluded.findings",
                    params![call.id, call.title, call.url, call.started, crate::store::now(), outcome.text],
                )?;
                Ok(())
            })?;
            outcome.text
        }
    };
    let list = findings(&text).ok_or_else(|| anyhow::anyhow!("the model did not answer with findings"))?;
    store.ensure_system_user(GONG_USER_ID, "Gong", "#7B3FE4")?;
    let mut filed = vec![];
    for (n, f) in list.iter().enumerate() {
        if let Some(identifier) = file_finding(store, s, call, n, f, &teams, &templates)? {
            filed.push(identifier);
        }
    }
    // Everything filed from the call, this time and on earlier, failed attempts.
    let all = store.with_conn(|c| filed_from(c, &call.id))?;
    record_call(store, &json!(call.id), &json!(call.title), &json!(call.url), &json!(call.started), if all.is_empty() { "no findings" } else { "filed" }, None, &all)?;
    Ok(filed)
}

/// The issue description for a finding.
fn description(s: &Settings, call: &Call, f: &Finding, mentions: &[(String, String)]) -> String {
    let mut out = String::new();
    if !f.summary.is_empty() {
        out.push_str(&format!("{}\n\n", f.summary));
    }
    if !f.reason.is_empty() {
        out.push_str(&format!("**Why the customer asked**\n\n{}\n\n", f.reason));
    }
    if !f.quotes.is_empty() {
        out.push_str("**From the call**\n\n");
        for (speaker, text, secs) in &f.quotes {
            let who = call.party_named(speaker).map(|p| p.name.clone()).unwrap_or_else(|| if speaker.is_empty() { "Customer".into() } else { speaker.clone() });
            out.push_str(&format!("> {text} — {who} · [{}]({})\n\n", clock(*secs), call.at(*secs)));
        }
    }
    let date = call.started.get(..10).unwrap_or_default();
    out.push_str(&format!("Filed by Gong from the call [{}]({}){}{}.", call.title, call.url, if date.is_empty() { String::new() } else { format!(" on {date}") }, if call.duration > 0 { format!(" ({} long)", clock(call.duration)) } else { String::new() }));
    if s.mention_participants && !mentions.is_empty() {
        let list: Vec<String> = mentions.iter().map(|(id, name)| format!("[@{name}]({}{id})", crate::inbox::MENTION_PREFIX)).collect();
        out.push_str(&format!("\n\nOn the call: {}", list.join(", ")));
    }
    out
}

/// File one finding, unless a poll filed it before. Returns its identifier.
fn file_finding(store: &Store, s: &Settings, call: &Call, n: usize, f: &Finding, teams: &[(String, String, String)], templates: &[(String, Option<String>, String)]) -> anyhow::Result<Option<String>> {
    let external = format!("{}:{}", call.id, n + 1);
    let exists: Option<String> = store.with_conn(|c| c.query_row("SELECT issue_id FROM attachments WHERE source = ?1 AND external_id = ?2", params![PROVIDER, external], |r| r.get(0)).optional())?;
    if exists.is_some() {
        return Ok(None);
    }
    // Routing: the model's team (by key or name), else the configured team; a template by name
    // that belongs to that team or to the workspace.
    let default_team = s.team_id.clone().unwrap_or_default();
    let team = f
        .team
        .as_deref()
        .and_then(|t| teams.iter().find(|x| x.1.eq_ignore_ascii_case(t) || x.2.eq_ignore_ascii_case(t)))
        .map(|x| x.0.clone())
        .unwrap_or(default_team);
    let template = f.template.as_deref().and_then(|t| templates.iter().find(|x| x.2.eq_ignore_ascii_case(t) && x.1.as_ref().is_none_or(|tt| *tt == team))).map(|x| x.0.clone());
    let mentions: Vec<(String, String)> = if s.mention_participants {
        store.with_conn(|c| {
            call.parties
                .iter()
                .filter(|p| p.internal)
                .filter_map(|p| p.email.as_deref())
                .filter_map(|e| c.query_row("SELECT id, name FROM users WHERE kind = 'person' AND active = 1 AND lower(email) = lower(?1)", [e], |r| Ok((r.get(0)?, r.get(1)?))).ok())
                .collect()
        })
    } else {
        vec![]
    };
    let mut data = Map::new();
    data.insert("team_id".into(), json!(team));
    data.insert("title".into(), json!(f.title));
    data.insert("description".into(), json!(description(s, call, f, &mentions)));
    // A template agent that can no longer be delegated the issue is left out, so the finding
    // is still filed.
    let subs = match &template {
        Some(t) => store.with_conn(|c| crate::intake_addresses::apply_template(c, GONG_USER_ID, t, &mut data))?.subs,
        None => vec![],
    };
    let id = uuid::Uuid::new_v4().to_string();
    let first = f.quotes.first().map(|q| q.2).unwrap_or(0);
    let mut attributes = vec![json!({"name": "Call", "value": call.title}), json!({"name": "Moment", "value": clock(first)})];
    if let Some(p) = f.quotes.first().and_then(|q| call.party_named(&q.0)) {
        attributes.push(json!({"name": "Speaker", "value": p.name}));
    }
    let mut batch = vec![
        Mutation { mutation_id: None, entity: "issues".into(), id: id.clone(), kind: "create".into(), data },
        Mutation {
            mutation_id: None,
            entity: "attachments".into(),
            id: uuid::Uuid::new_v4().to_string(),
            kind: "create".into(),
            data: json!({
                "issue_id": id, "kind": "link", "title": format!("Gong: {}", call.title), "url": call.at(first),
                "subtitle": format!("{} · {}", clock(first), if f.quotes.len() == 1 { "1 quote".to_string() } else { format!("{} quotes", f.quotes.len()) }),
                "source": PROVIDER, "external_id": external, "metadata": {"attributes": attributes, "call_id": call.id, "call_url": call.url},
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        },
    ];
    for mut sub in subs {
        sub.insert("parent_id".into(), json!(id));
        batch.push(Mutation { mutation_id: None, entity: "issues".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data: sub });
    }
    store.mutate_connector(GONG_USER_ID, PROVIDER, &batch).map_err(|e| anyhow::anyhow!(e.message))?;
    customer_requests(store, call, f, &id)?;
    Ok(Some(store.with_conn(|c| crate::lookup::issue(c, &id).map(|i| crate::lookup::identifier(c, &i)).unwrap_or_default())))
}

/// A request for each quoted customer (or the first customer on the call), when customer
/// requests are on: the customer whose domain matches, else a new customer for that domain.
fn customer_requests(store: &Store, call: &Call, f: &Finding, issue: &str) -> anyhow::Result<()> {
    let on = store.with_conn(|c| crate::customers::settings(c).map(|s| s.automatic("gong"))).unwrap_or(false);
    if !on {
        return Ok(());
    }
    let mut people: Vec<(&Party, String, i64)> = vec![];
    for (speaker, text, secs) in &f.quotes {
        if let Some(p) = call.party_named(speaker).filter(|p| !p.internal && p.email.is_some())
            && !people.iter().any(|(q, ..)| q.email == p.email)
        {
            people.push((p, text.clone(), *secs));
        }
    }
    if people.is_empty()
        && let Some(p) = call.parties.iter().find(|p| !p.internal && p.email.is_some())
    {
        people.push((p, f.summary.clone(), f.quotes.first().map(|q| q.2).unwrap_or(0)));
    }
    for (p, quote, secs) in people {
        let email = p.email.clone().unwrap_or_default();
        let Some(domain) = crate::customers::normalize_domain(&email) else { continue };
        let found = store.with_conn(|c| -> rusqlite::Result<(Option<String>, bool)> {
            let s = crate::customers::settings(c)?;
            Ok((crate::customers::customer_for_email(c, &email)?, crate::customers::is_excluded_email(&s, &email)))
        })?;
        let customer = match found {
            (Some(id), _) => id,
            (None, true) => continue,
            (None, false) => {
                let id = uuid::Uuid::new_v4().to_string();
                let label = domain.split('.').next().unwrap_or(&domain);
                let name: String = label.chars().take(1).flat_map(char::to_uppercase).chain(label.chars().skip(1)).collect();
                let m = Mutation { mutation_id: None, entity: "customers".into(), id: id.clone(), kind: "create".into(), data: json!({"name": name, "domains": [domain]}).as_object().cloned().unwrap_or_default() };
                store.mutate_connector(GONG_USER_ID, PROVIDER, &[m]).map_err(|e| anyhow::anyhow!(e.message))?;
                id
            }
        };
        let data = json!({"customer_id": customer, "issue_id": issue, "body": quote, "requester_name": p.name, "requester_email": email, "source_url": call.at(secs)});
        let m = Mutation { mutation_id: None, entity: "customer_requests".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data: data.as_object().cloned().unwrap_or_default() };
        store.mutate_connector(GONG_USER_ID, PROVIDER, &[m]).map_err(|e| anyhow::anyhow!(e.message))?;
    }
    Ok(())
}

fn connection_id(store: &Store) -> Option<String> {
    store
        .with_conn(|c| c.query_row("SELECT id FROM integration_connections WHERE provider = ?1 AND user_id IS NULL ORDER BY created_at LIMIT 1", [PROVIDER], |r| r.get::<_, String>(0)))
        .ok()
}

/// Poll every Gong connection now and then.
pub fn spawn(store: Arc<Store>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(POLL_EVERY).await;
            if let Some(id) = connection_id(&store)
                && let Err(e) = sync(&store, &id).await
            {
                tracing::warn!("Gong poll failed: {e}");
            }
        }
    })
}

// ---- HTTP --------------------------------------------------------------------------------------

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, AxumJson(json!({ "error": { "message": message.into() } }))).into_response()
}

fn admin(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    let ok = st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", &user)).unwrap_or(false);
    if ok { Ok(user) } else { Err(error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace")) }
}

fn summary(st: &CompatState, result: Option<&SyncResult>) -> Json {
    let row = connection_id(&st.store).and_then(|id| st.store.with_conn(|c| crate::connections::public_row(c, &id)).ok().flatten());
    let (s, counts, recent, agent_on) = st.store.with_conn(|c| {
        let _ = table(c);
        let count = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        let counts = json!({
            "reviewed": count("SELECT COUNT(*) FROM gong_calls WHERE status NOT IN ('skipped', 'failed', 'reviewing')"),
            "skipped": count("SELECT COUNT(*) FROM gong_calls WHERE status = 'skipped'"),
            "issues": count("SELECT COUNT(*) FROM attachments WHERE source = 'gong'"),
        });
        let recent: Vec<Json> = c
            .prepare("SELECT call_id, title, status, reason, issues, reviewed_at FROM gong_calls ORDER BY reviewed_at DESC, started DESC LIMIT 8")
            .and_then(|mut st| {
                st.query_map([], |r| {
                    Ok(json!({
                        "call_id": r.get::<_, String>(0)?, "title": r.get::<_, Option<String>>(1)?, "status": r.get::<_, String>(2)?,
                        "reason": r.get::<_, Option<String>>(3)?, "issues": serde_json::from_str::<Json>(&r.get::<_, String>(4)?).unwrap_or(json!([])),
                        "reviewed_at": r.get::<_, String>(5)?,
                    }))
                })?
                .collect()
            })
            .unwrap_or_default();
        (settings(c), counts, recent, crate::agent::enabled(c))
    });
    let mut out = json!({ "connected": row.is_some(), "connection": row, "settings": s.json(), "counts": counts, "recent": recent, "agent_enabled": agent_on });
    if let Some(r) = result {
        out["sync"] = r.json();
    }
    out
}

pub async fn get_state(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    AxumJson(summary(&st, None)).into_response()
}

pub async fn connect(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(input) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let s = |k: &str| input[k].as_str().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let (Some(key), Some(secret)) = (s("accessKey"), s("accessKeySecret")) else { return error(StatusCode::BAD_REQUEST, "`accessKey` and `accessKeySecret` are required") };
    let base = s("baseUrl").unwrap_or_else(|| DEFAULT_BASE.into()).trim_end_matches('/').to_string();
    if !(base.starts_with("https://") || base.starts_with("http://")) {
        return error(StatusCode::BAD_REQUEST, "`baseUrl` must be an http(s) URL");
    }
    let probe = Creds { key: key.clone(), secret: secret.clone(), base: base.clone() };
    let ws = match call(&st.store, &probe, "/v2/workspaces", Body::Get(&[])).await {
        Ok(w) => w.unwrap_or(Json::Null),
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("Gong did not accept that access key: {e}")),
    };
    let account = ws["workspaces"][0]["name"].as_str().unwrap_or("Gong").to_string();
    if let Some(old) = connection_id(&st.store) {
        let _ = crate::connections::delete(&st.store, &old);
    }
    let creds = json!({ "access_key": key, "access_key_secret": secret, "base_url": base });
    let new = crate::connections::NewConnection { provider: PROVIDER, user_id: None, account: Some(&account), credentials: &creds, created_by: &user };
    if let Err(e) = crate::connections::save(&st.store, &new) {
        return error(StatusCode::BAD_REQUEST, e.to_string());
    }
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let _ = st.store.with_conn(|c| crate::audit::log(c, &origin, now, "integration.gong_connected", Some(&user), None, json!({ "account": account })));
    (StatusCode::CREATED, AxumJson(summary(&st, None))).into_response()
}

pub async fn put_settings(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(input) = serde_json::from_slice::<Json>(&body) else { return error(StatusCode::BAD_REQUEST, "send a JSON object") };
    let now = st.store.now_ms();
    let result = st.store.with_conn(|c| -> Result<Settings, String> {
        let mut s = settings(c);
        if let Some(team) = input.get("teamId") {
            s.team_id = match team {
                Json::Null => None,
                Json::String(t) => {
                    let found = crate::lookup::team(c, t).map_err(|_| format!("no team {t}"))?;
                    Some(found["id"].as_str().unwrap_or_default().to_string())
                }
                _ => return Err("`teamId` must be a team id or key".into()),
            };
        }
        if let Some(g) = input.get("guidance") {
            let g = g.as_str().ok_or("`guidance` must be text")?;
            if g.chars().count() > 4000 {
                return Err("routing guidance is limited to 4,000 characters".into());
            }
            s.guidance = g.to_string();
        }
        if let Some(m) = input.get("mentionParticipants") {
            s.mention_participants = m.as_bool().ok_or("`mentionParticipants` must be true or false")?;
        }
        if let Some(on) = input.get("intake") {
            let on = on.as_bool().ok_or("`intake` must be true or false")?;
            if on && !s.intake {
                s.since_ms = now;
            }
            s.intake = on;
        }
        if s.intake && s.team_id.is_none() {
            return Err("pick the team that receives issues before turning on recording intake".into());
        }
        save_settings(c, &s).map_err(|e| e.to_string())?;
        let origin = crate::audit::Origin::from_headers(&headers);
        crate::audit::log(c, &origin, now, "integration.gong_settings_changed", Some(&user), None, json!({ "intake": s.intake, "team_id": s.team_id, "mention_participants": s.mention_participants }))
            .map_err(|e| e.to_string())?;
        Ok(s)
    });
    match result {
        Ok(_) => AxumJson(summary(&st, None)).into_response(),
        Err(m) => error(StatusCode::BAD_REQUEST, m),
    }
}

pub async fn sync_now(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    let Some(id) = connection_id(&st.store) else { return error(StatusCode::NOT_FOUND, "Gong is not connected") };
    match sync(&st.store, &id).await {
        Ok(r) => AxumJson(summary(&st, Some(&r))).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

pub async fn disconnect(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Some(id) = connection_id(&st.store) {
        let _ = crate::connections::delete(&st.store, &id);
        let origin = crate::audit::Origin::from_headers(&headers);
        let now = st.store.now_ms();
        let _ = st.store.with_conn(|c| -> rusqlite::Result<()> {
            let mut s = settings(c);
            s.intake = false;
            save_settings(c, &s)?;
            crate::audit::log(c, &origin, now, "integration.gong_disconnected", Some(&user), None, json!({}))
        });
    }
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks_moments_and_findings() {
        assert_eq!(clock(754), "12:34");
        assert_eq!(clock(3723), "1:02:03");
        assert_eq!(parse_at(&json!("12:34")), 754);
        assert_eq!(parse_at(&json!("[1:02:03]")), 3723);
        assert_eq!(parse_at(&json!(95)), 95);
        assert_eq!(skip_reason(&json!({"scope": "External", "duration": 1800, "isPrivate": false})), None);
        assert_eq!(skip_reason(&json!({"scope": "Internal", "duration": 1800})), Some("internal"));
        assert_eq!(skip_reason(&json!({"scope": "External", "duration": 540})), Some("shorter than 10 minutes"));
        assert_eq!(skip_reason(&json!({"scope": "External", "duration": 1800, "isPrivate": true})), Some("private"));
        let f = findings("Here you go:\n{\"findings\": [{\"title\": \"CSV export drops accents\", \"quotes\": [{\"speaker\": \"Dana\", \"text\": \"the é becomes junk\", \"at\": \"03:10\"}], \"team\": null}, {\"summary\": \"no title\"}]}").unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].quotes, vec![("Dana".into(), "the é becomes junk".into(), 190)]);
        assert_eq!(f[0].team, None);
        let c = Call { id: "77".into(), url: "https://us-123.app.gong.io/call?id=77".into(), ..Default::default() };
        assert_eq!(c.at(190), "https://us-123.app.gong.io/embedded-call?call-id=77&from=190&to=220");
    }
}
