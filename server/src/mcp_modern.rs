//! The 2026-07-28 revision of MCP: no handshake, every request names its version and
//! capabilities, and the HTTP headers repeat what the body says. Older clients keep
//! `initialize` and never get here. MCP Events needs this revision.
use super::*;
use base64::Engine;

pub(super) const VERSION: &str = "2026-07-28";
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
pub(super) const EVENTS: &str = "io.modelcontextprotocol/events";

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim)
}

pub(super) fn speaks(headers: &HeaderMap, msg: &Json) -> bool {
    if only_initialize(msg) {
        return false;
    }
    let named = msg["params"]["_meta"][VERSION_KEY].as_str();
    named.is_some_and(|v| !VERSIONS.contains(&v)) || header(headers, "mcp-protocol-version") == Some(VERSION)
}

pub(super) fn unsupported(id: Json, asked: &str) -> Json {
    let supported: Vec<_> = std::iter::once(&VERSION).chain(VERSIONS).collect();
    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32022,"message":"Unsupported protocol version","data":{"supported":supported,"requested":asked}}})
}

/// The answer to a request that is malformed in this revision, or a notification.
pub(super) fn turned_away(headers: &HeaderMap, msg: &Json) -> Option<Response> {
    let id = msg.get("id").cloned().unwrap_or(Json::Null);
    let bad = |body: Json| Some((StatusCode::BAD_REQUEST, axum::Json(body)).into_response());
    let mismatch = |name: &str| bad(rpc_error(id.clone(), -32020, format!("Header mismatch: {name} is missing or differs from the body")));
    if !msg.is_object() {
        return bad(rpc_error(Json::Null, -32600, "send one JSON-RPC 2.0 object, not a batch"));
    }
    let Some(method) = msg["method"].as_str() else {
        return bad(rpc_error(id, -32600, "missing method"));
    };
    let meta = &msg["params"]["_meta"];
    if msg.get("id").is_none() {
        return Some(StatusCode::ACCEPTED.into_response());
    }
    let Some(version) = meta[VERSION_KEY].as_str() else {
        return bad(rpc_error(id, -32602, format!("_meta needs {VERSION_KEY}")));
    };
    if header(headers, "mcp-protocol-version") != Some(version) {
        return mismatch("MCP-Protocol-Version");
    }
    if version != VERSION {
        return bad(unsupported(id, version));
    }
    if !meta["io.modelcontextprotocol/clientCapabilities"].is_object() {
        return bad(rpc_error(id, -32602, "_meta needs io.modelcontextprotocol/clientCapabilities"));
    }
    if header(headers, "mcp-method") != Some(method) {
        return mismatch("Mcp-Method");
    }
    let source = match method {
        "tools/call" | "prompts/get" | "events/poll" | "events/stream" | "events/subscribe" | "events/unsubscribe" => "name",
        "resources/read" => "uri",
        _ => return None,
    };
    let given = header(headers, "mcp-name").and_then(|v| match v.strip_prefix("=?base64?").and_then(|v| v.strip_suffix("?=")) {
        Some(coded) => base64::engine::general_purpose::STANDARD.decode(coded).ok().and_then(|b| String::from_utf8(b).ok()),
        None => Some(v.to_owned()),
    });
    if given.is_none() || given.as_deref() != msg["params"][source].as_str() {
        return mismatch("Mcp-Name");
    }
    None
}

/// Every result says that it is complete and who sent it, and lists say how long they hold.
pub(super) fn finish(method: &str, mut reply: Json) -> Response {
    if reply["error"]["code"] == -32601 {
        return (StatusCode::NOT_FOUND, axum::Json(reply)).into_response();
    }
    if let Some(result) = reply.get_mut("result").and_then(Json::as_object_mut) {
        result.insert("resultType".into(), json!("complete"));
        let meta = result.entry("_meta").or_insert_with(|| json!({}));
        meta["io.modelcontextprotocol/serverInfo"] = server_info();
        let holds = match method {
            "server/discover" | "tools/list" | "prompts/list" | "resources/templates/list" => Some(300_000),
            "resources/list" | "resources/read" => Some(0),
            _ => None,
        };
        if let Some(ms) = holds {
            result.insert("ttlMs".into(), json!(ms));
            result.insert("cacheScope".into(), json!("private"));
        }
    }
    axum::Json(reply).into_response()
}

pub(super) fn failure(id: Json, e: board::Failure) -> Json {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":e.0,"message":e.1,"data":e.2}})
}

impl Cx<'_> {
    pub(super) fn modern(&self, m: &Json) -> Json {
        let (id, method, params) = (m["id"].clone(), m["method"].as_str().unwrap_or_default(), &m["params"]);
        let ok = |result: Json| json!({"jsonrpc":"2.0","id":id,"result":result});
        let worker = self.worker();
        let person = worker.is_none() && self.caller.as_ref().is_some_and(|c| board::person(self.store, c));
        // Events are for whoever takes part: an installed agent, or the person behind a task.
        let listener = self.caller.as_ref().filter(|_| worker.is_some() || person);
        match (method, if method == "server/discover" { worker } else { listener }) {
            ("server/discover", worker) => {
                let mut capabilities = json!({"tools":{},"prompts":{}});
                if worker.is_some() {
                    capabilities["resources"] = json!({});
                }
                if worker.is_some() || person {
                    capabilities["extensions"] = json!({EVENTS:{}});
                }
                let versions: Vec<_> = std::iter::once(&VERSION).chain(VERSIONS).collect();
                ok(json!({"supportedVersions":versions,"capabilities":capabilities,"instructions":self.instructions()}))
            }
            ("events/list", Some(_)) => ok(json!({"events":board::event_types(person)})),
            ("events/poll", Some(caller)) => match board::poll_events(self.store, caller, params) {
                Ok(result) => ok(result),
                Err(e) => failure(id, e),
            },
            ("events/subscribe" | "events/unsubscribe", Some(_)) => {
                failure(id, board::Failure(-32026, "Unsupported", json!({"feature":"deliveryMode","value":"webhook"})))
            }
            ("tools/list" | "tools/call" | "prompts/list" | "prompts/get" | "resources/list" | "resources/read" | "resources/templates/list", _) => {
                let mut reply = self.message(m).unwrap_or(Json::Null);
                if reply["error"]["code"] == -32002 {
                    reply["error"]["code"] = json!(-32602);
                }
                reply
            }
            _ => rpc_error(id, -32601, format!("method '{method}' is not supported")),
        }
    }
}
