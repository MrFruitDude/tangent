//! Images and videos in a pull request's text, read with the person's own GitHub sign-in.
//!
//! Files people drop into a private repository's pull request live behind GitHub's sign-in, so the
//! apps can't load them by their address. `GET /api/github/pr/{owner}/{repo}/{number}/media?url=`
//! does: only for addresses where GitHub keeps such files, the token only ever goes to GitHub's
//! own host, and only images and videos come back.

use crate::auth::error;
use crate::compat::CompatState;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use std::collections::HashMap;
use std::time::Duration;

/// Screenshots and short recordings; GitHub's own limit for a video is 100 MB.
const MAX_BYTES: usize = 100 << 20;
const MAX_HOPS: usize = 4;

/// Whether GitHub keeps uploads at `url`, and if the request may carry the person's token. `None`:
/// not an address this proxy reads.
fn source(url: &reqwest::Url, first: bool) -> Option<bool> {
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let path: Vec<&str> = url.path_segments()?.collect();
    let plain = path.iter().all(|s| !s.is_empty() && !s.starts_with('.') && !s.contains('%'));
    match host.as_str() {
        "github.com" => {
            let uploaded = matches!(path.as_slice(), ["user-attachments", "assets", _] | [_, _, "assets", _, _]);
            let in_repo = path.len() > 4 && path[2] == "raw";
            (first && plain && (uploaded || in_repo)).then_some(true)
        }
        "raw.githubusercontent.com" => Some(true),
        "private-user-images.githubusercontent.com" | "user-images.githubusercontent.com" | "avatars.githubusercontent.com" | "camo.githubusercontent.com" | "media.githubusercontent.com" | "objects.githubusercontent.com" => Some(false),
        // Where GitHub sends a signed address for an upload; never asked for directly.
        h if !first && h.starts_with("github-production-") && h.ends_with(".s3.amazonaws.com") => Some(false),
        _ => None,
    }
}

/// The type to answer with, for what a page may show as a picture or play. An SVG can carry
/// scripts: the apps draw it as a picture, and the answer's headers keep a browser from running it.
fn shown(content_type: &str, body: &[u8]) -> Option<String> {
    let kind = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    if kind.starts_with("image/") || kind.starts_with("video/") {
        return Some(kind);
    }
    // GitHub's storage names some uploads only "application/octet-stream".
    let sniffed = match body {
        b if b.starts_with(b"\x89PNG") => "image/png",
        b if b.starts_with(b"\xff\xd8\xff") => "image/jpeg",
        b if b.starts_with(b"GIF8") => "image/gif",
        b if b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" => "image/webp",
        b if b.len() > 12 && &b[4..8] == b"ftyp" => "video/mp4",
        _ => return None,
    };
    (kind.is_empty() || kind == "application/octet-stream" || kind == "binary/octet-stream").then(|| sniffed.to_string())
}

pub(crate) async fn media(State(st): State<CompatState>, headers: HeaderMap, Path((owner, name, number)): Path<(String, String, String)>, Query(q): Query<HashMap<String, String>>) -> Response {
    let t = match crate::pr_detail::target(&st, &headers, &owner, &name, &number, q.get("host")).await {
        Ok(t) => t,
        Err(r) => return r,
    };
    let refused = || error(StatusCode::BAD_REQUEST, "That isn’t an image or video GitHub keeps.");
    let unreachable = || error(StatusCode::BAD_GATEWAY, "GitHub didn’t send that file.");
    let Some(mut url) = q.get("url").and_then(|u| reqwest::Url::parse(u).ok()) else { return refused() };
    for hop in 0..MAX_HOPS {
        let Some(with_token) = source(&url, hop == 0) else { return refused() };
        let Ok((host, addr)) = crate::outbound::guard(&st.store, url.as_str()).await else { return refused() };
        let mut req = crate::outbound::pooled_client(&host, addr, Duration::from_secs(60)).get(url.clone());
        if with_token {
            req = req.bearer_auth(t.actor.token());
        }
        let Ok(mut res) = req.send().await else { return unreachable() };
        if res.status().is_redirection() {
            let next = res.headers().get(header::LOCATION).and_then(|l| l.to_str().ok()).and_then(|l| url.join(l).ok());
            let Some(next) = next else { return unreachable() };
            url = next;
            continue;
        }
        if !res.status().is_success() {
            return error(StatusCode::NOT_FOUND, "GitHub doesn’t show you that file.");
        }
        if res.content_length().is_some_and(|n| n > MAX_BYTES as u64) {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "That file is too large to show here.");
        }
        let kind = res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let mut body: Vec<u8> = vec![];
        loop {
            match res.chunk().await {
                Ok(Some(c)) if body.len() + c.len() > MAX_BYTES => return error(StatusCode::PAYLOAD_TOO_LARGE, "That file is too large to show here."),
                Ok(Some(c)) => body.extend_from_slice(&c),
                Ok(None) => break,
                Err(_) => return unreachable(),
            }
        }
        let Some(kind) = shown(&kind, &body) else { return refused() };
        return ([(header::CONTENT_TYPE, kind.as_str()), (header::CACHE_CONTROL, "private, max-age=86400"), (header::X_CONTENT_TYPE_OPTIONS, "nosniff"), (header::CONTENT_SECURITY_POLICY, "sandbox; default-src 'none'")], Body::from(body)).into_response();
    }
    unreachable()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(url: &str, first: bool) -> Option<bool> {
        source(&reqwest::Url::parse(url).unwrap(), first)
    }

    /// The token goes to GitHub alone; storage it redirects to is read without it, and nothing
    /// else is read at all.
    #[test]
    fn only_githubs_uploads_are_read() {
        assert_eq!(at("https://github.com/user-attachments/assets/0f3a-11", true), Some(true));
        assert_eq!(at("https://github.com/acme/app/assets/12/ab-cd", true), Some(true));
        assert_eq!(at("https://github.com/acme/app/raw/main/docs/a.png", true), Some(true));
        assert_eq!(at("https://private-user-images.githubusercontent.com/1/2.png?jwt=x", true), Some(false));
        assert_eq!(at("https://github-production-user-asset-6210df.s3.amazonaws.com/1/2", false), Some(false));
        for (url, first) in [
            ("https://github-production-user-asset-6210df.s3.amazonaws.com/1/2", true),
            ("https://github.com/user-attachments/assets/x", false),
            ("https://github.com/settings/tokens", true),
            ("https://github.com/acme/app/raw/../../../settings", true),
            ("https://github.com/acme/app/assets/12/%2e%2e", true),
            ("http://github.com/user-attachments/assets/x", true),
            ("https://github.com:8443/user-attachments/assets/x", true),
            ("https://github.com@evil.example/user-attachments/assets/x", true),
            ("https://evil.example/user-attachments/assets/x", true),
            ("https://raw.githubusercontent.com.evil.example/a", true),
            ("https://127.0.0.1/a.png", true),
        ] {
            assert_eq!(at(url, first), None, "{url}");
        }
    }

    #[test]
    fn only_pictures_and_videos_come_back() {
        assert_eq!(shown("image/png", b"").as_deref(), Some("image/png"));
        assert_eq!(shown("application/octet-stream", b"\x89PNG\r\n").as_deref(), Some("image/png"));
        assert_eq!(shown("video/mp4; codecs=x", b"").as_deref(), Some("video/mp4"));
        assert_eq!(shown("image/svg+xml", b"<svg/>").as_deref(), Some("image/svg+xml"));
        assert_eq!(shown("text/html", b"\x89PNG"), None);
    }
}
