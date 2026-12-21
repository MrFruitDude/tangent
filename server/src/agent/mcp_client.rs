//! A client for remote MCP servers over streamable HTTP (MCP revision 2025-06-18 and later),
//! used by external connectors (`connectors.rs`, AI-51).
//!
//! - Every request is a JSON-RPC `POST` to the connector's URL with
//!   `Accept: application/json, text/event-stream`. The answer may be plain JSON or an event
//!   stream; the response with the request's id is taken from either.
//! - Each use opens its own short session: `initialize`, `notifications/initialized`, then the
//!   call, carrying `Mcp-Session-Id` when the server hands one out. Nothing is kept between
//!   uses, so a restarted server or an expired session never strands a connector.
//! - Calls go through `outbound::guard` and a pinned client without redirects (a redirect could
//!   lead anywhere), with a timeout and a response size cap. Errors name the status or the
//!   JSON-RPC error code only, never text the remote server wrote, except tool results, which
//!   go to the model as data like any other tool result.

use crate::Store;
use serde_json::{Value as Json, json};
use std::time::Duration;

/// The protocol revision this client asks for.
pub const PROTOCOL: &str = "2025-11-25";
const TIMEOUT: Duration = Duration::from_secs(30);
/// Largest answer read, in bytes.
const MAX_BODY: usize = 2 * 1024 * 1024;
/// `tools/list` pages read at most.
const MAX_PAGES: usize = 10;

/// How a request authenticates.
#[derive(Clone, Debug, Default)]
pub struct Auth {
    pub bearer: Option<String>,
    /// Extra headers (an API key header and the like).
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ClientError {
    /// 401: the server wants (other) credentials. `resource_metadata` is the URL its
    /// `WWW-Authenticate` challenge names, if any.
    Unauthorized { resource_metadata: Option<String> },
    /// The URL was refused before any call (`outbound::guard`).
    Refused(String),
    /// Any other HTTP status.
    Status(u16),
    Unreachable,
    /// The answer was not the JSON-RPC response expected.
    Protocol(String),
    /// A JSON-RPC error response.
    Rpc(i64),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Unauthorized { .. } => f.write_str("the server asked to sign in again (HTTP 401)"),
            ClientError::Refused(m) => f.write_str(m),
            ClientError::Status(s) => write!(f, "the server answered HTTP {s}"),
            ClientError::Unreachable => f.write_str("the server could not be reached"),
            ClientError::Protocol(m) => write!(f, "the server's answer was not understood ({m})"),
            ClientError::Rpc(code) => write!(f, "the server returned JSON-RPC error {code}"),
        }
    }
}

/// The `resource_metadata` URL in a `WWW-Authenticate: Bearer …` challenge.
pub fn resource_metadata_of(challenge: &str) -> Option<String> {
    let at = challenge.find("resource_metadata=")? + "resource_metadata=".len();
    let rest = &challenge[at..];
    let value = if let Some(r) = rest.strip_prefix('"') { &r[..r.find('"')?] } else { rest.split([',', ' ']).next()? };
    (!value.is_empty()).then(|| value.to_string())
}

/// One JSON-RPC exchange: `(result, session id the server gave)`. `id` None sends a notification.
async fn post(store: &Store, url: &str, auth: &Auth, session: Option<&str>, method: &str, params: Json, id: Option<i64>) -> Result<(Json, Option<String>), ClientError> {
    let (host, addr) = crate::outbound::guard(store, url).await.map_err(|e| ClientError::Refused(e.0))?;
    let client = crate::outbound::pinned_client(&host, addr, TIMEOUT);
    let mut msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
    if let Some(id) = id {
        msg["id"] = json!(id);
    }
    let mut req = client
        .post(url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("user-agent", "Tangent-Agent")
        .body(msg.to_string());
    if method != "initialize" {
        req = req.header("mcp-protocol-version", PROTOCOL);
    }
    if let Some(s) = session {
        req = req.header("mcp-session-id", s);
    }
    if let Some(b) = &auth.bearer {
        req = req.bearer_auth(b);
    }
    for (k, v) in &auth.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let res = req.send().await.map_err(|_| ClientError::Unreachable)?;
    let status = res.status().as_u16();
    if status == 401 {
        let challenge = res.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or_default();
        return Err(ClientError::Unauthorized { resource_metadata: resource_metadata_of(challenge) });
    }
    if !(200..300).contains(&status) {
        return Err(ClientError::Status(status));
    }
    let session_id = res.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()).map(str::to_string);
    let Some(id) = id else { return Ok((Json::Null, session_id)) };
    let stream = res.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|t| t.contains("text/event-stream"));
    let body = read_capped(res).await?;
    let reply = if stream { from_events(&body, id)? } else { serde_json::from_slice::<Json>(&body).map_err(|_| ClientError::Protocol("not JSON".into()))? };
    // A batch answer: the element with our id.
    let reply = match reply {
        Json::Array(items) => items.into_iter().find(|m| m["id"] == json!(id)).ok_or_else(|| ClientError::Protocol("no response with the request's id".into()))?,
        m => m,
    };
    if let Some(code) = reply.get("error").map(|e| e["code"].as_i64().unwrap_or(-32603)) {
        return Err(ClientError::Rpc(code));
    }
    reply.get("result").cloned().map(|r| (r, session_id)).ok_or_else(|| ClientError::Protocol("no result".into()))
}

async fn read_capped(mut res: reqwest::Response) -> Result<Vec<u8>, ClientError> {
    let mut out = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| ClientError::Unreachable)? {
        if out.len() + chunk.len() > MAX_BODY {
            return Err(ClientError::Protocol("the answer is too large".into()));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// The JSON-RPC response with `id` in an event stream (`data:` lines, events split by blank lines).
fn from_events(body: &[u8], id: i64) -> Result<Json, ClientError> {
    let text = String::from_utf8_lossy(body).replace("\r\n", "\n");
    for event in text.split("\n\n") {
        let data: Vec<&str> = event.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim_start).collect();
        if data.is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Json>(&data.join("\n"))
            && (v["id"] == json!(id) || v.as_array().is_some_and(|a| a.iter().any(|m| m["id"] == json!(id))))
        {
            return Ok(v);
        }
    }
    Err(ClientError::Protocol("the event stream ended without a response".into()))
}

/// What `initialize` told us about the server.
#[derive(Clone, Debug, Default)]
pub struct ServerInfo {
    pub name: String,
    pub title: Option<String>,
    pub version: String,
}

/// Open a session: `initialize` and `notifications/initialized`. Returns the session id and info.
async fn open(store: &Store, url: &str, auth: &Auth) -> Result<(Option<String>, ServerInfo), ClientError> {
    let params = json!({ "protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": { "name": "tangent", "title": "Tangent", "version": env!("CARGO_PKG_VERSION") } });
    let (result, session) = post(store, url, auth, None, "initialize", params, Some(1)).await?;
    let info = ServerInfo {
        name: result["serverInfo"]["name"].as_str().unwrap_or_default().to_string(),
        title: result["serverInfo"]["title"].as_str().map(str::to_string),
        version: result["serverInfo"]["version"].as_str().unwrap_or_default().to_string(),
    };
    // Some servers answer a notification with 202 and no body, others with 200; either is fine,
    // and a server that refuses it still answers the calls that follow.
    let _ = post(store, url, auth, session.as_deref(), "notifications/initialized", json!({}), None).await;
    Ok((session, info))
}

/// Every tool the server lists (following `nextCursor`), as the server described them.
pub async fn list_tools(store: &Store, url: &str, auth: &Auth) -> Result<(ServerInfo, Vec<Json>), ClientError> {
    let (session, info) = open(store, url, auth).await?;
    let mut tools = vec![];
    let mut cursor: Option<String> = None;
    for page in 0..MAX_PAGES {
        let params = match &cursor {
            Some(c) => json!({ "cursor": c }),
            None => json!({}),
        };
        let (result, _) = post(store, url, auth, session.as_deref(), "tools/list", params, Some(2 + page as i64)).await?;
        tools.extend(result["tools"].as_array().cloned().unwrap_or_default().into_iter().filter(|t| t["name"].is_string()));
        cursor = result["nextCursor"].as_str().filter(|c| !c.is_empty()).map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    Ok((info, tools))
}

/// Call `tool` with `args`. The MCP result (`content`, `structuredContent`, `isError`).
pub async fn call_tool(store: &Store, url: &str, auth: &Auth, tool: &str, args: &serde_json::Map<String, Json>) -> Result<Json, ClientError> {
    let (session, _) = open(store, url, auth).await?;
    let (result, _) = post(store, url, auth, session.as_deref(), "tools/call", json!({ "name": tool, "arguments": args }), Some(2)).await?;
    Ok(result)
}

/// A tool result's text: its text blocks joined, else its structured content as JSON.
pub fn result_text(result: &Json) -> String {
    let texts: Vec<String> = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| match b["type"].as_str() {
            Some("text") => b["text"].as_str().map(str::to_string),
            Some("resource") => b["resource"]["text"].as_str().map(str::to_string),
            Some("resource_link") => b["uri"].as_str().map(|u| format!("{} ({u})", b["name"].as_str().unwrap_or("link"))),
            Some(other) => Some(format!("[{other} content]")),
            None => None,
        })
        .collect();
    if !texts.is_empty() {
        return texts.join("\n");
    }
    if !result["structuredContent"].is_null() {
        return result["structuredContent"].to_string();
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenges_and_event_streams_are_read() {
        assert_eq!(resource_metadata_of(r#"Bearer realm="x", resource_metadata="https://a.example/.well-known/oauth-protected-resource""#).as_deref(), Some("https://a.example/.well-known/oauth-protected-resource"));
        assert_eq!(resource_metadata_of("Bearer resource_metadata=https://a.example/m, error=x").as_deref(), Some("https://a.example/m"));
        assert_eq!(resource_metadata_of("Bearer realm=x"), None);
        // A progress notification first; the response's event spans two data lines.
        let sse = b"event: message\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\nevent: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":7,\ndata: \"result\":{\"ok\":true}}\n\n";
        let v = from_events(sse, 7).unwrap();
        assert_eq!(v["result"]["ok"], true);
        assert!(from_events(b"data: {\"id\":1}\n\n", 2).is_err());
        let r = json!({"content": [{"type": "text", "text": "a"}, {"type": "image", "data": "…"}, {"type": "text", "text": "b"}]});
        assert_eq!(result_text(&r), "a\n[image content]\nb");
        assert_eq!(result_text(&json!({"content": [], "structuredContent": {"n": 1}})), "{\"n\":1}");
    }
}

