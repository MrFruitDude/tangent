//! Launch a team server (docs/self-hosting.md, "Launch a team server"): one sign-in, no keys.
//!
//! One binary plays two roles:
//!
//! - **The launch host** (`TANGENT_LAUNCH_HOST=true`) serves the wizard at `/launch` as
//!   server-rendered pages (`wizard.rs`), keeps each launch in `launches` (`store.rs`), makes
//!   each team's Cloudflare Tunnel and name with the operator's token (`cloudflare.rs`), starts
//!   the server where the person picked with their own sign-in there (`targets/`), and relays
//!   sign-in (`relay.rs`, an OpenID provider for its team servers) and mail for every team
//!   server it launched. `orchestrator.rs` follows each launch from Launch to Ready.
//! - **A team server** is the same binary started with `TANGENT_LAUNCH_URL` and
//!   `TANGENT_LAUNCH_CODE`. On its first start it makes its own secrets, claims the code once
//!   and gets its whole configuration back (`bootstrap.rs`), kept in `data/instance.env`
//!   (0600) beside the database. `team.rs` applies it and runs `cloudflared`.
//!
//! Every outside call goes through `outbound.rs` (a guarded, pinned client) and reports a
//! failure by its status only (`http.rs`). Secrets never reach a log, a page or an error: the
//! tunnel token and relay secret are in exactly one answer, the claim.

pub mod aws_template;
pub mod bootstrap;
pub mod cloudflare;
pub mod google;
pub mod http;
pub mod installer;
pub mod orchestrator;
pub mod relay;
pub mod store;
pub mod targets;
pub mod team;
pub mod wizard;

use crate::Store;
use crate::auth::Mailer;
use crate::security::oidc::GoogleConfig;
use axum::Router;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Where the launch host's outside calls go. Real services by default; tests point every one
/// at a mock (`Endpoints::mock`).
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub cloudflare: String,
    pub gcp_billing: String,
    pub gcp_projects: String,
    pub gcp_services: String,
    pub gcp_compute: String,
    pub google_userinfo: String,
    pub gmail: String,
    pub railway_oauth: String,
    pub railway_graphql: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Endpoints {
            cloudflare: "https://api.cloudflare.com/client/v4".into(),
            gcp_billing: "https://cloudbilling.googleapis.com/v1".into(),
            gcp_projects: "https://cloudresourcemanager.googleapis.com/v3".into(),
            gcp_services: "https://serviceusage.googleapis.com/v1".into(),
            gcp_compute: "https://compute.googleapis.com/compute/v1".into(),
            google_userinfo: "https://openidconnect.googleapis.com/v1/userinfo".into(),
            gmail: "https://gmail.googleapis.com/gmail/v1".into(),
            railway_oauth: "https://backboard.railway.com/oauth".into(),
            railway_graphql: "https://backboard.railway.com/graphql/v2".into(),
        }
    }
}

impl Endpoints {
    /// Every service under one mock server, each at its own prefix.
    pub fn mock(base: &str) -> Self {
        let b = base.trim_end_matches('/');
        Endpoints {
            cloudflare: format!("{b}/cf"),
            gcp_billing: format!("{b}/billing"),
            gcp_projects: format!("{b}/projects"),
            gcp_services: format!("{b}/services"),
            gcp_compute: format!("{b}/compute"),
            google_userinfo: format!("{b}/userinfo"),
            gmail: format!("{b}/gmail"),
            railway_oauth: format!("{b}/railway/oauth"),
            railway_graphql: format!("{b}/railway/graphql"),
        }
    }
}

/// The operator's Cloudflare account, for every team's tunnel and name.
#[derive(Clone)]
pub struct CloudflareSettings {
    pub token: String,
    pub account_id: String,
    pub zone_id: String,
}

impl std::fmt::Debug for CloudflareSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The token never reaches a log, even a debug one.
        f.debug_struct("CloudflareSettings").field("account_id", &self.account_id).field("zone_id", &self.zone_id).finish_non_exhaustive()
    }
}

/// A launch host's settings (`TANGENT_LAUNCH_*`, docs/self-hosting.md).
#[derive(Clone, Debug)]
pub struct HostConfig {
    /// This host's public origin: every team server's `TANGENT_LAUNCH_URL`.
    pub public_url: String,
    pub cloudflare: Option<CloudflareSettings>,
    /// `example.com`: team names are one label under it, which the zone's free
    /// certificate covers.
    pub shared_domain: String,
    /// `-tangent`: `<team><suffix>.<shared domain>`.
    pub suffix: String,
    /// The launch host's own Google client: the wizard's sign-in, the Google Cloud and Gmail
    /// grants, and the sign-in it relays for team servers.
    pub google: Option<GoogleConfig>,
    /// The image every team server runs.
    pub image: String,
    /// The CloudFormation template on S3 that the AWS console link opens.
    pub aws_template_url: Option<String>,
    /// Login with Railway: the app's client id and secret.
    pub railway: Option<(String, String)>,
    pub endpoints: Endpoints,
}

pub const DEFAULT_IMAGE: &str = "ghcr.io/mrfruitdude/tangent-server:latest";

fn var(k: &str) -> Option<String> {
    std::env::var(k).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn truthy(k: &str) -> bool {
    var(k).is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

impl HostConfig {
    /// The launch host's settings, or `None` when `TANGENT_LAUNCH_HOST` is off.
    pub fn from_env(public_url: &str) -> Option<Self> {
        if !truthy("TANGENT_LAUNCH_HOST") {
            return None;
        }
        let cloudflare = match (var("TANGENT_LAUNCH_CLOUDFLARE_TOKEN"), var("TANGENT_LAUNCH_CLOUDFLARE_ACCOUNT_ID"), var("TANGENT_LAUNCH_CLOUDFLARE_ZONE_ID")) {
            (Some(token), Some(account_id), Some(zone_id)) => Some(CloudflareSettings { token, account_id, zone_id }),
            _ => None,
        };
        Some(HostConfig {
            public_url: public_url.trim_end_matches('/').to_string(),
            cloudflare,
            shared_domain: var("TANGENT_LAUNCH_SHARED_DOMAIN").unwrap_or_else(|| "localhost".into()).to_ascii_lowercase(),
            suffix: var("TANGENT_LAUNCH_NAME_SUFFIX").unwrap_or_else(|| "-tangent".into()).to_ascii_lowercase(),
            google: GoogleConfig::from_env(),
            image: var("TANGENT_LAUNCH_IMAGE").unwrap_or_else(|| DEFAULT_IMAGE.into()),
            aws_template_url: var("TANGENT_LAUNCH_AWS_TEMPLATE_URL"),
            railway: var("TANGENT_LAUNCH_RAILWAY_CLIENT_ID").zip(var("TANGENT_LAUNCH_RAILWAY_CLIENT_SECRET")),
            endpoints: Endpoints::default(),
        })
    }

    /// The wizard runs only with an address account and a sign-in to vouch with.
    pub fn enabled(&self) -> bool {
        self.cloudflare.is_some() && self.google.is_some()
    }

    /// `northwind` → `northwind-tangent.example.com`.
    pub fn shared_host(&self, slug: &str) -> String {
        format!("{slug}{}.{}", self.suffix, self.shared_domain)
    }
}

/// Reports whether a team server answers at its address (`/api/health`), for Ready.
pub type Probe = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;
/// Waits between polls of a long-running cloud operation (tests wait for nothing).
pub type Sleeper = Arc<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Everything a launch host needs besides its database.
#[derive(Clone)]
pub struct HostSetup {
    pub config: Arc<HostConfig>,
    /// Ready notices and every team server's relayed mail go out through this.
    pub mailer: Arc<Mailer>,
    pub keys: Arc<relay::Keys>,
    pub probe: Probe,
    pub sleep: Sleeper,
    /// Six lowercase letters and digits that end a Google Cloud project id.
    pub suffix: Arc<dyn Fn() -> String + Send + Sync>,
}

impl HostSetup {
    pub fn new(config: HostConfig, mailer: Mailer, keys: relay::Keys) -> Self {
        HostSetup {
            config: Arc::new(config),
            mailer: Arc::new(mailer),
            keys: Arc::new(keys),
            probe: Arc::new(|url| Box::pin(orchestrator::default_probe(url))),
            sleep: Arc::new(|d| Box::pin(tokio::time::sleep(d))),
            suffix: Arc::new(targets::gcp::random_suffix),
        }
    }

    pub fn from_env(public_url: &str) -> Option<Self> {
        let config = HostConfig::from_env(public_url)?;
        Some(Self::new(config, Mailer::from_env(), relay::Keys::from_env()))
    }
}

/// A launch host's routes and background work share this.
#[derive(Clone)]
pub struct LaunchHost {
    pub store: Arc<Store>,
    pub setup: HostSetup,
    /// Per-key request times for the claim and mail relay limits.
    pub limits: Arc<Mutex<std::collections::HashMap<String, Vec<i64>>>>,
}

impl LaunchHost {
    pub fn new(store: Arc<Store>, setup: HostSetup) -> Self {
        LaunchHost { store, setup, limits: Default::default() }
    }

    pub fn config(&self) -> &HostConfig {
        &self.setup.config
    }

    /// True when `key` has made fewer than `max` requests in the last `window_ms`; counts this one.
    pub fn take(&self, key: &str, max: usize, window_ms: i64) -> bool {
        let now = self.store.now_ms();
        let mut all = self.limits.lock().unwrap_or_else(|e| e.into_inner());
        let seen = all.entry(key.to_string()).or_default();
        seen.retain(|t| now - *t < window_ms);
        if seen.len() >= max {
            return false;
        }
        seen.push(now);
        true
    }
}

/// The launch host's routes: the wizard, the installers, the claim, and the sign-in and mail
/// relays.
pub fn routes(host: LaunchHost) -> Router {
    Router::new().merge(wizard::routes()).merge(relay::routes()).merge(orchestrator::routes()).with_state(host)
}

/// Follows launches in flight while the launch host runs: every 10 seconds.
pub fn spawn_ticker(host: LaunchHost) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(10));
        loop {
            every.tick().await;
            orchestrator::tick(&host).await;
        }
    });
}

pub fn migrate(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    store::migrate(conn)
}

/// Where this server's "On a server of its own" goes: itself when it is a launch host, the
/// launch host that started it, or `TANGENT_LAUNCHER_URL`.
pub fn launcher_url(public_url: &str) -> Option<String> {
    if truthy("TANGENT_LAUNCH_HOST") {
        return Some(public_url.trim_end_matches('/').to_string());
    }
    var("TANGENT_LAUNCH_URL").or_else(|| var("TANGENT_LAUNCHER_URL")).map(|u| u.trim_end_matches('/').to_string())
}
