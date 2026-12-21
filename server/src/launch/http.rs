//! The launch host's calls to Cloudflare, Google, Railway and team servers, through
//! `outbound.rs`: every address is checked (`outbound::guard`) and the connection pinned to what
//! was checked, with no redirects. A failure says only its status or that the service could not
//! be reached (`outbound::OutboundError::status_only`): what a service writes back may echo a
//! token, so it is read by the adapters to decide what to do and never shown or logged.

use crate::Store;
use crate::outbound::{self, OutboundError};
use serde_json::Value as Json;
use std::time::Duration;

/// An answer: its status and its JSON body (`Null` when it had none or it wasn't JSON).
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub body: Json,
}

impl Reply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The failure as `outbound` words it: the status only.
    pub fn error(&self) -> OutboundError {
        OutboundError { status: Some(self.status), message: format!("HTTP {}", self.status), attempts: 1 }
    }
}

/// No answer: the address was refused, or the service did not answer.
pub fn unreachable() -> OutboundError {
    OutboundError { status: None, message: "the service could not be reached".into(), attempts: 1 }
}

pub enum Body {
    None,
    Json(Json),
    Form(String),
}

/// One request. `headers` are sent as given (an `authorization` value included); nothing about
/// them is logged.
pub async fn call(store: &Store, method: &str, url: &str, headers: &[(&str, String)], body: Body) -> Result<Reply, OutboundError> {
    let (host, addr) = outbound::guard(store, url).await.map_err(|_| unreachable())?;
    let client = outbound::pinned_client(&host, addr, Duration::from_secs(30));
    let method = reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| unreachable())?;
    let mut req = client.request(method, url).header("accept", "application/json");
    for (k, v) in headers {
        req = req.header(*k, v);
    }
    req = match body {
        Body::None => req,
        Body::Json(j) => req.header("content-type", "application/json").body(j.to_string()),
        Body::Form(f) => req.header("content-type", "application/x-www-form-urlencoded").body(f),
    };
    let res = req.send().await.map_err(|_| unreachable())?;
    let status = res.status().as_u16();
    let text = res.text().await.unwrap_or_default();
    Ok(Reply { status, body: serde_json::from_str(&text).unwrap_or(Json::Null) })
}

pub fn bearer(token: &str) -> (&'static str, String) {
    ("authorization", format!("Bearer {token}"))
}
