//! A team server a launch host started: what it does with its launch's answer once its database
//! is open, and the tunnel that gives it its address.
//!
//! Applied once (setting `launch_applied`), so an admin's later changes stay:
//! - `TANGENT_LAUNCH_JOIN_DOMAIN`: the workspace's approved domain (anyone there may join);
//! - `TANGENT_LAUNCH_JOIN_CODE`: the workspace's invite link, the one the Ready screen shows;
//! - `TANGENT_LAUNCH_METHODS`: which sign-in methods members may use (`google`, `email`).
//!
//! The rest of the answer is ordinary settings read on every start: the public URL, the server
//! name, the first admin, Google sign-in pointed at the launch host's relay, mail through the
//! launch host (`TANGENT_MAIL_RELAY=launch`), and the tunnel token.

use crate::Store;
use crate::audit;
use serde_json::json;
use std::time::Duration;

fn var(k: &str) -> Option<String> {
    std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// What a launch answered, as `apply` uses it (tests pass their own).
#[derive(Clone, Debug, Default)]
pub struct Claimed {
    pub launch_id: Option<String>,
    pub join_domain: Option<String>,
    pub join_code: Option<String>,
    pub methods: Option<String>,
}

impl Claimed {
    pub fn from_env() -> Option<Self> {
        var("TANGENT_LAUNCH_CLAIMED")?;
        Some(Claimed { launch_id: var("TANGENT_LAUNCH_ID"), join_domain: var("TANGENT_LAUNCH_JOIN_DOMAIN"), join_code: var("TANGENT_LAUNCH_JOIN_CODE"), methods: var("TANGENT_LAUNCH_METHODS") })
    }
}

/// Applies a launch's workspace settings once. True when it did now.
pub fn apply(store: &Store, claimed: &Claimed) -> anyhow::Result<bool> {
    let now = store.now_ms();
    store.with_conn(|c| -> anyhow::Result<bool> {
        if audit::setting(c, "launch_applied")?.is_some() {
            return Ok(false);
        }
        let tx = c.unchecked_transaction()?;
        if let Some(d) = claimed.join_domain.as_deref().and_then(crate::workspace::normalize_domain) {
            audit::set_setting(&tx, "approved_domains", Some(&json!([d]).to_string()))?;
        }
        if let Some(code) = claimed.join_code.as_deref().filter(|c| c.len() >= 12 && c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')) {
            audit::set_setting(&tx, "invite_link_code", Some(code))?;
        }
        if let Some(m) = &claimed.methods {
            let on: Vec<&str> = m.split(',').map(str::trim).collect();
            let mut s = crate::identity::settings(&tx)?;
            s.methods.google = on.contains(&"google");
            s.methods.email = on.contains(&"email") || !s.methods.google;
            crate::identity::save(&tx, &s)?;
        }
        audit::set_setting(&tx, "launch_applied", Some(&crate::time::format_ts(now)))?;
        audit::log(&tx, &audit::Origin::default(), now, "launch.applied", None, claimed.launch_id.as_deref().map(|id| ("launch", id)), json!({ "join_domain": claimed.join_domain, "methods": claimed.methods }))?;
        tx.commit()?;
        Ok(true)
    })
}

/// A team key from the team's name: its first letters, `TEAM` when it has none.
pub fn team_key(name: &str) -> String {
    let letters: String = name.chars().filter(|c| c.is_ascii_alphabetic()).take(3).collect::<String>().to_ascii_uppercase();
    if letters.len() >= 2 { letters } else { "TEAM".into() }
}

// ---- the tunnel -----------------------------------------------------------------------------------

/// `cloudflared tunnel --no-autoupdate run`, with the run token in its environment
/// (`TUNNEL_TOKEN`, which cloudflared reads) and never in its arguments, where a process list
/// would show it.
pub fn tunnel_command(binary: &str, token: &str) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(["tunnel", "--no-autoupdate", "run"]).env("TUNNEL_TOKEN", token).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
    cmd
}

/// Which of cloudflared's lines reach the log: connection changes and errors. The token is
/// never among them, but a line that somehow holds it is dropped.
pub fn worth_logging(line: &str, token: &str) -> bool {
    let l = line.to_ascii_lowercase();
    (l.contains("registered tunnel connection") || l.contains(" err ") || l.contains("error")) && !line.contains(token)
}

/// Runs cloudflared whenever `TANGENT_TUNNEL_TOKEN` is set, starting it again after it stops.
/// Without the binary (a source checkout) it logs once and gives up.
pub fn spawn_tunnel() {
    let Some(token) = var("TANGENT_TUNNEL_TOKEN") else { return };
    let binary = var("TANGENT_CLOUDFLARED").unwrap_or_else(|| "cloudflared".into());
    tokio::spawn(async move {
        use tokio::io::AsyncBufReadExt;
        let backoff = [1u64, 2, 5, 10, 30];
        let mut failures = 0usize;
        tracing::info!("starting cloudflared for this server's address");
        loop {
            let mut child = match tunnel_command(&binary, &token).spawn() {
                Ok(c) => c,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    tracing::warn!("cloudflared is not installed here; this server is reachable only where it listens");
                    return;
                }
                Err(_) => {
                    tracing::warn!("cloudflared could not start");
                    return;
                }
            };
            if let Some(err) = child.stderr.take() {
                let token = token.clone();
                tokio::spawn(async move {
                    let mut lines = tokio::io::BufReader::new(err).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if worth_logging(&line, &token) {
                            tracing::info!(target: "tunnel", "{}", line.trim());
                        }
                    }
                });
            }
            let status = child.wait().await;
            let wait = backoff[failures.min(backoff.len() - 1)];
            failures += 1;
            tracing::warn!("cloudflared stopped ({}); starting it again in {wait}s", status.map(|s| s.to_string()).unwrap_or_else(|_| "unknown".into()));
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
    });
}
