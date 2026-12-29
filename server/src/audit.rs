//! The audit log: who did what to access, members and workspace settings, from which address.
//!
//! - Events are kept 90 days in `audit_events` (server-side, never synced).
//! - Owners read them with `GET /api/audit` (filters: `type`, `actor`, `since`, `until`,
//!   `before`, `limit`) and list the event types with `GET /api/audit/types`.
//! - Owners can stream every event to one endpoint (`PUT /api/audit/stream`): each is POSTed as
//!   JSON, signed like webhooks (`compat::webhooks::sign`, HMAC-SHA256 hex of the body) in
//!   `Tangent-Signature`, in order, retried until it is accepted.
//!
//! The actor's address is the socket peer, or, when the peer is a proxy the operator trusts
//! (`TANGENT_TRUSTED_PROXIES`), the address that proxy forwarded (`resolve_client`); the country
//! comes only from a trusted proxy's header (`CF-IPCountry` or `X-Country-Code`), since Tangent
//! ships no geo-IP database.

use crate::auth::{error, internal, json_body, reply};
use crate::store::Store;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::get;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use tokio::sync::Notify;

pub const RETENTION_DAYS: i64 = 90;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Every event type the log records, with what it means.
pub const EVENT_TYPES: &[(&str, &str)] = &[
    ("auth.signin", "Signed in by email code, email link, invite, passkey or Google"),
    ("launch.created", "Launch host: someone started a launch in the wizard (Team)"),
    ("launch.started", "Launch host: a launch's address was set up and its server started"),
    ("launch.claimed", "Launch host: a team server claimed its launch code and got its settings"),
    ("launch.ready", "Launch host: a launched team server answered at its address"),
    ("launch.failed", "Launch host: a launch stopped, with the reason the person saw"),
    ("launch.relay_signin", "Launch host: someone signed in to a launched team server through its sign-in relay"),
    ("launch.applied", "Team server: the launch's workspace settings were applied on first start"),
    ("auth.signout", "Signed out everywhere: every session of the person ended"),
    ("auth.session_revoked", "A person revoked one of their sessions, or all but the current one"),
    ("auth.passkey_added", "A passkey was added to an account"),
    ("auth.passkey_removed", "A passkey was removed from an account"),
    ("security.ip_allowlist_changed", "The IP allowlist was changed or turned off"),
    // Enterprise identity (identity/): SAML, domains, login methods, SCIM, MCP sign-in.
    ("security.login_methods_changed", "Allowed sign-in methods, single sign-on or other domains were changed"),
    ("security.idp_added", "A SAML identity provider was added"),
    ("security.idp_changed", "A SAML identity provider's name or metadata was changed"),
    ("security.idp_removed", "A SAML identity provider was removed"),
    ("security.domain_added", "An email domain was added for claiming"),
    ("security.domain_changed", "A claimed domain was tied to another identity provider"),
    ("security.domain_verified", "An email domain was claimed by its DNS TXT record"),
    ("security.domain_removed", "A domain claim was removed"),
    ("security.mcp_auth_changed", "Enterprise-managed MCP sign-in was turned on, off or changed"),
    ("auth.mcp_managed_sign_in", "An AI client connected to MCP with an identity provider or AI vendor assertion"),
    ("scim.enabled", "SCIM provisioning was turned on"),
    ("scim.disabled", "SCIM provisioning was turned off and every linked team and role group unlinked"),
    ("scim.settings_changed", "SCIM role group names or default teams were changed"),
    ("scim.token_generated", "A new SCIM token was generated"),
    ("scim.override_on", "The manual suspension override was turned on"),
    ("scim.override_off", "The manual suspension override was turned off"),
    ("scim.user_provisioned", "The identity provider created a person"),
    ("scim.user_updated", "The identity provider changed a person's name, email, username or picture"),
    ("scim.user_suspended", "The identity provider suspended a person"),
    ("scim.user_reactivated", "The identity provider reactivated a person"),
    ("scim.role_changed", "A role group changed a person's role"),
    ("scim.role_group_linked", "A directory group was linked as a role group"),
    ("scim.role_group_unlinked", "A role group was deleted in the identity provider"),
    ("scim.team_linked", "A team was linked to a pushed directory group"),
    ("scim.team_unlinked", "A team stopped syncing with its directory group"),
    ("scim.team_mapping_changed", "A team's SCIM group mapping was changed"),
    ("scim.guest_unlinked", "A guest was taken out of the identity provider's management"),
    ("auth.credentials_revoked", "API tokens, OAuth grants and inbound tokens of a person were revoked"),
    ("member.invited", "Someone was invited"),
    ("member.invite_revoked", "An invite was revoked"),
    ("member.invite_team_added", "An imported team was added to an invite"),
    ("member.joined", "An invite was accepted"),
    ("member.role_changed", "A person's role changed"),
    ("member.suspended", "A person was suspended"),
    ("member.reactivated", "A suspended or departed person was reactivated"),
    ("member.removed", "A person was removed from the workspace"),
    ("member.left", "A person left the workspace"),
    ("team.created", "A team was created"),
    ("team.deleted", "A team was deleted"),
    ("team.privacy_changed", "A team was made private or public"),
    ("team.member_added", "A person was added to a team"),
    ("team.member_removed", "A person was removed from a team"),
    ("workspace.permissions_changed", "Workspace permissions changed"),
    ("workspace.import", "Issues were imported from another tool"),
    ("workspace.import_undone", "An import was undone"),
    ("workspace.export", "Issues or an admin table were exported as CSV"),
    ("workspace.export_downloaded", "An emailed issue export was downloaded"),
    ("analytics_feed.enabled", "An admin turned on the spreadsheet analytics feed"),
    ("analytics_feed.disabled", "An admin turned off the spreadsheet analytics feed"),
    ("analytics_feed.refreshed", "An admin refreshed the spreadsheet analytics feed now"),
    ("analytics_feed.rotated", "An admin gave the spreadsheet analytics feed a new secret address"),
    ("api_key.created", "A personal API key was created"),
    ("integration.inbound_token_created", "An inbound token was created"),
    ("integration.inbound_token_revoked", "An inbound token was revoked"),
    ("audit.stream_changed", "The audit log stream was set up, changed or removed"),    ("api_key.revoked", "A personal API key was revoked"),
    ("api_key.revoked_all", "All of a person's API keys were revoked"),
    ("account.email_changed", "A person changed their email address"),
    ("account.identity_linked", "A person connected an outside account (such as GitHub) to their profile"),
    ("account.identity_unlinked", "A person disconnected an outside account from their profile"),
    ("account.signing_key_created", "A person made a commit signing key for coding sessions (a new one replaces the old)"),
    ("account.signing_key_removed", "A person removed their commit signing key"),
    ("workspace.pr_guides_changed", "Pull request guides were switched on or off, or their model changed"),
    ("workspace.signed_commits_changed", "Signed commits for coding sessions were required or no longer required"),
    ("oauth.app_created", "An OAuth app was created"),
    ("oauth.app_updated", "An OAuth app was changed"),
    ("oauth.app_issue_action_used", "Someone used an installed app's action from an issue's sidebar"),
    ("oauth.app_deleted", "An OAuth app was deleted"),
    ("oauth.app_installed", "An OAuth app was installed for the workspace"),
    ("oauth.app_uninstalled", "An OAuth app was uninstalled from the workspace"),
    ("oauth.authorized", "A person authorized an OAuth app"),
    ("oauth.authorization_revoked", "A person revoked an OAuth app's access"),
    ("oauth.client_registered", "An MCP client registered itself"),
    ("oauth.listing_submitted", "An OAuth app was submitted to the integrations directory"),
    ("oauth.secret_rotated", "An OAuth app's client secret was rotated"),
    ("oauth.webhook_secret_rotated", "An OAuth app's webhook signing secret was rotated"),
    ("agent.changed", "An agent was paused, resumed, or opened or closed to other people's tasks"),
    ("agent.reach_changed", "Where an agent may act (teams, workspace) was changed"),
    ("workspace.mcp_connectors_changed", "MCP connectors were switched on or off, or limited to the connector directory"),
    ("mcp_connector.added", "An MCP connector was added to the workspace directory or shared with a team"),
    ("mcp_connector.removed", "An MCP connector was removed from the workspace directory or a team"),
    ("mcp_connector.account_connected", "A person connected their account to an MCP connector"),
    ("mcp_connector.account_disconnected", "A person disconnected their account from an MCP connector"),
    ("automation.tool_call_approved", "An automation's MCP tool call was approved"),
    ("automation.tool_call_denied", "An automation's MCP tool call was denied"),
    ("team.agent_guidance_changed", "A team's guidance for agents was changed"),
    ("team.triage_ai_settings_changed", "A team's triage suggestion settings (opt-out, scope, behaviour per property, guidance) were changed"),
    ("team.agent_skill_created", "A team agent skill was created"),
    ("team.agent_skill_changed", "A team agent skill was changed"),
    ("team.agent_skill_deleted", "A team agent skill was deleted"),
    ("team.agent_skill_shared", "A team agent skill was shared with the workspace"),
    ("team.agent_skill_unshared", "A team agent skill stopped being shared"),
    ("workspace.agent_guidance_changed", "The workspace guidance for agents was changed"),
    ("workspace.agent_settings_changed", "Workspace agent settings were changed"),
    ("workspace.triage_ai_similarity_changed", "How similar issues are found for duplicate detection was changed (an embeddings model, or wording)"),
    ("workspace.triage_ai_settings_changed", "Triage suggestions were switched on or off for the workspace, or its guidance changed"),
    ("automation.owner_changed", "An automation's owner changed"),
    ("automation.edited_keeping_owner", "An automation was edited by someone other than its owner, who stayed the owner"),
    ("automation.moved", "An automation was moved between the workspace and a team"),
    ("automation.webhook_secret_rotated", "An automation's inbound webhook secret was rotated"),
    ("automation.webhook_secret_revoked", "An automation's inbound webhook secret was revoked"),
    ("workspace.automations_settings_changed", "Workspace automation settings were changed"),
    ("workspace.slack_automations_changed", "Slack access for the agent and automations was changed"),
    ("asks.token_created", "An Asks channel token was created"),
    ("asks.token_revoked", "An Asks channel token was revoked"),
    ("asks.slack_options_changed", "The Slack options of Asks were changed (auto-join, the Asks bot, outside people's actions, customer picker, unfurls)"),
    ("asks.slack_channel_configured", "A Slack channel got an Asks configuration of its own"),
    ("asks.slack_channel_options_changed", "A Slack Asks channel's emoji, requester pings or customer were changed"),
    ("asks.email_address_created", "An Asks intake email address was created"),
    ("asks.email_address_deleted", "An Asks intake email address was deleted"),
    ("asks.sender_domain_verified", "An Asks reply sender domain passed its DNS checks"),
    ("asks.portal_saml_configured", "The Asks portal's SAML identity provider was set"),
    ("asks.portal_domain_verified", "The Asks portal's custom domain was verified"),
    ("integration.inbound_secret_rotated", "An inbound address's signing secret was replaced"),
    ("integration.intake_email_enabled", "A team's intake email address was turned on"),
    ("integration.intake_email_disabled", "A team's intake email address was turned off"),
    ("integration.github_host_saved", "A GitHub Enterprise host was added or changed"),
    ("integration.github_host_removed", "A GitHub Enterprise host was removed"),
    ("integration.github_autolinks", "GitHub autolinks for issue identifiers were set up or changed"),
    ("integration.gitlab_connected", "GitLab was connected, or its token or webhook secret changed"),
    ("integration.gitlab_disconnected", "GitLab was disconnected"),
    ("integration.gitlab_settings_changed", "GitLab linkback settings were changed"),
    ("integration.gitlab_autolinks", "A GitLab project's issue tracker was pointed at Tangent"),
    ("integration.origin_enabled", "The Origin integration was enabled or its app changed"),
    ("integration.origin_disabled", "The Origin integration was turned off"),
    ("integration.origin_settings_changed", "Origin linkback settings were changed"),
    ("integration.gong_connected", "Gong was connected for call intake"),
    ("integration.gong_settings_changed", "Gong recording intake, its team, routing guidance or participant mentions were changed"),
    ("integration.gong_disconnected", "Gong was disconnected"),
    ("integration.google_sheets_connected", "A Google account was connected for the Google Sheets export"),
    ("integration.google_sheets_settings_changed", "The project or initiative spreadsheets of the Google Sheets export were switched on or off"),
    ("integration.google_sheets_refreshed", "An admin updated the Google Sheets export now"),
    ("integration.google_sheets_disconnected", "The Google Sheets export was disconnected"),
    ("integration.figma_connected", "Figma was connected for previews of Figma links, by sign-in or a personal access token"),
    ("integration.figma_disconnected", "Figma was disconnected"),
    ("integration.doop_hosts_changed", "The list of Doop servers whose canvas and frame links preview was changed"),
    ("integration.airbyte_enabled", "The Airbyte export was turned on or its key regenerated"),
    ("integration.airbyte_disabled", "The Airbyte export was turned off and its key revoked"),
    ("integration.support_connected", "Zendesk, Intercom or Front was connected"),
    ("integration.support_disconnected", "Zendesk, Intercom or Front was disconnected"),
    ("integration.support_settings_changed", "A support integration's reopen, note, AI drafting or template settings changed"),
    ("integration.monitoring_connected", "Sentry or a monitoring tool (Honeybadger, Spike, Flare, Rollbar, Datadog, Highlight) was connected"),
    ("integration.monitoring_disconnected", "Sentry or a monitoring tool was disconnected"),
    ("integration.monitoring_settings_changed", "A monitoring tool's status or comment write-back was switched on or off"),
    ("integration.sentry_installed", "Sentry installed the integration in an organization"),
    ("integration.sentry_uninstalled", "Sentry uninstalled the integration"),
    ("integration.github_issue_sync_changed", "A GitHub repository to team issue sync was added, changed or removed"),
    ("integration.jira_connected", "A Jira site was connected for sync"),
    ("integration.jira_disconnected", "A Jira site was disconnected"),
    ("integration.jira_webhook_changed", "A Jira site's webhook secret or JQL filter changed"),
    ("integration.jira_mapping_changed", "A Jira space to team mapping was added, changed or removed"),
    ("integration.jira_account_linked", "A person linked their Atlassian account"),
    ("integration.jira_account_unlinked", "A person unlinked their Atlassian account"),
    ("workspace.github_changed", "The GitHub connection was set up, changed or removed"),
    ("workspace.github_code_access", "Code access for the GitHub connection was changed"),
    ("workspace.coding_access_changed", "Coding agent access was changed for a GitHub organization"),
    ("workspace.codehost_changed", "Code host linking settings were changed"),
    ("reviews.request_reviewers", "Reviewers were requested on a pull request from Tangent"),
    ("workspace.updated", "Workspace name, URL or logo was changed"),
    ("workspace.domains_changed", "Approved email domains were changed"),
    ("workspace.invite_link_reset", "The workspace invite link was reset"),
    ("workspace.invite_link_disabled", "The workspace invite link was turned off"),
    ("workspace.announcement", "A workspace announcement was posted or cleared"),
    ("workspace.chat_webhook_changed", "The workspace chat webhook was changed"),
    ("workspace.home_changed", "The workspace home page was changed"),
    ("workspace.initiatives_changed", "Initiative settings were changed"),
    ("workspace.release_limit_changed", "Release settings were changed"),
    ("release_pipeline.key_created", "A release pipeline access key was generated"),
    ("release_pipeline.key_revoked", "A release pipeline access key was revoked"),
    ("workspace.update_reminders_changed", "Project and initiative update reminders were changed"),
    ("workspace.pulse_changed", "Update feed and update summary settings were changed"),
    ("workspace.deletion_requested", "Deleting the workspace was requested"),
    ("workspace.deletion_scheduled", "The workspace was scheduled for deletion"),
    ("workspace.deletion_cancelled", "A scheduled workspace deletion was cancelled"),
    ("workspace.environment_owners_changed", "A coding environment's owners were changed"),
    // Billing (SEC-18's subscription events): Tangent bills nothing, so its plan is the owner-set
    // AI spend limits (ai/limits.rs, BILL-03 and BILL-04).
    ("billing.limits_changed", "AI spend limits or their reset schedule were changed"),
    ("billing.limit_overrides_changed", "Spend limits of particular people or automations were set or returned to the default"),
];

/// Where a request came from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Origin {
    pub ip: Option<String>,
    pub country: Option<String>,
}

/// Headers the server sets for every request (`stamp_peer`); incoming copies are dropped first.
/// The client's address, as worked out from the socket peer and trusted proxies.
const PEER: &str = "x-tangent-peer";
/// The client's country, from a trusted proxy's `CF-IPCountry` or `X-Country-Code`.
const COUNTRY: &str = "x-tangent-country";
/// The host and scheme the client asked for, from a trusted proxy's `X-Forwarded-Host` and
/// `X-Forwarded-Proto` (`security::on_public_host`).
pub(crate) const FORWARDED_HOST: &str = "x-tangent-forwarded-host";
pub(crate) const FORWARDED_PROTO: &str = "x-tangent-forwarded-proto";
const STAMPED: [&str; 4] = [PEER, COUNTRY, FORWARDED_HOST, FORWARDED_PROTO];

/// Where a request came from, worked out from the socket peer and the proxies the operator
/// trusts (`TANGENT_TRUSTED_PROXIES`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Client {
    pub ip: Option<std::net::IpAddr>,
    /// Whether the request came through a trusted proxy (so its other forwarding headers count).
    pub via_proxy: bool,
}

/// An address in a forwarding header: `203.0.113.7`, `2001:db8::1`, `[2001:db8::1]:443` or
/// `203.0.113.7:51234`.
fn forwarded_ip(raw: &str) -> Option<std::net::IpAddr> {
    let raw = raw.trim().trim_matches('"');
    if let Ok(ip) = raw.parse() {
        return Some(ip);
    }
    if let Some(rest) = raw.strip_prefix('[') {
        return rest.split(']').next()?.parse().ok();
    }
    raw.parse::<std::net::SocketAddr>().ok().map(|a| a.ip())
}

/// The client of a request whose socket peer is `peer`:
///
/// - a peer that is not a trusted proxy is the client, whatever headers it sends;
/// - from a trusted proxy, `X-Forwarded-For` is read from the right (each proxy appends the
///   address it saw): the first entry that is not itself a trusted proxy is the client. An
///   entry that is not an address stops the walk with no client known. When every entry is a
///   trusted proxy, the leftmost one is the client;
/// - from a trusted proxy that sends no `X-Forwarded-For`, `X-Real-IP`, else the proxy itself.
///
/// No peer (a router served without `ConnectInfo`) means no client address, and no header is
/// believed.
pub fn resolve_client(peer: Option<std::net::IpAddr>, headers: &HeaderMap, trusted: &[crate::security::allowlist::Range]) -> Client {
    let is_trusted = |ip: std::net::IpAddr| trusted.iter().any(|r| r.contains(ip));
    let Some(peer) = peer else { return Client::default() };
    if !is_trusted(peer) {
        return Client { ip: Some(peer), via_proxy: false };
    }
    let entries: Vec<&str> = headers.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).map(str::trim).filter(|e| !e.is_empty()).collect();
    if entries.is_empty() {
        let real = headers.get("x-real-ip").and_then(|v| v.to_str().ok()).and_then(forwarded_ip);
        return Client { ip: Some(real.unwrap_or(peer)), via_proxy: true };
    }
    let mut leftmost = None;
    for entry in entries.iter().rev() {
        let Some(ip) = forwarded_ip(entry) else { return Client { ip: None, via_proxy: true } };
        if !is_trusted(ip) {
            return Client { ip: Some(ip), via_proxy: true };
        }
        leftmost = Some(ip);
    }
    Client { ip: leftmost, via_proxy: true }
}

/// The headers `stamp_peer` sets for a request from `peer` with these headers.
fn stamps(peer: Option<std::net::IpAddr>, headers: &HeaderMap, trusted: &[crate::security::allowlist::Range]) -> Vec<(&'static str, String)> {
    let client = resolve_client(peer, headers, trusted);
    // The nearest proxy's value: the last entry when proxies append.
    let last = |k: &str| headers.get_all(k).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).map(str::trim).filter(|v| !v.is_empty()).last().map(str::to_string);
    let mut stamp: Vec<(&'static str, String)> = vec![];
    if let Some(ip) = client.ip {
        stamp.push((PEER, ip.to_string()));
    }
    if client.via_proxy {
        let country = last("cf-ipcountry").or_else(|| last("x-country-code")).map(|c| c.to_uppercase()).filter(|c| c.len() == 2 && c != "XX" && c.chars().all(|ch| ch.is_ascii_alphabetic()));
        stamp.extend(country.map(|c| (COUNTRY, c)));
        let host = last("x-forwarded-host").filter(|h| h.len() <= 255 && h.chars().all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c)));
        stamp.extend(host.map(|h| (FORWARDED_HOST, h.to_ascii_lowercase())));
        let proto = last("x-forwarded-proto").map(|p| p.to_ascii_lowercase()).filter(|p| p == "https" || p == "http");
        stamp.extend(proto.map(|p| (FORWARDED_PROTO, p)));
    }
    stamp
}

/// Middleware: work out where the request came from (`resolve_client`) and record it in headers
/// handlers read through `Origin::from_headers` and `security::on_public_host`.
pub async fn stamp_peer(State(store): State<Arc<Store>>, mut req: Request, next: Next) -> Response {
    for h in STAMPED {
        req.headers_mut().remove(h);
    }
    let peer = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip());
    for (k, v) in stamps(peer, req.headers(), &store.trusted_proxies()) {
        if let Ok(v) = HeaderValue::from_str(&v) {
            req.headers_mut().insert(k, v);
        }
    }
    next.run(req).await
}

/// `TANGENT_TRUSTED_PROXIES`: addresses and CIDR ranges of the reverse proxies in front of the
/// server, comma- or space-separated. Unset or empty trusts none, loopback included. An entry
/// that is not an address or range is an error, so a typo doesn't silently trust nothing.
pub fn trusted_proxies_from_env() -> anyhow::Result<Vec<crate::security::allowlist::Range>> {
    let raw = std::env::var("TANGENT_TRUSTED_PROXIES").unwrap_or_default();
    raw.split([',', ' ', '\n', '\t'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| crate::security::allowlist::Range::parse(s).ok_or_else(|| anyhow::anyhow!("TANGENT_TRUSTED_PROXIES: `{s}` is not an IP address or a CIDR range such as 10.0.0.0/8")))
        .collect()
}

impl Origin {
    /// Where the request with these headers came from, as `stamp_peer` worked it out. Headers
    /// that never passed through `stamp_peer` carry no address.
    pub fn from_headers(headers: &HeaderMap) -> Self {
        let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        Origin { ip: h(PEER).filter(|i| i.len() <= 64), country: h(COUNTRY) }
    }
}

pub const TABLES: &str = r#"
CREATE TABLE IF NOT EXISTS audit_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  type TEXT NOT NULL,
  actor_id TEXT,
  actor_name TEXT,
  actor_email TEXT,
  ip TEXT,
  country TEXT,
  target_type TEXT,
  target_id TEXT,
  data TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  created_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS audit_events_time ON audit_events(created_ms);
CREATE INDEX IF NOT EXISTS audit_events_type ON audit_events(type, created_ms);

-- Workspace-wide settings that stay on the server (permissions, the audit stream).
CREATE TABLE IF NOT EXISTS workspace_settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
"#;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(TABLES)
}

pub fn setting(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM workspace_settings WHERE key = ?1", [key], |r| r.get(0)).optional()
}

pub fn set_setting(conn: &Connection, key: &str, value: Option<&str>) -> rusqlite::Result<()> {
    match value {
        Some(v) => conn.execute("INSERT INTO workspace_settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, v])?,
        None => conn.execute("DELETE FROM workspace_settings WHERE key = ?1", [key])?,
    };
    Ok(())
}

static WAKE: LazyLock<Notify> = LazyLock::new(Notify::new);

/// Record one event. `target` is (type, id). Drops events older than the retention window.
pub fn log(conn: &Connection, origin: &Origin, now_ms: i64, kind: &str, actor: Option<&str>, target: Option<(&str, &str)>, data: Json) -> rusqlite::Result<()> {
    let who: Option<(String, Option<String>)> = match actor.filter(|a| !a.is_empty()) {
        Some(a) => conn.query_row("SELECT name, email FROM users WHERE id = ?1", [a], |r| Ok((r.get(0)?, r.get(1)?))).optional()?,
        None => None,
    };
    conn.execute(
        "INSERT INTO audit_events (type, actor_id, actor_name, actor_email, ip, country, target_type, target_id, data, created_at, created_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            kind,
            actor.filter(|a| !a.is_empty()),
            who.as_ref().map(|w| w.0.clone()),
            who.and_then(|w| w.1),
            origin.ip,
            origin.country,
            target.map(|t| t.0),
            target.map(|t| t.1),
            data.to_string(),
            crate::time::format_ts(now_ms),
            now_ms
        ],
    )?;
    conn.execute("DELETE FROM audit_events WHERE created_ms < ?1", [now_ms - RETENTION_DAYS * DAY_MS])?;
    WAKE.notify_one();
    Ok(())
}

/// Audit events for synced writes: teams created, deleted or switched private, and people
/// added to or removed from teams. Called from `access::after_write`.
pub(crate) fn after_write(
    tx: &rusqlite::Transaction<'_>,
    ctx: &crate::store::Ctx<'_>,
    m: &crate::store::Mutation,
    entity: &crate::schema::Entity,
    before: Option<&Json>,
) -> rusqlite::Result<()> {
    let after = crate::store::read_row(tx, entity, &m.id)?;
    let actor = Some(ctx.actor_id).filter(|a| !a.is_empty());
    let (o, now) = (&ctx.origin, ctx.now_ms);
    match (entity.name, before, after.as_ref()) {
        ("teams", None, Some(a)) => log(tx, o, now, "team.created", actor, Some(("team", &m.id)), json!({ "key": a["key"], "name": a["name"], "private": a["private"] }))?,
        ("teams", Some(b), None) => log(tx, o, now, "team.deleted", actor, Some(("team", &m.id)), json!({ "key": b["key"], "name": b["name"] }))?,
        ("teams", Some(b), Some(a)) if b["private"] != a["private"] => {
            log(tx, o, now, "team.privacy_changed", actor, Some(("team", &m.id)), json!({ "key": a["key"], "private": a["private"] }))?
        }
        ("team_members", None, Some(a)) => {
            log(tx, o, now, "team.member_added", actor, Some(("team", a["team_id"].as_str().unwrap_or_default())), json!({ "user_id": a["user_id"] }))?
        }
        ("team_members", Some(b), None) => {
            log(tx, o, now, "team.member_removed", actor, Some(("team", b["team_id"].as_str().unwrap_or_default())), json!({ "user_id": b["user_id"] }))?
        }
        _ => {}
    }
    Ok(())
}

fn event_json(row: &rusqlite::Row<'_>) -> rusqlite::Result<Json> {
    let data: String = row.get("data")?;
    Ok(json!({
        "id": row.get::<_, i64>("id")?,
        "type": row.get::<_, String>("type")?,
        "actor": row.get::<_, Option<String>>("actor_id")?.map(|id| json!({
            "id": id,
            "name": row.get::<_, Option<String>>("actor_name").ok().flatten(),
            "email": row.get::<_, Option<String>>("actor_email").ok().flatten(),
        })),
        "ip": row.get::<_, Option<String>>("ip")?,
        "country": row.get::<_, Option<String>>("country")?,
        "target": row.get::<_, Option<String>>("target_type")?.map(|t| json!({ "type": t, "id": row.get::<_, Option<String>>("target_id").ok().flatten() })),
        "data": serde_json::from_str::<Json>(&data).unwrap_or(json!({})),
        "created_at": row.get::<_, String>("created_at")?,
    }))
}

// ---- routes ------------------------------------------------------------------------------

pub fn router(store: Arc<Store>) -> Router {
    Router::new()
        .route("/api/audit", get(list))
        .route("/api/audit/types", get(types))
        .route("/api/audit/stream", get(stream_get).put(stream_put).delete(stream_delete))
        .with_state(store)
}

/// The signed-in owner, or 401/403.
fn owner(store: &Store, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::auth::signed_in(store, headers)?;
    match store.with_conn(|c| crate::auth::role_of(c, &user)) {
        Ok(Some(r)) if r == "owner" => Ok(user),
        Ok(_) => Err(error(StatusCode::FORBIDDEN, "only workspace owners can see the audit log")),
        Err(e) => Err(internal(e)),
    }
}

/// `YYYY-MM-DD` or a full timestamp, as epoch ms.
fn parse_time(s: &str, end_of_day: bool) -> Option<i64> {
    if s.len() == 10 {
        let ms = crate::time::parse_ts(&format!("{s}T00:00:00.000Z"))?;
        return Some(if end_of_day { ms + DAY_MS - 1 } else { ms });
    }
    crate::time::parse_ts(s)
}

/// `GET /api/audit?type=member.,auth.signin&exclude=auth.signin&actor=<id or email>&since=&until=&before=<id>&limit=`
/// (owners). `type` and `exclude` take exact types or prefixes ending in `.`. Newest first; `next` is the
/// `before` for the following page.
async fn list(State(store): State<Arc<Store>>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Err(r) = owner(&store, &headers) {
        return r;
    }
    let now = store.now_ms();
    let mut sql = String::from("SELECT * FROM audit_events WHERE created_ms >= ?");
    let mut args: Vec<rusqlite::types::Value> = vec![(now - RETENTION_DAYS * DAY_MS).into()];
    if let Some(types) = q.get("type").filter(|t| !t.trim().is_empty()) {
        let mut ors = vec![];
        for t in types.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            if let Some(prefix) = t.strip_suffix('.') {
                ors.push("type LIKE ? ESCAPE '\\'");
                args.push(format!("{}.%", prefix.replace('%', "\\%").replace('_', "\\_")).into());
            } else {
                ors.push("type = ?");
                args.push(t.to_string().into());
            }
        }
        sql.push_str(&format!(" AND ({})", ors.join(" OR ")));
    }
    // `exclude`: types or prefixes to leave out, such as `auth.signin` to hide sign-ins.
    if let Some(types) = q.get("exclude").filter(|t| !t.trim().is_empty()) {
        for t in types.split(',').map(str::trim).filter(|t| !t.is_empty()) {
            if let Some(prefix) = t.strip_suffix('.') {
                sql.push_str(" AND type NOT LIKE ? ESCAPE '\\'");
                args.push(format!("{}.%", prefix.replace('%', "\\%").replace('_', "\\_")).into());
            } else {
                sql.push_str(" AND type != ?");
                args.push(t.to_string().into());
            }
        }
    }
    if let Some(actor) = q.get("actor").filter(|a| !a.trim().is_empty()) {
        sql.push_str(" AND (actor_id = ? OR lower(actor_email) = lower(?))");
        args.push(actor.trim().to_string().into());
        args.push(actor.trim().to_string().into());
    }
    for (key, op, end) in [("since", ">=", false), ("until", "<=", true)] {
        if let Some(v) = q.get(key).filter(|v| !v.is_empty()) {
            let Some(ms) = parse_time(v, end) else { return error(StatusCode::BAD_REQUEST, format!("{key} must be a date (YYYY-MM-DD) or a timestamp")) };
            sql.push_str(&format!(" AND created_ms {op} ?"));
            args.push(ms.into());
        }
    }
    if let Some(before) = q.get("before").and_then(|b| b.parse::<i64>().ok()) {
        sql.push_str(" AND id < ?");
        args.push(before.into());
    }
    let limit = q.get("limit").and_then(|l| l.parse::<i64>().ok()).unwrap_or(100).clamp(1, 500);
    sql.push_str(" ORDER BY id DESC LIMIT ?");
    args.push((limit + 1).into());
    let found = store.with_conn(|c| -> rusqlite::Result<Vec<Json>> {
        let mut stmt = c.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), event_json)?;
        rows.collect()
    });
    match found {
        Ok(mut events) => {
            let more = events.len() as i64 > limit;
            events.truncate(limit as usize);
            let next = if more { events.last().map(|e| e["id"].clone()) } else { None };
            reply(StatusCode::OK, json!({ "events": events, "next": next, "retention_days": RETENTION_DAYS }))
        }
        Err(e) => internal(e),
    }
}

/// `GET /api/audit/types` (owners).
async fn types(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    if let Err(r) = owner(&store, &headers) {
        return r;
    }
    let types: Vec<Json> = EVENT_TYPES.iter().map(|(t, d)| json!({ "type": t, "description": d })).collect();
    reply(StatusCode::OK, json!({ "types": types }))
}

fn stream_state(c: &Connection) -> rusqlite::Result<Json> {
    let url = setting(c, "audit_stream_url")?;
    let seq: i64 = setting(c, "audit_stream_seq")?.and_then(|s| s.parse().ok()).unwrap_or(0);
    let pending: i64 = c.query_row("SELECT COUNT(*) FROM audit_events WHERE id > ?1", [seq], |r| r.get(0))?;
    Ok(json!({
        "url": url,
        "enabled": url.is_some(),
        "delivered_through": seq,
        "pending": if url.is_some() { pending } else { 0 },
        "last_error": setting(c, "audit_stream_error")?,
    }))
}

/// `GET /api/audit/stream` (owners): where events stream to, and how far delivery got.
async fn stream_get(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    if let Err(r) = owner(&store, &headers) {
        return r;
    }
    match store.with_conn(stream_state) {
        Ok(s) => reply(StatusCode::OK, s),
        Err(e) => internal(e),
    }
}

/// `PUT /api/audit/stream` `{url, rotate_secret?}` (owners). The signing secret is returned
/// when it is created or rotated, and never again. Streaming starts with the next event.
async fn stream_put(State(store): State<Arc<Store>>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match owner(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let input = match json_body(&body, "send a JSON object with `url`") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let Some(url) = input.get("url").and_then(Json::as_str).map(str::trim).filter(|u| u.starts_with("https://") || u.starts_with("http://")) else {
        return error(StatusCode::BAD_REQUEST, "url must be an http(s) address");
    };
    // Never a host inside the server's network (unless the operator allows it).
    if let Err(e) = crate::outbound::guard(&store, url).await {
        return error(StatusCode::BAD_REQUEST, format!("url can't be used: {e}"));
    }
    let rotate = input.get("rotate_secret").and_then(Json::as_bool).unwrap_or(false);
    let origin = Origin::from_headers(&headers);
    let now = store.now_ms();
    let result = store.with_conn(|c| -> rusqlite::Result<(Json, Option<String>)> {
        let tx = c.unchecked_transaction()?;
        let new_secret = if rotate || setting(&tx, "audit_stream_secret")?.is_none() {
            let s = crate::auth::secret("tangent_audit_");
            set_setting(&tx, "audit_stream_secret", Some(&s))?;
            Some(s)
        } else {
            None
        };
        if setting(&tx, "audit_stream_url")?.is_none() {
            let max: i64 = tx.query_row("SELECT COALESCE(MAX(id), 0) FROM audit_events", [], |r| r.get(0))?;
            set_setting(&tx, "audit_stream_seq", Some(&max.to_string()))?;
        }
        set_setting(&tx, "audit_stream_url", Some(url))?;
        set_setting(&tx, "audit_stream_error", None)?;
        log(&tx, &origin, now, "audit.stream_changed", Some(&actor), None, json!({ "url": url, "secret_rotated": new_secret.is_some() }))?;
        tx.commit()?;
        Ok((stream_state(c)?, new_secret))
    });
    match result {
        Ok((mut state, secret)) => {
            if let Some(s) = secret {
                state["secret"] = json!(s);
            }
            reply(StatusCode::OK, state)
        }
        Err(e) => internal(e),
    }
}

/// `DELETE /api/audit/stream` (owners).
async fn stream_delete(State(store): State<Arc<Store>>, headers: HeaderMap) -> Response {
    let actor = match owner(&store, &headers) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let origin = Origin::from_headers(&headers);
    let now = store.now_ms();
    let result = store.with_conn(|c| -> rusqlite::Result<()> {
        for k in ["audit_stream_url", "audit_stream_secret", "audit_stream_seq", "audit_stream_error"] {
            set_setting(c, k, None)?;
        }
        log(c, &origin, now, "audit.stream_changed", Some(&actor), None, json!({ "url": null }))
    });
    match result {
        Ok(()) => axum::response::IntoResponse::into_response(StatusCode::NO_CONTENT),
        Err(e) => internal(e),
    }
}

// ---- streaming ---------------------------------------------------------------------------

/// The payload POSTed for one event.
fn stream_payload(event: &Json) -> Json {
    json!({ "type": "AuditEntry", "action": event["type"], "entry": event })
}

/// Deliver pending events, in order, until one fails. Returns how many were delivered.
async fn deliver_pending(store: &Store, timeout: std::time::Duration) -> usize {
    let mut delivered = 0;
    loop {
        let next = store.with_conn(|c| -> rusqlite::Result<Option<(String, String, Json)>> {
            let (Some(url), Some(secret)) = (setting(c, "audit_stream_url")?, setting(c, "audit_stream_secret")?) else { return Ok(None) };
            let seq: i64 = setting(c, "audit_stream_seq")?.and_then(|s| s.parse().ok()).unwrap_or(0);
            let event = c.query_row("SELECT * FROM audit_events WHERE id > ?1 ORDER BY id LIMIT 1", [seq], event_json).optional()?;
            Ok(event.map(|e| (url, secret, e)))
        });
        let Ok(Some((url, secret, event))) = next else { return delivered };
        let id = event["id"].as_i64().unwrap_or_default();
        let body = serde_json::to_vec(&stream_payload(&event)).unwrap_or_default();
        let ts = crate::time::system_ms();
        // Checked at each delivery (DNS can change) and pinned to the checked address; only the
        // status of a failure is kept, never what the receiver answered.
        let failure = match crate::outbound::guard(store, &url).await {
            Err(e) => Some(format!("not sent: {e}")),
            Ok((host, addr)) => {
                let client = crate::outbound::pinned_client(&host, addr, timeout);
                let result = client
                    .post(&url)
                    .header("Content-Type", "application/json; charset=utf-8")
                    .header("User-Agent", "Tangent-Audit/1")
                    .header("Tangent-Delivery", id.to_string())
                    .header("Tangent-Timestamp", ts.to_string())
                    .header("Tangent-Signature", crate::compat::webhooks::sign(&secret, &body))
                    .body(body)
                    .send()
                    .await;
                match result {
                    Ok(r) if r.status().is_success() => None,
                    Ok(r) => Some(format!("the server answered HTTP {}", r.status().as_u16())),
                    Err(e) if e.is_timeout() => Some("the server did not answer in time".into()),
                    Err(_) => Some("the server could not be reached".into()),
                }
            }
        };
        let saved = store.with_conn(|c| match &failure {
            // Only advance if the stream still points where we delivered.
            None if setting(c, "audit_stream_url")?.as_deref() == Some(url.as_str()) => {
                set_setting(c, "audit_stream_seq", Some(&id.to_string()))?;
                set_setting(c, "audit_stream_error", None)
            }
            None => Ok(()),
            Some(err) => set_setting(c, "audit_stream_error", Some(err)),
        });
        if failure.is_some() || saved.is_err() {
            tracing::warn!(event = id, "audit stream delivery failed: {failure:?}");
            return delivered;
        }
        delivered += 1;
    }
}

/// Start the audit stream: wakes on every new event (and every few seconds, to retry).
pub fn spawn_stream(store: Arc<Store>, timeout: std::time::Duration) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut backoff = 1u64;
        loop {
            let failed_before = store.with_conn(|c| setting(c, "audit_stream_error")).ok().flatten().is_some();
            deliver_pending(&store, timeout).await;
            let failing = store.with_conn(|c| setting(c, "audit_stream_error")).ok().flatten().is_some();
            backoff = if failing && failed_before { (backoff * 2).min(60) } else { 1 };
            let wait = if failing { backoff } else { 5 };
            tokio::select! {
                _ = WAKE.notified(), if !failing => {}
                _ = tokio::time::sleep(std::time::Duration::from_secs(wait)) => {}
            }
        }
    })
}
