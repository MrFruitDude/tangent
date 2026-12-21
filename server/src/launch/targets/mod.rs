//! Where a team server can run. Each target has one shape: what it needs from the person (a
//! sign-in, a region), `deploy`, which starts the server with `TANGENT_LAUNCH_URL` and
//! `TANGENT_LAUNCH_CODE` and is safe to call again after a failure (it reuses what the launch's
//! target state holds), and optionally `check`, a failure it can see on its own while waiting
//! for the claim. The claim is what proves the server started, whatever the target.

pub mod aws;
pub mod gcp;
pub mod installer;
pub mod railway;

use super::LaunchHost;
use super::store::Launch;
use serde_json::{Value as Json, json};

/// What the person must do to start the server, shown on Launching until the server claims.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Run one line; the code is in it.
    Command { command: String, windows: Option<String> },
    /// Open a provider's console on a prefilled page.
    Link { url: String, label: String },
}

impl Action {
    pub fn to_json(&self) -> Json {
        match self {
            Action::Command { command, windows } => json!({ "kind": "command", "command": command, "windows": windows }),
            Action::Link { url, label } => json!({ "kind": "link", "url": url, "label": label }),
        }
    }

    pub fn from_json(v: &Json) -> Option<Self> {
        match v["kind"].as_str()? {
            "command" => Some(Action::Command { command: v["command"].as_str()?.into(), windows: v["windows"].as_str().map(str::to_string) }),
            "link" => Some(Action::Link { url: v["url"].as_str()?.into(), label: v["label"].as_str()?.into() }),
            _ => None,
        }
    }
}

/// The tile: cost, time, the access it needs and its regions.
#[derive(Clone, Debug)]
pub struct Info {
    pub id: &'static str,
    pub name: &'static str,
    pub cost: &'static str,
    pub time: &'static str,
    /// none, google, aws-console, railway or cloudflare
    pub access: &'static str,
    pub regions: Vec<(&'static str, &'static str)>,
    /// This host can't offer it now; the tile is faded and says why.
    pub unavailable: Option<&'static str>,
}

pub struct Context<'a> {
    pub host: &'a LaunchHost,
    pub launch: Launch,
    /// Good once; in whatever starts the server, never in a log.
    pub code: String,
    /// The person's access to the target: a Google token with the cloud scope, a Railway token.
    pub access_token: Option<String>,
}

impl Context<'_> {
    pub fn launch_url(&self) -> &str {
        &self.host.config().public_url
    }

    pub fn image(&self) -> &str {
        &self.host.config().image
    }

    /// Keeps what the target made, the moment it exists, so a launch started again reuses it.
    pub fn save(&mut self, patch: Json) -> anyhow::Result<()> {
        let now = self.host.store.now_ms();
        let state = self.host.store.with_conn(|c| super::store::merge_state(c, &self.launch.id, &patch, now))?;
        self.launch.target_state = state;
        Ok(())
    }
}

/// Every place, in the order the tiles show them.
pub const ORDER: &[&str] = &["computer", "gcp", "aws", "cloudflare", "railway", "server"];

pub fn info(host: &LaunchHost, id: &str) -> Option<Info> {
    let c = host.config();
    Some(match id {
        "computer" => Info { id: "computer", name: "This computer", cost: "Free", time: "While it's on", access: "none", regions: vec![], unavailable: None },
        "server" => Info { id: "server", name: "Your own server", cost: "Free", time: "2 min", access: "none", regions: vec![], unavailable: None },
        "gcp" => Info { id: "gcp", name: "Google Cloud", cost: "$18 a month", time: "3 min", access: "google", regions: gcp::REGIONS.iter().map(|r| (r.0, r.1)).collect(), unavailable: None },
        "aws" => Info {
            id: "aws",
            name: "AWS",
            cost: "$18 a month",
            time: "5 min",
            access: "aws-console",
            regions: aws::REGIONS.to_vec(),
            // A quick-create link takes a template only from S3.
            unavailable: c.aws_template_url.is_none().then_some("Not set up here yet"),
        },
        "railway" => Info { id: "railway", name: "Railway", cost: "$5 a month", time: "2 min", access: "railway", regions: vec![], unavailable: c.railway.is_none().then_some("Not set up here yet") },
        // Cloudflare's containers keep no disk ("All disk is ephemeral", developers.cloudflare.com/
        // containers/faq/, checked 2026-12-09): a team server would lose its database at the first
        // restart. The tile stays, faded, until Containers keep a volume.
        "cloudflare" => Info { id: "cloudflare", name: "Cloudflare", cost: "$5 a month", time: "3 min", access: "cloudflare", regions: vec![], unavailable: Some("Cloudflare's containers forget their disk") },
        _ => return None,
    })
}

pub fn all(host: &LaunchHost) -> Vec<Info> {
    ORDER.iter().filter_map(|id| info(host, id)).collect()
}

/// Starts the server, idempotently. `Ok(Some(action))` when the person has to do the last step.
pub async fn deploy(cx: &mut Context<'_>) -> Result<Option<Action>, String> {
    match cx.launch.target.as_deref() {
        Some("computer" | "server") => installer::deploy(cx).map(Some),
        Some("aws") => aws::deploy(cx).map(Some),
        Some("gcp") => gcp::deploy(cx).await.map(|_| None),
        Some("railway") => railway::deploy(cx).await.map(|_| None),
        Some("cloudflare") => Err("Cloudflare's containers forget their disk on restart, so Tangent can't run there yet".into()),
        _ => Err("Pick where it runs first.".into()),
    }
}

/// While waiting for the claim: a failure the target can report on its own.
pub async fn check(cx: &Context<'_>) -> Option<String> {
    match cx.launch.target.as_deref() {
        Some("gcp") => gcp::check(cx).await,
        Some("railway") => railway::check(cx).await,
        _ => None,
    }
}
