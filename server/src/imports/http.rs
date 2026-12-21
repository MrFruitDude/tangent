//! The adapters' HTTP client: JSON in and out through `outbound::send` (one retry on a network
//! error, 429 or 5xx), and copying source files into Tangent's file storage.

use crate::Store;
use serde_json::Value as Json;
use std::time::Duration;

pub struct Http<'a> {
    pub store: &'a Store,
    client: reqwest::Client,
    headers: Vec<(String, String)>,
}

const RETRY: &[Duration] = &[Duration::from_millis(400)];

impl<'a> Http<'a> {
    pub fn new(store: &'a Store, headers: Vec<(String, String)>) -> Self {
        let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).user_agent("tangent-importer").build().unwrap_or_default();
        Http { store, client, headers }
    }

    fn with_headers(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        req
    }

    pub async fn get(&self, url: &str) -> Result<Json, String> {
        let res = crate::outbound::send(self.store, None, RETRY, || self.with_headers(self.client.get(url)).header("accept", "application/json"))
            .await
            .map_err(|e| describe(url, &e))?;
        let bytes = res.bytes().await.map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|_| format!("{url} did not answer with JSON"))
    }

    pub async fn post(&self, url: &str, body: &Json) -> Result<Json, String> {
        let text = body.to_string();
        let res = crate::outbound::send(self.store, None, RETRY, || {
            self.with_headers(self.client.post(url)).header("content-type", "application/json").header("accept", "application/json").body(text.clone())
        })
        .await
        .map_err(|e| describe(url, &e))?;
        let bytes = res.bytes().await.map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|_| format!("{url} did not answer with JSON"))
    }

    /// Download `url` and store it as a Tangent file. `None` when it cannot be fetched or is
    /// larger than uploads may be: the issue then links to the original instead.
    pub async fn copy_file(&self, url: &str, name: &str, uploader: &str) -> Option<String> {
        let res = crate::outbound::send(self.store, None, RETRY, || self.with_headers(self.client.get(url))).await.ok()?;
        self.keep(res, name, uploader).await
    }

    /// `copy_file` for a file a source names (a Jira attachment): the credentials go only to
    /// the source's own site over https (`sends_credentials`). Any other address is fetched
    /// without them, and only when it is not inside the server's network (`outbound::guard`).
    pub async fn copy_file_from(&self, site: Option<&str>, url: &str, name: &str, uploader: &str) -> Option<String> {
        if sends_credentials(site, url) {
            return self.copy_file(url, name, uploader).await;
        }
        let (host, addr) = crate::outbound::guard(self.store, url).await.ok()?;
        let client = crate::outbound::pinned_client(&host, addr, Duration::from_secs(30));
        let res = crate::outbound::send(self.store, None, RETRY, || client.get(url).header("user-agent", "tangent-importer")).await.ok()?;
        self.keep(res, name, uploader).await
    }

    async fn keep(&self, res: reqwest::Response, name: &str, uploader: &str) -> Option<String> {
        let content_type = res.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_string();
        if res.content_length().is_some_and(|n| n as usize > self.store.max_upload()) {
            return None;
        }
        let bytes = res.bytes().await.ok()?;
        let saved = crate::files::save(self.store, &bytes, &content_type, name, Some(uploader)).ok()?;
        saved["id"].as_str().map(str::to_string)
    }
}

/// Whether a request to `url` may carry the credentials for `site`: both https, and the same
/// host and port.
pub fn sends_credentials(site: Option<&str>, url: &str) -> bool {
    let (Some(site), Ok(target)) = (site.and_then(|s| reqwest::Url::parse(s.trim()).ok()), reqwest::Url::parse(url)) else { return false };
    site.scheme() == "https"
        && target.scheme() == "https"
        && site.host_str().is_some_and(|h| target.host_str().is_some_and(|t| t.eq_ignore_ascii_case(h)))
        && site.port_or_known_default() == target.port_or_known_default()
}

fn describe(url: &str, e: &crate::outbound::OutboundError) -> String {
    match e.status {
        Some(401) | Some(403) => format!("the source refused the credentials ({}): check the token and its permissions", e.status.unwrap_or_default()),
        Some(404) => format!("not found: {url}"),
        // Only the status: the source's own answer is never shown (`OutboundError::status_only`).
        _ => e.status_only(),
    }
}

/// A base URL from the request (`base_url`, for tests and self-hosted servers) or the default.
pub fn base(input: &serde_json::Map<String, Json>, default: &str) -> String {
    input.get("base_url").and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(default).trim_end_matches('/').to_string()
}

pub fn text<'b>(input: &'b serde_json::Map<String, Json>, key: &str) -> Option<&'b str> {
    input.get(key).and_then(Json::as_str).map(str::trim).filter(|s| !s.is_empty())
}

pub fn query(s: &str) -> String {
    serde_urlencoded::to_string([("q", s)]).unwrap_or_default().trim_start_matches("q=").to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn credentials_go_only_to_the_sites_own_https_host() {
        let site = Some("https://acme.atlassian.net");
        assert!(super::sends_credentials(site, "https://acme.atlassian.net/rest/api/2/attachment/content/1"));
        assert!(super::sends_credentials(site, "https://ACME.atlassian.net:443/secure/attachment/1/a.png"));
        assert!(!super::sends_credentials(site, "http://acme.atlassian.net/secure/attachment/1/a.png"), "not over http");
        assert!(!super::sends_credentials(site, "https://evil.example/steal"), "another host");
        assert!(!super::sends_credentials(site, "https://acme.atlassian.net.evil.example/x"));
        assert!(!super::sends_credentials(site, "https://acme.atlassian.net:8443/x"), "another port");
        assert!(!super::sends_credentials(Some("http://jira.local"), "http://jira.local/x"), "an http site never gets them");
        assert!(!super::sends_credentials(None, "https://acme.atlassian.net/x"));
    }
}
