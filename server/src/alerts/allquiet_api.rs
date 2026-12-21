//! An outbound webhook supplies just the incident ID. Read current state even on
//! retries, without interpolating free-form incident text into a Handlebars string.
use super::*;
use crate::{compat::CompatState, connections, outbound};
use uuid::Uuid;

fn unavailable() -> Failure {
    (StatusCode::BAD_GATEWAY, "Could not read the All Quiet incident. Check the region, team and incidents:get permission.".into())
}

pub(crate) async fn receive(st: &CompatState, token: &str, headers: &HeaderMap, body: &[u8]) -> Result<(StatusCode, Json), Failure> {
    let store = &st.store;
    let lookup = || inbound::allquiet_target(store, token).ok_or_else(|| (StatusCode::NOT_FOUND, "unknown inbound token".into()));
    let target = lookup()?;
    check_shared_secret(&target, headers)?;
    let settings = store
        .with_conn(|c| {
            c.query_row("SELECT allquiet_region, allquiet_key FROM inbound_token_settings WHERE token_id=?1", [&target.token_id], |r| {
                Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .optional()
        })
        .map_err(|_| unavailable())?;
    let (region, sealed) = match settings {
        None | Some((None, None)) => {
            let legacy = inbound::target_by_token(store, token).ok_or_else(|| (StatusCode::NOT_FOUND, "unknown inbound token".into()))?;
            return one(store, &st.config.public_url, &legacy, allquiet(body)?);
        }
        Some((Some(region), Some(key))) if target.signing_secret.is_some() => (region, key),
        _ => return Err(unavailable()),
    };
    let id = object(body)?.get("id").and_then(Json::as_str).and_then(|v| Uuid::parse_str(v).ok()).ok_or_else(|| bad("Expected an All Quiet incident UUID."))?;
    let origin = match region.as_str() {
        "us" => "https://allquiet.app",
        "eu" => "https://allquiet.eu",
        _ => return Err(unavailable()),
    };
    let key = connections::key(store)
        .and_then(|k| connections::open_sealed(&k, &format!("allquiet:{}:{region}", target.token_id), &sealed))
        .map_err(|_| unavailable())?;
    // As for other connectors, loopback fixtures require an operator opt-in.
    let base = if store.allow_private_outbound()
        && let Some(port) = std::env::var("TANGENT_ALLQUIET_TEST_PORT").ok().and_then(|p| p.parse::<u16>().ok())
    {
        format!("http://127.0.0.1:{port}")
    } else {
        origin.to_owned()
    };
    let url = format!("{base}/api/public/v1/incident/search/{id}");
    let (host, addr) = outbound::guard(store, &url).await.map_err(|_| unavailable())?;
    let client = outbound::pinned_client(&host, addr, std::time::Duration::from_secs(15));
    let mut response = client.get(url).bearer_auth(std::str::from_utf8(&key).map_err(|_| unavailable())?).send().await.map_err(|_| unavailable())?;
    if response.status() != StatusCode::OK {
        return Err(unavailable());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err(unavailable());
        }
        bytes.extend_from_slice(&chunk);
    }
    let item = incident(origin, id, serde_json::from_slice(&bytes).map_err(|_| unavailable())?)?;
    // Address revocation or secret rotation while waiting invalidates this request.
    let current = lookup()?;
    check_shared_secret(&current, headers)?;
    one(store, &st.config.public_url, &current, item)
}

fn incident(origin: &str, id: Uuid, resource: Json) -> Result<Item, Failure> {
    if str_at(&resource, "id").and_then(|v| Uuid::parse_str(v).ok()) != Some(id) {
        return Err(unavailable());
    }
    let title = str_at(&resource, "title").filter(|t| !t.trim().is_empty()).ok_or_else(unavailable)?;
    let mut attrs = Vec::new();
    for a in resource["attributes"].as_array().ok_or_else(unavailable)? {
        if a["hideInPreviews"] == true || a["isImage"] == true || !a["voiceMail"].is_null() {
            continue;
        }
        if let (Some(name), Some(value)) = (str_at(a, "name"), str_at(a, "value")) {
            attrs.push(json!({"name":name,"value":value}));
        }
    }
    // A missing status must never reopen a resolved issue.
    if !attrs.iter().any(|a| {
        str_at(a, "name").is_some_and(|k| k.eq_ignore_ascii_case("status"))
            && str_at(a, "value").is_some_and(|v| v.eq_ignore_ascii_case("Open") || v.eq_ignore_ascii_case("Resolved"))
    }) {
        return Err(unavailable());
    }
    allquiet_item(&json!({"id":id.to_string(),"url":format!("{origin}/app/incidents/{id}"),"title":title,"attributes":attrs}))
}
