//! Linkbacks for the code hosts that are not GitHub: GitLab (`gitlab.rs`, posted as the access
//! token's owner) and Origin (`origin.rs`, posted as the app's installation). Both share the
//! linking engine in `codehost.rs`; this module is the shared outbound half.
//!
//! - Once a merge or pull request links an issue (closes, contributes, mentions or references),
//!   Tangent comments on it once with the issue's key, title and description
//!   (`github_app::linkback_body`). Issues of private teams are skipped unless an admin allows
//!   them, and then the comment carries the key only.
//! - Each provider has its own switches in `workspace_settings.<provider>`: `linkbacks` (on by
//!   default) and `linkbacks_private`.
//! - A linkback row is a claim until the host takes the comment; a failed POST is tried again
//!   with backoff, up to [`ATTEMPTS`] tries, and never posted twice.
//!
//! Work runs from the op log in the background (`spawn`), like GitHub's: a write never waits for
//! the code host.

use crate::Store;
use crate::store::Op;
use rusqlite::{Connection, params};
use serde_json::{Value as Json, json};
use std::sync::Arc;
use std::time::Duration;

const META_KEY: &str = "codehost_out_seq";
/// Tries a linkback gets before it is given up.
pub const ATTEMPTS: i64 = 6;
/// Providers this module posts for.
pub const PROVIDERS: &[&str] = &[crate::gitlab::PROVIDER, crate::origin::PROVIDER];

fn backoff_ms(failed: i64) -> i64 {
    60_000 * 4_i64.pow(failed.clamp(1, 8) as u32 - 1)
}

pub(crate) fn ensure(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS codehost_linkbacks (
           provider TEXT NOT NULL,
           url TEXT NOT NULL,
           issue_id TEXT NOT NULL,
           target TEXT NOT NULL,
           body TEXT,
           posted INTEGER NOT NULL DEFAULT 0,
           sending INTEGER NOT NULL DEFAULT 0,
           attempts INTEGER NOT NULL DEFAULT 0,
           next_ms INTEGER,
           error TEXT,
           created_at TEXT NOT NULL,
           PRIMARY KEY (provider, url, issue_id)
         )",
    )
}

/// A provider's linkback switches (`workspace_settings.<provider>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkbackSettings {
    pub linkbacks: bool,
    pub linkbacks_private: bool,
}

impl LinkbackSettings {
    pub fn read(conn: &Connection, provider: &str) -> rusqlite::Result<LinkbackSettings> {
        let v: Json = crate::audit::setting(conn, provider)?.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Json::Null);
        Ok(LinkbackSettings { linkbacks: v["linkbacks"].as_bool().unwrap_or(true), linkbacks_private: v["linkbacks_private"].as_bool().unwrap_or(false) })
    }

    pub fn to_json(&self) -> Json {
        json!({ "linkbacks": self.linkbacks, "linkbacks_private": self.linkbacks_private })
    }

    /// Apply `{linkbacks, linkbacks_private}` from an admin's input. Returns a message on error.
    pub fn apply(&mut self, input: &serde_json::Map<String, Json>) -> Result<(), String> {
        for (k, v) in input {
            match (k.as_str(), v) {
                ("linkbacks", Json::Bool(b)) => self.linkbacks = *b,
                ("linkbacks_private", Json::Bool(b)) => self.linkbacks_private = *b,
                _ => return Err(format!("'{k}' is not a setting of that type")),
            }
        }
        Ok(())
    }

    pub fn write(&self, conn: &Connection, provider: &str) -> rusqlite::Result<()> {
        crate::audit::set_setting(conn, provider, Some(&self.to_json().to_string()))
    }
}

/// Percent-encode one URL path segment: everything but unreserved characters.
pub fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A GitLab namespace path or Origin owner/name part: letters, digits, `.`, `_`, `-`, never
/// `.` or `..` alone.
pub fn valid_segment(s: &str) -> bool {
    !s.is_empty() && s.len() <= 255 && s != "." && s != ".." && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// One linkback to post: where (provider-specific `target`), what, and for which link.
pub struct Planned {
    pub provider: &'static str,
    pub url: String,
    pub issue_id: String,
    pub target: Json,
    pub body: String,
}

fn s<'a>(v: &'a Json, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}

/// The linkback an op asks for, if any.
fn plan(c: &Connection, public_url: &str, op: &Op) -> Option<Planned> {
    if op.entity != "attachments" {
        return None;
    }
    let row = op.data.as_ref()?;
    if s(row, "kind") != "pull_request" {
        return None;
    }
    let meta = &row["metadata"];
    let provider = PROVIDERS.iter().copied().find(|p| meta["provider"] == *p)?;
    if !matches!(meta["link"].as_str(), Some("closes" | "contributes" | "mentions" | "references")) {
        return None;
    }
    let settings = LinkbackSettings::read(c, provider).ok()?;
    if !settings.linkbacks {
        return None;
    }
    let url = s(row, "url");
    let issue_id = s(row, "issue_id");
    let done: i64 = c.query_row("SELECT COUNT(*) FROM codehost_linkbacks WHERE provider = ?1 AND url = ?2 AND issue_id = ?3", params![provider, url, issue_id], |r| r.get(0)).ok()?;
    if done > 0 {
        return None;
    }
    let target = match provider {
        crate::gitlab::PROVIDER => crate::gitlab::linkback_target(meta)?,
        _ => crate::origin::linkback_target(meta)?,
    };
    let issue = crate::store::read_row(c, &crate::schema::ISSUES, issue_id).ok().flatten()?;
    let private = crate::access::team_is_private(c, s(&issue, "team_id")).unwrap_or(true);
    if private && !settings.linkbacks_private {
        return None;
    }
    let identifier = crate::lookup::identifier(c, &issue);
    let link = format!("{}/issue/{identifier}", public_url.trim_end_matches('/'));
    let body = crate::github_app::linkback_body(&identifier, s(&issue, "title"), s(&issue, "description"), &link, private);
    Some(Planned { provider, url: url.to_string(), issue_id: issue_id.to_string(), target, body })
}

/// Where the background work starts: the end of the op log on first start. Idempotent.
pub fn start(store: &Store) -> i64 {
    store.with_conn(|c| {
        let _ = ensure(c);
        match crate::compat::db::meta_get(c, META_KEY).ok().flatten().and_then(|s| s.parse().ok()) {
            Some(s) => s,
            None => {
                let end: i64 = c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0)).unwrap_or(0);
                let _ = crate::compat::db::meta_set(c, META_KEY, &end.to_string());
                end
            }
        }
    })
}

async fn post(store: &Store, provider: &str, target: &Json, body: &str) -> Result<(), String> {
    match provider {
        crate::gitlab::PROVIDER => crate::gitlab::post_linkback(store, target, body).await,
        _ => crate::origin::post_linkback(store, target, body).await,
    }
}

/// Post a claimed linkback (`sending = 1`): posted once the host takes it, else tried again later.
async fn send_claimed(store: &Store, provider: &str, url: &str, issue_id: &str, target: &Json, body: &str) -> usize {
    match post(store, provider, target, body).await {
        Ok(()) => {
            let _ = store.with_conn(|c| {
                c.execute(
                    "UPDATE codehost_linkbacks SET posted = 1, sending = 0, attempts = attempts + 1, next_ms = NULL, error = NULL, body = NULL WHERE provider = ?1 AND url = ?2 AND issue_id = ?3",
                    params![provider, url, issue_id],
                )
            });
            1
        }
        Err(e) => {
            tracing::warn!("{provider} linkback on {url} failed: {e}");
            let now = store.now_ms();
            let _ = store.with_conn(|c| -> rusqlite::Result<()> {
                let tries: i64 = c.query_row("SELECT attempts + 1 FROM codehost_linkbacks WHERE provider = ?1 AND url = ?2 AND issue_id = ?3", params![provider, url, issue_id], |r| r.get(0))?;
                let next = (tries < ATTEMPTS).then(|| now + backoff_ms(tries));
                c.execute(
                    "UPDATE codehost_linkbacks SET sending = 0, attempts = ?4, next_ms = ?5, error = ?6 WHERE provider = ?1 AND url = ?2 AND issue_id = ?3",
                    params![provider, url, issue_id, tries, next, e],
                )?;
                Ok(())
            });
            0
        }
    }
}

/// Do every linkback the op log asks for since the last run, then the retries that are due.
/// Returns how many comments the hosts took.
pub async fn dispatch_pending(store: &Store, public_url: &str) -> usize {
    let mut last = start(store);
    let mut done = 0;
    loop {
        let Ok(batch) = store.ops_since(last, 500) else { break };
        let Some(end) = batch.last().map(|o| o.seq) else { break };
        let work: Vec<Planned> = store.with_conn(|c| batch.iter().filter_map(|op| plan(c, public_url, op)).collect());
        last = end;
        let _ = store.with_conn(|c| crate::compat::db::meta_set(c, META_KEY, &last.to_string()));
        for w in work {
            let now = crate::time::format_ts(store.now_ms());
            let claimed = store
                .with_conn(|c| {
                    c.execute(
                        "INSERT OR IGNORE INTO codehost_linkbacks (provider, url, issue_id, target, body, posted, sending, created_at) VALUES (?1, ?2, ?3, ?4, ?5, 0, 1, ?6)",
                        params![w.provider, w.url, w.issue_id, w.target.to_string(), w.body, now],
                    )
                })
                .unwrap_or(0);
            if claimed == 1 {
                done += send_claimed(store, w.provider, &w.url, &w.issue_id, &w.target, &w.body).await;
            }
        }
    }
    done + retry(store).await
}

async fn retry(store: &Store) -> usize {
    let now = store.now_ms();
    let due: Vec<(String, String, String, String, String)> = store
        .with_conn(|c| -> rusqlite::Result<Vec<_>> {
            c.prepare("SELECT provider, url, issue_id, target, body FROM codehost_linkbacks WHERE posted = 0 AND sending = 0 AND next_ms IS NOT NULL AND next_ms <= ?1 AND body IS NOT NULL")?
                .query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                .collect()
        })
        .unwrap_or_default();
    let mut done = 0;
    for (provider, url, issue_id, target, body) in due {
        let on = store.with_conn(|c| LinkbackSettings::read(c, &provider)).map(|s| s.linkbacks).unwrap_or(false);
        if !on {
            continue;
        }
        let claimed = store
            .with_conn(|c| c.execute("UPDATE codehost_linkbacks SET sending = 1 WHERE provider = ?1 AND url = ?2 AND issue_id = ?3 AND sending = 0 AND posted = 0", params![provider, url, issue_id]))
            .unwrap_or(0);
        if claimed == 1 {
            let target: Json = serde_json::from_str(&target).unwrap_or(Json::Null);
            done += send_claimed(store, &provider, &url, &issue_id, &target, &body).await;
        }
    }
    done
}

/// Run the linkbacks whenever ops arrive, and every minute (retries with backoff).
pub fn spawn(store: Arc<Store>, public_url: String) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    start(&store);
    let _ = store.with_conn(|c| c.execute_batch("UPDATE codehost_linkbacks SET sending = 0 WHERE sending = 1;"));
    tokio::spawn(async move {
        loop {
            dispatch_pending(&store, &public_url).await;
            tokio::select! {
                r = rx.recv() => {
                    if matches!(r, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        return;
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(60)) => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_are_checked_and_encoded() {
        assert_eq!(encode_segment("group/sub project"), "group%2Fsub%20project");
        assert!(valid_segment("tangent-dev") && valid_segment("rocket.app"));
        assert!(!valid_segment("..") && !valid_segment("a/b") && !valid_segment("") && !valid_segment("a b"));
    }
}
