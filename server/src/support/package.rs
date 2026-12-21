//! The Zendesk app package (INT-46, INT-47): the zip an admin uploads in Zendesk (Admin Center ›
//! Apps and integrations › Zendesk Support apps › Upload private app). It puts Tangent's sidebar
//! page (`/support/zendesk/app`) in every ticket's sidebar.
//!
//! - `manifest.json`: a ticket sidebar app (`location.support.ticket_sidebar`) that loads this
//!   server's page, Apps framework 2.0, this server's host in `domainWhitelist` (secure requests
//!   may only go there), and one secure setting, `app_secret`: the same value the admin saves with
//!   the Zendesk connection in Tangent. Zendesk's request proxy signs each ticket context with it
//!   (`sidebar.rs`), so the browser never sees it.
//! - `translations/en.json`: the app's name, descriptions and the setting's label.
//! - `assets/logo.png` (320×320) and `assets/logo-small.png` (128×128): Tangent's mark, drawn here.
//!
//! `GET /api/support/zendesk/app-package` (people who manage integrations).

use super::{Provider, error};
use crate::compat::CompatState;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value as Json, json};

/// The host part of a URL (`https://tangent.example.com:8443/x` → `tangent.example.com`).
fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    host.rsplit_once(':').filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit())).map_or(host, |(h, _)| h).to_string()
}

pub fn manifest(public_url: &str, author_email: &str) -> Json {
    let base = public_url.trim_end_matches('/');
    json!({
        "name": "Tangent",
        "author": { "name": "Tangent", "email": author_email, "url": base },
        "defaultLocale": "en",
        "private": true,
        "location": { "support": { "ticket_sidebar": { "url": format!("{base}/support/zendesk/app"), "flexible": true } } },
        "version": "1.0.0",
        "frameworkVersion": "2.0",
        "domainWhitelist": [host_of(base)],
        "parameters": [
            { "name": "app_secret", "type": "text", "secure": true, "required": true }
        ]
    })
}

pub fn translations() -> Json {
    json!({
        "app": {
            "name": "Tangent",
            "short_description": "File and link Tangent issues from Zendesk tickets.",
            "long_description": "Create Tangent issues from a ticket with team, priority, assignee and labels, link existing issues, and see each linked issue's status and assignee beside the ticket. Each agent signs in to their own Tangent account, so issues are filed in their name.",
            "installation_instructions": "Paste the shared secret from Tangent › Settings › Integrations › Zendesk. Tangent checks every ticket the sidebar opens against it.",
            "parameters": {
                "app_secret": {
                    "label": "Shared secret",
                    "helpText": "The same value saved with the Zendesk connection in Tangent."
                }
            }
        }
    })
}

/// The package as zip bytes.
pub fn zendesk_package(public_url: &str, author_email: &str) -> Vec<u8> {
    let manifest = serde_json::to_vec_pretty(&manifest(public_url, author_email)).unwrap_or_default();
    let translations = serde_json::to_vec_pretty(&translations()).unwrap_or_default();
    let logo = |size: u32| png(size, size, |x, y| if mark(size, x, y) { [255, 255, 255, 255] } else { [0x5B, 0x5B, 0xD6, 255] });
    zip(&[("manifest.json", manifest), ("translations/en.json", translations), ("assets/logo.png", logo(320)), ("assets/logo-small.png", logo(128))])
}

pub async fn zendesk_app_package(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    let user = match super::admin(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    if super::connection_id(&st.store, Provider::Zendesk).is_none() {
        return error(StatusCode::CONFLICT, "connect Zendesk first: the package points at this server and needs the connection's shared secret");
    }
    let email = st.store.user(&user).and_then(|u| u["email"].as_str().map(str::to_string)).unwrap_or_else(|| format!("admin@{}", host_of(&st.config.public_url)));
    (
        StatusCode::OK,
        [("content-type", "application/zip"), ("content-disposition", "attachment; filename=\"tangent-zendesk-app.zip\"")],
        zendesk_package(&st.config.public_url, &email),
    )
        .into_response()
}

// ---- a stored (uncompressed) zip and PNG, as the Teams app package does -------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// An RGBA PNG, stored without compression.
pub(crate) fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(((width * 4 + 1) * height) as usize);
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            raw.extend_from_slice(&pixel(x, y));
        }
    }
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push(if i + 1 == chunks.len() { 1 } else { 0 });
        z.extend_from_slice(&(c.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());
    let chunk = |out: &mut Vec<u8>, kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = width.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Tangent's mark: a ring and the line that touches it once.
fn mark(size: u32, x: u32, y: u32) -> bool {
    let s = size as f32;
    let (cx, cy, r) = (s * 0.5, s * 0.44, s * 0.26);
    let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
    let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
    let w = (s * 0.06).max(1.5);
    let ring = (d - r).abs() <= w / 2.0;
    let line_y = cy + r + w / 2.0;
    let line = (fy - line_y).abs() <= w / 2.0 && fx >= s * 0.16 && fx <= s * 0.84;
    ring || line
}

/// A zip of the given files, stored without compression.
fn zip(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![];
    let mut central = vec![];
    for (name, data) in files {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let header = |sig: u32, central: bool| {
            let mut h = sig.to_le_bytes().to_vec();
            if central {
                h.extend_from_slice(&20u16.to_le_bytes());
            }
            h.extend_from_slice(&20u16.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            h.extend_from_slice(&0x21u16.to_le_bytes());
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&(data.len() as u32).to_le_bytes());
            h.extend_from_slice(&(data.len() as u32).to_le_bytes());
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            if central {
                h.extend_from_slice(&0u16.to_le_bytes());
                h.extend_from_slice(&0u16.to_le_bytes());
                h.extend_from_slice(&0u16.to_le_bytes());
                h.extend_from_slice(&0u32.to_le_bytes());
                h.extend_from_slice(&offset.to_le_bytes());
            }
            h.extend_from_slice(name.as_bytes());
            h
        };
        out.extend_from_slice(&header(0x0403_4b50, false));
        out.extend_from_slice(data);
        central.extend_from_slice(&header(0x0201_4b50, true));
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_points_at_this_server() {
        let m = manifest("https://tangent.example.com:8443/", "ada@example.com");
        assert_eq!(m["location"]["support"]["ticket_sidebar"]["url"], "https://tangent.example.com:8443/support/zendesk/app");
        assert_eq!(m["domainWhitelist"], json!(["tangent.example.com"]));
        assert_eq!(m["parameters"][0]["secure"], true);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
