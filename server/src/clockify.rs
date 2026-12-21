//! Clockify connector (DIR-109): hours logged in Clockify show on each issue they name.
//!
//! A workspace admin connects a Clockify workspace with an API key. Tangent then reads that
//! workspace's time entries through Clockify's REST API and adds up, per issue, every entry
//! whose description names the issue's identifier (`TNG-12 fix the login form`). Each issue
//! with logged time gets one attachment (source `clockify`, external id = the identifier)
//! titled "Clockify", with the total in the subtitle and per-person totals as attributes, so
//! the issue's attachment row and its detail sheet show the hours. A running timer counts up
//! to the moment of the sync and is marked as running.
//!
//! ```text
//! GET    /api/integrations/clockify        the connection (no key), its health and how many issues show hours
//! POST   /api/integrations/clockify        {apiKey, workspaceId, baseUrl?}: check the key, save it, sync once
//! POST   /api/integrations/clockify/sync   sync now: {issues, entries, matched}
//! DELETE /api/integrations/clockify        disconnect (the attachments stay as they were last synced)
//! ```
//!
//! An entry that names several issues (`TNG-1 and TNG-2`) splits its time evenly between them,
//! so the issues' totals add up to the time logged.
//!
//! Every connection is synced again every 15 minutes. The API key is a connection credential
//! (`connections.rs`, encrypted at rest). Calls go through `outbound.rs`: each is checked by the
//! outbound guard and sent with a client pinned to the checked address that follows no
//! redirects (`outbound::pinned_client`). A failure is recorded and returned by its status only
//! (a revoked key reads "Clockify refused the API key …"), never with what Clockify wrote back. Clockify endpoints used: `GET /workspaces/{ws}`,
//! `GET /workspaces/{ws}/users`, `GET /workspaces/{ws}/user/{user}/time-entries?start=…&page=…&page-size=…`,
//! all with the `X-Api-Key` header.

use crate::Store;
use crate::compat::CompatState;
use crate::store::external_links::{ExternalLink, upsert};
use axum::Json as AxumJson;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

pub const PROVIDER: &str = "clockify";
pub const DEFAULT_BASE: &str = "https://api.clockify.me/api/v1";
/// Where an issue's hours link to in Clockify's web app.
const WEB: &str = "https://app.clockify.me";
/// How far back entries count.
const WINDOW_DAYS: i64 = 365;
const PAGE_SIZE: usize = 200;
const SYNC_EVERY: Duration = Duration::from_secs(15 * 60);

/// What one sync found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncResult {
    /// Time entries read.
    pub entries: usize,
    /// Entries that named an issue.
    pub matched: usize,
    /// Issues that show hours.
    pub issues: usize,
}

/// `PT1H30M15S` → seconds.
pub fn parse_duration(s: &str) -> Option<i64> {
    let rest = s.strip_prefix("PT")?;
    let (mut total, mut num) = (0i64, String::new());
    for ch in rest.chars() {
        match ch {
            '0'..='9' | '.' => num.push(ch),
            'H' | 'M' | 'S' => {
                let n: f64 = num.parse().ok()?;
                total += (n * match ch {
                    'H' => 3600.0,
                    'M' => 60.0,
                    _ => 1.0,
                }) as i64;
                num.clear();
            }
            _ => return None,
        }
    }
    num.is_empty().then_some(total)
}

/// `5400` → `1h 30m`; under an hour `45m`; under a minute `0m`.
pub fn format_hours(secs: i64) -> String {
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    if h > 0 { format!("{h}h {m:02}m") } else { format!("{m}m") }
}

/// Issue identifiers (`KEY-12`) in a time entry's description, for keys in `teams`.
pub fn identifiers(text: &str, teams: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let starts_word = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if starts_word && bytes[i].is_ascii_alphabetic() {
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'-' {
                let mut k = j + 1;
                while k < bytes.len() && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                let ends_word = k == bytes.len() || !bytes[k].is_ascii_alphanumeric();
                if k > j + 1 && ends_word {
                    let key = text[i..j].to_ascii_uppercase();
                    if teams.contains(&key) {
                        let id = format!("{key}-{}", &text[j + 1..k]);
                        if !out.contains(&id) {
                            out.push(id);
                        }
                    }
                    i = k;
                    continue;
                }
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    out
}

struct Creds {
    key: String,
    workspace: String,
    base: String,
}

fn creds(store: &Store, id: &str) -> anyhow::Result<Creds> {
    let c = crate::connections::credentials(store, id)?.ok_or_else(|| anyhow::anyhow!("the Clockify connection is gone"))?;
    let s = |k: &str| c[k].as_str().unwrap_or_default().to_string();
    let base = s("base_url");
    Ok(Creds { key: s("api_key"), workspace: s("workspace_id"), base: if base.is_empty() { DEFAULT_BASE.into() } else { base.trim_end_matches('/').to_string() } })
}

/// Why a call to Clockify failed, by status only: never what Clockify wrote back.
pub fn reason(e: &crate::outbound::OutboundError) -> String {
    match e.status {
        Some(401 | 403) => format!("Clockify refused the API key (HTTP {}): it may have been revoked or lost access to the workspace. Connect again with a new key", e.status.unwrap_or(401)),
        Some(404) => "Clockify has no workspace with that id (HTTP 404)".into(),
        Some(429) => "Clockify is limiting requests (HTTP 429): try again later".into(),
        Some(s) if (300..400).contains(&s) => format!("Clockify answered with a redirect (HTTP {s}), which Tangent doesn't follow: check the base URL"),
        Some(s) => format!("Clockify answered HTTP {s}"),
        None => "Clockify could not be reached".into(),
    }
}

/// One GET, guarded and pinned to the checked address, without redirects. Errors are readable
/// and carry nothing from the response body.
async fn get(store: &Store, creds: &Creds, path: &str, query: &[(&str, String)]) -> anyhow::Result<Json> {
    let url = format!("{}{path}", creds.base);
    let (host, addr) = crate::outbound::guard(store, &url).await.map_err(|e| anyhow::anyhow!("Clockify can't be called at that address: {e}"))?;
    let http = crate::outbound::pinned_client(&host, addr, Duration::from_secs(20));
    // No connection here: `send` would record the body; `sync` records the reason itself.
    let res = crate::outbound::send(store, None, &[Duration::from_millis(300), Duration::from_secs(2)], || http.get(&url).query(query).header("X-Api-Key", &creds.key))
        .await
        .map_err(|e| anyhow::anyhow!(reason(&e)))?;
    let text = res.text().await.map_err(|_| anyhow::anyhow!("Clockify's answer could not be read"))?;
    serde_json::from_str(&text).map_err(|_| anyhow::anyhow!("Clockify's answer was not the JSON Tangent expects"))
}

/// Seconds an entry covers; a running one up to `now`. Also whether it is running.
fn entry_seconds(e: &Json, now_ms: i64) -> (i64, bool) {
    let iv = &e["timeInterval"];
    if let Some(d) = iv["duration"].as_str().and_then(parse_duration) {
        return (d, false);
    }
    match (iv["start"].as_str().and_then(crate::time::parse_ts), iv["end"].as_str()) {
        (Some(start), None) => (((now_ms - start) / 1000).max(0), true),
        (Some(start), Some(end)) => (((crate::time::parse_ts(end).unwrap_or(start) - start) / 1000).max(0), false),
        _ => (0, false),
    }
}

#[derive(Default)]
struct Tally {
    secs: i64,
    entries: usize,
    running: bool,
    by_person: BTreeMap<String, i64>,
}

/// Read the workspace's entries and write each issue's hours. `connection` is the
/// `integration_connections` row; its health records the outcome (a failure by its reason only).
pub async fn sync(store: &Store, connection: &str) -> anyhow::Result<SyncResult> {
    let result = sync_inner(store, connection).await;
    match &result {
        Ok(_) => crate::connections::record_success(store, connection),
        Err(e) => crate::connections::record_failure(store, connection, &e.to_string()),
    }
    result
}

async fn sync_inner(store: &Store, connection: &str) -> anyhow::Result<SyncResult> {
    let creds = creds(store, connection)?;
    let actor: String = store.with_conn(|c| c.query_row("SELECT created_by FROM integration_connections WHERE id = ?1", [connection], |r| r.get(0)))?;
    let now = store.now_ms();
    let start = crate::time::format_ts(now - WINDOW_DAYS * crate::time::DAY_MS);
    let ws = format!("/workspaces/{}", creds.workspace);
    let users = get(store, &creds, &format!("{ws}/users"), &[]).await?;
    let teams: Vec<String> = store.with_conn(|c| {
        let mut s = c.prepare("SELECT key FROM teams")?;
        s.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()
    })?;

    let mut result = SyncResult::default();
    let mut tallies: BTreeMap<String, Tally> = BTreeMap::new();
    for u in users.as_array().into_iter().flatten() {
        let (Some(uid), name) = (u["id"].as_str(), u["name"].as_str().or(u["email"].as_str()).unwrap_or("Someone")) else { continue };
        for page in 1.. {
            let q = [("start", start.clone()), ("page", page.to_string()), ("page-size", PAGE_SIZE.to_string())];
            let entries = get(store, &creds, &format!("{ws}/user/{uid}/time-entries"), &q).await?;
            let list = entries.as_array().cloned().unwrap_or_default();
            for e in &list {
                result.entries += 1;
                let ids = identifiers(e["description"].as_str().unwrap_or_default(), &teams);
                if ids.is_empty() {
                    continue;
                }
                result.matched += 1;
                let (secs, running) = entry_seconds(e, now);
                // Several issues share the entry's time evenly (the first takes the remainder).
                let n = ids.len() as i64;
                for (k, id) in ids.into_iter().enumerate() {
                    let secs = secs / n + if k == 0 { secs % n } else { 0 };
                    let t = tallies.entry(id).or_default();
                    t.secs += secs;
                    t.entries += 1;
                    t.running |= running;
                    *t.by_person.entry(name.to_string()).or_default() += secs;
                }
            }
            if list.len() < PAGE_SIZE || page >= 50 {
                break;
            }
        }
    }

    let mut kept = Vec::new();
    for (ident, t) in &tallies {
        let Some(issue) = store.with_conn(|c| crate::lookup::issue(c, ident)).ok().and_then(|i| i["id"].as_str().map(str::to_string)) else { continue };
        let mut attributes = vec![json!({"name": "Total", "value": format_hours(t.secs)}), json!({"name": "Entries", "value": t.entries})];
        attributes.extend(t.by_person.iter().map(|(who, s)| json!({"name": who, "value": format_hours(*s)})));
        if t.running {
            attributes.push(json!({"name": "Timer", "value": "Running"}));
        }
        let subtitle = format!("{} logged{}", format_hours(t.secs), if t.running { " · timer running" } else { "" });
        let link = ExternalLink {
            issue_id: issue.clone(),
            source: PROVIDER.into(),
            external_id: ident.clone(),
            url: format!("{WEB}/reports/detailed?description={ident}"),
            title: Some("Clockify".into()),
            subtitle: Some(subtitle),
            metadata: Some(json!({"attributes": attributes, "seconds": t.secs, "entries": t.entries, "running": t.running})),
        };
        upsert(store, &actor, None, &link).map_err(|e| anyhow::anyhow!(e.message))?;
        kept.push(issue);
        result.issues += 1;
    }
    // Issues whose entries were all deleted or renamed lose their hours.
    let stale: Vec<String> = store.with_conn(|c| {
        let mut s = c.prepare("SELECT id, issue_id FROM attachments WHERE source = ?1")?;
        let rows = s.query_map([PROVIDER], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok::<_, rusqlite::Error>(rows.into_iter().filter(|(_, issue)| !kept.contains(issue)).map(|(id, _)| id).collect())
    })?;
    if !stale.is_empty() {
        let muts: Vec<crate::store::Mutation> = stale
            .iter()
            .map(|id| crate::store::Mutation { mutation_id: None, entity: "attachments".into(), id: id.clone(), kind: "delete".into(), data: Default::default() })
            .collect();
        store.mutate(&actor, None, &muts).map_err(|e| anyhow::anyhow!(e.message))?;
    }
    Ok(result)
}

fn connection_id(store: &Store) -> Option<String> {
    store
        .with_conn(|c| c.query_row("SELECT id FROM integration_connections WHERE provider = ?1 AND user_id IS NULL ORDER BY created_at LIMIT 1", [PROVIDER], |r| r.get::<_, String>(0)))
        .ok()
}

/// Sync every Clockify connection now and then.
pub fn spawn(store: Arc<Store>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(SYNC_EVERY).await;
            if let Some(id) = connection_id(&store)
                && let Err(e) = sync(&store, &id).await
            {
                tracing::warn!("Clockify sync failed: {e}");
            }
        }
    })
}

// ---- HTTP ------------------------------------------------------------------------------------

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
    let issues: i64 = st.store.with_conn(|c| c.query_row("SELECT COUNT(*) FROM attachments WHERE source = ?1", [PROVIDER], |r| r.get(0))).unwrap_or(0);
    let mut out = json!({ "connected": row.is_some(), "connection": row, "issues": issues });
    if let Some(r) = result {
        out["sync"] = json!({ "entries": r.entries, "matched": r.matched, "issues": r.issues });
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
    let (Some(key), Some(workspace)) = (s("apiKey"), s("workspaceId")) else { return error(StatusCode::BAD_REQUEST, "`apiKey` and `workspaceId` are required") };
    let base = s("baseUrl").unwrap_or_else(|| DEFAULT_BASE.into()).trim_end_matches('/').to_string();
    if !(base.starts_with("https://") || base.starts_with("http://")) {
        return error(StatusCode::BAD_REQUEST, "`baseUrl` must be an http(s) URL");
    }
    // Check the key against the workspace before keeping it.
    let probe = Creds { key: key.clone(), workspace: workspace.clone(), base: base.clone() };
    let ws = match get(&st.store, &probe, &format!("/workspaces/{workspace}"), &[]).await {
        Ok(w) => w,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("Clockify did not accept that key and workspace: {e}")),
    };
    let account = ws["name"].as_str().unwrap_or(&workspace).to_string();
    // One workspace connection: replace an earlier one.
    if let Some(old) = connection_id(&st.store) {
        let _ = crate::connections::delete(&st.store, &old);
    }
    let creds = json!({ "api_key": key, "workspace_id": workspace, "base_url": base });
    let new = crate::connections::NewConnection { provider: PROVIDER, user_id: None, account: Some(&account), credentials: &creds, created_by: &user };
    let id = match crate::connections::save(&st.store, &new) {
        Ok(id) => id,
        Err(e) => return error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    match sync(&st.store, &id).await {
        Ok(r) => (StatusCode::CREATED, AxumJson(summary(&st, Some(&r)))).into_response(),
        // `sync` recorded the reason on the connection.
        Err(_) => (StatusCode::CREATED, AxumJson(summary(&st, None))).into_response(),
    }
}

pub async fn sync_now(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    let Some(id) = connection_id(&st.store) else { return error(StatusCode::NOT_FOUND, "Clockify is not connected") };
    match sync(&st.store, &id).await {
        Ok(r) => AxumJson(summary(&st, Some(&r))).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, e.to_string()),
    }
}

pub async fn disconnect(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = admin(&st, &headers) {
        return r;
    }
    if let Some(id) = connection_id(&st.store) {
        let _ = crate::connections::delete(&st.store, &id);
    }
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_identifiers() {
        assert_eq!(parse_duration("PT1H30M"), Some(5400));
        assert_eq!(parse_duration("PT45M10S"), Some(2710));
        assert_eq!(parse_duration("PT2H"), Some(7200));
        assert_eq!(parse_duration("1H"), None);
        assert_eq!(format_hours(5400), "1h 30m");
        assert_eq!(format_hours(2710), "45m");
        let teams = vec!["TNG".to_string(), "OPS".to_string()];
        assert_eq!(identifiers("TNG-12 fix login, also tng-3 and OPS-7.", &teams), vec!["TNG-12", "TNG-3", "OPS-7"]);
        assert!(identifiers("XTNG-12 and ABC-1 and TNG-", &teams).is_empty());
        assert_eq!(identifiers("TNG-12 TNG-12", &teams), vec!["TNG-12"]);
    }
}
