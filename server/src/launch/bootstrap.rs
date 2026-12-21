//! What a server keeps about itself beside its database, so it needs no environment file of
//! its own: the secrets it made on its first start and, for a server a launch host started, the
//! configuration its launch code was answered with. `data/instance.env` in the database's
//! directory: `KEY=VALUE` lines, mode 0600, written whole through a temporary file and a rename.
//!
//! `main.rs` runs this before anything else, while the process is still one thread, and puts
//! what it returns into the environment. A variable the environment already sets always wins
//! over the file, so an operator can pin any value.
//!
//! It acts only when asked: with a launch code (`TANGENT_LAUNCH_URL` + `TANGENT_LAUNCH_CODE`), on
//! a launch host (`TANGENT_LAUNCH_HOST`), with `TANGENT_KEYLESS=1` (the container image sets it),
//! or once the file exists. A source checkout that sets its own variables sees no file and no
//! change.
//!
//! Made when missing:
//! - `TANGENT_TOKEN`: the first admin's token, for a database that doesn't exist yet. It is
//!   never printed; it stays in the file (`tangent-server token` mints another).
//! - `TANGENT_DB_KEY`: in a SQLCipher build, for a database that doesn't exist yet (an existing
//!   plain database would not open with a new key).
//! - `TANGENT_LAUNCH_SIGNING_KEY`: on a launch host, the P-256 key its sign-in relay signs with.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const FILE: &str = "instance.env";

/// The variables a claim may set. Anything else in an answer is ignored: a launch host
/// configures a team server's identity, sign-in, mail and address, never how it stores data or
/// what else it trusts.
pub const CLAIMABLE: &[&str] = &[
    "TANGENT_PUBLIC_URL",
    "TANGENT_SERVER_NAME",
    "TANGENT_ADMIN",
    "TANGENT_ADMIN_EMAIL",
    "TANGENT_GOOGLE_CLIENT_ID",
    "TANGENT_GOOGLE_CLIENT_SECRET",
    "TANGENT_GOOGLE_ISSUER",
    "TANGENT_LAUNCH_ID",
    "TANGENT_LAUNCH_RELAY_ID",
    "TANGENT_LAUNCH_RELAY_SECRET",
    "TANGENT_LAUNCH_JOIN_CODE",
    "TANGENT_LAUNCH_JOIN_DOMAIN",
    "TANGENT_LAUNCH_METHODS",
    "TANGENT_LAUNCH_INVITES",
    "TANGENT_MAIL_RELAY",
    "TANGENT_TUNNEL_TOKEN",
    "TANGENT_TRUSTED_PROXIES",
];

/// Parses `KEY=VALUE` lines: no quotes, no `export`, `#` comments on their own line, as Docker's
/// `--env-file` reads them.
pub fn parse(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let Some((k, v)) = t.split_once('=') else { continue };
        let k = k.trim();
        if valid_key(k) {
            out.insert(k.to_string(), v.to_string());
        }
    }
    out
}

fn valid_key(k: &str) -> bool {
    k.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && k.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

pub fn format(vars: &BTreeMap<String, String>) -> anyhow::Result<String> {
    let mut out = String::from("# Written by this Tangent server about itself: its own secrets and what its launch answered.\n\n");
    for (k, v) in vars {
        // A value is one line; anything else would be read back as another variable.
        anyhow::ensure!(!v.contains(['\r', '\n']), "{k} holds a line break");
        out.push_str(&format!("{k}={v}\n"));
    }
    Ok(out)
}

pub fn read(file: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(file).map(|t| parse(&t)).unwrap_or_default()
}

/// Written whole through a temporary file and a rename, so a server stopped mid-write keeps
/// the old file. Mode 0600 from the first byte.
pub fn write(file: &Path, vars: &BTreeMap<String, String>) -> anyhow::Result<()> {
    use std::io::Write;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("env.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(&tmp)?;
    f.write_all(format(vars)?.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, file)?;
    Ok(())
}

/// The launch host refused the code: unknown, spent or stopped. Not retried.
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// How the claim is retried while the launch host can't be reached (a VM still booting, a
/// laptop waking).
#[derive(Clone)]
pub struct Retry {
    pub attempts: usize,
    pub wait: Duration,
    pub allow_private: bool,
}

impl Default for Retry {
    fn default() -> Self {
        Retry { attempts: 60, wait: Duration::from_secs(5), allow_private: crate::outbound::private_allowed_by_env() }
    }
}

/// Asks the launch host for this server's configuration, once. A 4xx is a refusal and final;
/// no answer or a 5xx is asked again. The answer's text is never logged: it holds secrets.
pub async fn claim(launch_url: &str, code: &str, retry: &Retry) -> anyhow::Result<BTreeMap<String, String>> {
    let url = format!("{}/api/launch/claim", launch_url.trim_end_matches('/'));
    let mut last = String::from("no attempt");
    for attempt in 0..retry.attempts.max(1) {
        if attempt > 0 {
            tokio::time::sleep(retry.wait).await;
        }
        let (host, addr) = match crate::outbound::check(&url, retry.allow_private).await {
            Ok(v) => v,
            Err(e) => {
                last = e.0;
                continue;
            }
        };
        let client = crate::outbound::pinned_client(&host, addr, Duration::from_secs(20));
        let res = match client.post(&url).header("content-type", "application/json").body(serde_json::json!({ "code": code }).to_string()).send().await {
            Ok(r) => r,
            Err(_) => {
                last = "the launch host could not be reached".into();
                continue;
            }
        };
        let status = res.status().as_u16();
        if (400..500).contains(&status) {
            return Err(Refused(format!("the launch host refused this launch code (HTTP {status}); start the launch again from its page")).into());
        }
        if !res.status().is_success() {
            last = format!("the launch host answered HTTP {status}");
            continue;
        }
        let text = res.text().await.unwrap_or_default();
        let answer: serde_json::Value = serde_json::from_str(&text).map_err(|_| Refused("the launch host's answer was not JSON".into()))?;
        let mut vars = BTreeMap::new();
        for k in CLAIMABLE {
            if let Some(v) = answer["env"][*k].as_str().filter(|v: &&str| !v.is_empty() && !v.contains(['\r', '\n'])) {
                vars.insert(k.to_string(), v.to_string());
            }
        }
        anyhow::ensure!(vars.contains_key("TANGENT_PUBLIC_URL"), Refused("the launch host gave this server no address".into()));
        return Ok(vars);
    }
    anyhow::bail!("could not reach the launch host at {launch_url}: {last}")
}

/// What `run` did, for the start-up log (names only, never values).
#[derive(Debug, Default)]
pub struct Outcome {
    /// Every variable to set: the file's values the environment doesn't already set.
    pub vars: BTreeMap<String, String>,
    pub made: Vec<String>,
    pub claimed: bool,
    pub file: Option<PathBuf>,
}

/// The inputs `run` reads: the environment and the database path. Tests pass their own.
pub struct Inputs {
    pub env: BTreeMap<String, String>,
    pub db: String,
    pub sqlcipher: bool,
    pub retry: Retry,
}

impl Inputs {
    pub fn from_process(db: &str) -> Self {
        Inputs { env: std::env::vars().collect(), db: db.to_string(), sqlcipher: crate::security::encryption::AVAILABLE, retry: Retry::default() }
    }
}

fn truthy(v: Option<&String>) -> bool {
    v.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

/// Fills in the server's own file, making what is missing and claiming a launch code once.
pub async fn run(input: Inputs) -> anyhow::Result<Outcome> {
    let env = &input.env;
    let set = |k: &str| env.get(k).is_some_and(|v| !v.trim().is_empty());
    let db = Path::new(&input.db);
    if input.db == ":memory:" {
        return Ok(Outcome::default());
    }
    let dir = db.parent().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let file = dir.join(FILE);
    let launch_url = env.get("TANGENT_LAUNCH_URL").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let launch_code = env.get("TANGENT_LAUNCH_CODE").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let launch_host = truthy(env.get("TANGENT_LAUNCH_HOST"));
    let asked = launch_code.is_some() || launch_host || truthy(env.get("TANGENT_KEYLESS")) || file.exists();
    if !asked {
        return Ok(Outcome::default());
    }
    let stored = read(&file);
    let mut next = stored.clone();
    let mut out = Outcome { file: Some(file.clone()), ..Default::default() };

    // A launch code is claimed once; the answer is kept, so a restart (or a spent code) needs
    // no launch host.
    if let (Some(url), Some(code)) = (&launch_url, &launch_code)
        && !stored.contains_key("TANGENT_LAUNCH_CLAIMED")
    {
        next.extend(claim(url, code, &input.retry).await?);
        next.insert("TANGENT_LAUNCH_CLAIMED".into(), crate::time::format_ts(crate::time::system_ms()));
        out.claimed = true;
    }

    let fresh_db = !db.exists();
    let mut make = |k: &str, v: String, out: &mut Outcome| {
        if !set(k) && !next.contains_key(k) {
            next.insert(k.to_string(), v);
            out.made.push(k.to_string());
        }
    };
    if fresh_db {
        make("TANGENT_TOKEN", crate::auth::new_admin_token(), &mut out);
        if input.sqlcipher && !set("TANGENT_DB_KEY_FILE") {
            make("TANGENT_DB_KEY", super::store::random_code(32), &mut out);
        }
    }
    if launch_host {
        make("TANGENT_LAUNCH_SIGNING_KEY", super::relay::Keys::new_pkcs8(), &mut out);
    }
    if next != stored {
        write(&file, &next)?;
    }
    for (k, v) in next {
        if !set(&k) {
            out.vars.insert(k, v);
        }
    }
    Ok(out)
}
