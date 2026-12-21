//! The launch host's side of a team's address, on the operator's Cloudflare account
//! (`TANGENT_LAUNCH_CLOUDFLARE_*`): one remotely managed tunnel per team, its shared name
//! `<slug><suffix>.<shared domain>` routed to it, and for a team that brings its own domain a
//! Cloudflare for SaaS custom hostname on the shared zone, which the team points at the shared
//! name with one CNAME. The team server runs `cloudflared` with the tunnel's token (`team.rs`).
//!
//! Assumes (Cloudflare API v4, as documented, Dec 2026): `GET/POST /accounts/{a}/cfd_tunnel`,
//! `PUT .../cfd_tunnel/{id}/configurations`, `GET .../cfd_tunnel/{id}/token` (the run token as
//! `result`), `GET/POST/PUT /zones/{z}/dns_records`, `GET/POST /zones/{z}/custom_hostnames` and
//! `GET .../custom_hostnames/{id}`; every answer in the `{success, errors, result}` envelope.
//! The token needs Account · Cloudflare Tunnel · Edit, Zone · DNS · Edit, and Zone · SSL and
//! Certificates · Edit on the shared zone.

use super::http::{self, Body, Reply};
use super::{CloudflareSettings, LaunchHost};
use crate::outbound::OutboundError;
use serde_json::{Value as Json, json};

/// The port a team server listens on inside its container.
pub const TEAM_PORT: u16 = 7878;

pub struct Cloudflare<'a> {
    host: &'a LaunchHost,
    cf: &'a CloudflareSettings,
}

pub fn client(host: &LaunchHost) -> Option<Cloudflare<'_>> {
    host.config().cloudflare.as_ref().map(|cf| Cloudflare { host, cf })
}

fn enc(s: &str) -> String {
    crate::compat::oauth::encode(s)
}

impl Cloudflare<'_> {
    async fn call(&self, method: &str, path: &str, body: Option<Json>) -> Result<Json, OutboundError> {
        let url = format!("{}{path}", self.host.config().endpoints.cloudflare);
        let reply: Reply = http::call(&self.host.store, method, &url, &[http::bearer(&self.cf.token)], body.map(Body::Json).unwrap_or(Body::None)).await?;
        if !reply.ok() || reply.body["success"] != json!(true) {
            return Err(reply.error());
        }
        Ok(reply.body["result"].clone())
    }

    /// A tunnel whose ingress Cloudflare keeps (`config_src: cloudflare`), named after the launch
    /// so a launch started again finds it.
    pub async fn create_tunnel(&self, name: &str) -> Result<String, OutboundError> {
        let a = &self.cf.account_id;
        let existing = self.call("GET", &format!("/accounts/{a}/cfd_tunnel?name={}&is_deleted=false", enc(name)), None).await?;
        if let Some(t) = existing.as_array().and_then(|l| l.iter().find(|t| t["name"] == name && t["deleted_at"].is_null())) {
            return Ok(t["id"].as_str().unwrap_or_default().to_string());
        }
        let made = self.call("POST", &format!("/accounts/{a}/cfd_tunnel"), Some(json!({ "name": name, "config_src": "cloudflare" }))).await?;
        made["id"].as_str().map(str::to_string).ok_or_else(http::unreachable)
    }

    /// Every name the team answers at goes to the server in its container; anything else is a 404.
    pub async fn route_tunnel(&self, tunnel_id: &str, hostnames: &[String]) -> Result<(), OutboundError> {
        let mut ingress: Vec<Json> = hostnames.iter().map(|h| json!({ "hostname": h, "service": format!("http://localhost:{TEAM_PORT}") })).collect();
        ingress.push(json!({ "service": "http_status:404" }));
        self.call("PUT", &format!("/accounts/{}/cfd_tunnel/{tunnel_id}/configurations", self.cf.account_id), Some(json!({ "config": { "ingress": ingress } }))).await?;
        Ok(())
    }

    /// The token `cloudflared` runs the tunnel with. Read when the server claims its code and
    /// handed over in that answer only; never stored here.
    pub async fn tunnel_token(&self, tunnel_id: &str) -> Result<String, OutboundError> {
        let t = self.call("GET", &format!("/accounts/{}/cfd_tunnel/{tunnel_id}/token", self.cf.account_id), None).await?;
        t.as_str().map(str::to_string).ok_or_else(http::unreachable)
    }

    /// The shared name, proxied to the tunnel. Made again over a record of the same name.
    pub async fn point_name(&self, hostname: &str, tunnel_id: &str) -> Result<(), OutboundError> {
        let z = &self.cf.zone_id;
        let existing = self.call("GET", &format!("/zones/{z}/dns_records?type=CNAME&name={}", enc(hostname)), None).await?;
        let record = json!({ "type": "CNAME", "name": hostname, "content": format!("{tunnel_id}.cfargotunnel.com"), "proxied": true, "comment": "Tangent launch" });
        match existing.as_array().and_then(|l| l.first()).and_then(|r| r["id"].as_str()) {
            Some(id) => self.call("PUT", &format!("/zones/{z}/dns_records/{id}"), Some(record)).await?,
            None => self.call("POST", &format!("/zones/{z}/dns_records"), Some(record)).await?,
        };
        Ok(())
    }

    /// The team's own name as a custom hostname on the shared zone, served through the shared
    /// name's tunnel. Cloudflare issues its certificate once the team's CNAME points here.
    pub async fn add_custom_hostname(&self, hostname: &str, origin: &str) -> Result<String, OutboundError> {
        let z = &self.cf.zone_id;
        let existing = self.call("GET", &format!("/zones/{z}/custom_hostnames?hostname={}", enc(hostname)), None).await?;
        if let Some(id) = existing.as_array().and_then(|l| l.first()).and_then(|r| r["id"].as_str()) {
            return Ok(id.to_string());
        }
        let made = self
            .call(
                "POST",
                &format!("/zones/{z}/custom_hostnames"),
                Some(json!({ "hostname": hostname, "ssl": { "method": "http", "type": "dv", "settings": { "min_tls_version": "1.2" } }, "custom_origin_server": origin })),
            )
            .await?;
        made["id"].as_str().map(str::to_string).ok_or_else(http::unreachable)
    }

    /// Whether the team's CNAME has been seen and its certificate issued.
    pub async fn custom_hostname_active(&self, id: &str) -> Result<bool, OutboundError> {
        let s = self.call("GET", &format!("/zones/{}/custom_hostnames/{id}", self.cf.zone_id), None).await?;
        Ok(s["status"] == "active" && s["ssl"]["status"] == "active")
    }
}
