//! Better Stack Errors (error tracking) outgoing webhooks, on the `betterstack` adapter.
//!
//! betterstack.com/docs/errors/integrations/outgoing-webhooks/: an error webhook posts
//! `{"data": {id, type: "error", attributes: {event, application_id, application_name, team_id,
//! error_url, error_type, error_message, call_site_function, call_site_file, first_seen,
//! last_seen, environment, notify_threshold, previous_state}}}`. `event` is `new_error`,
//! `threshold`, `spike`, `reoccurred`, `resolved`, `ignored` or `unresolved`. Requests are not
//! signed; Better Stack offers custom headers and Basic auth instead, so the address's secret
//! goes in `X-Tangent-Secret` or as the Basic auth password. A release webhook (`type:
//! release`) is acknowledged and files nothing.
//!
//! One issue per error (`data.id`): a new error files it at High, a spike makes it Urgent,
//! `resolved` completes it, `ignored` cancels it, and `reoccurred` or `unresolved` reopens it.

use super::{Item, Mapped, item, lines, link, s, set};
use crate::adapters::{bad, id_at, str_at, text_of};
use crate::inbound::Lifecycle;
use axum::http::StatusCode;
use serde_json::{Value as Json, json};

pub(super) fn error(data: &Json) -> Result<Mapped, (StatusCode, String)> {
    let id = id_at(data, "id").ok_or_else(|| bad("data.id (the error) is missing"))?;
    let a = data.get("attributes").cloned().unwrap_or(json!({}));
    let event = str_at(&a, "event").unwrap_or("new_error").to_string();
    let lifecycle = match event.as_str() {
        "resolved" => Lifecycle::Resolve,
        "ignored" => Lifecycle::Cancel,
        _ => Lifecycle::Firing,
    };
    let ty = str_at(&a, "error_type").unwrap_or("Error");
    let message = str_at(&a, "error_message").unwrap_or("");
    let title = if message.is_empty() { ty.to_string() } else { format!("{ty}: {message}") };
    let call_site = match (str_at(&a, "call_site_function"), str_at(&a, "call_site_file")) {
        (Some(f), Some(file)) => Some(format!("`{f}` in {file}")),
        (Some(f), None) => Some(format!("`{f}`")),
        (None, Some(file)) => Some(file.to_string()),
        (None, None) => None,
    };
    let description = lines(&[
        ("Error", Some(title.clone())),
        ("Application", s(str_at(&a, "application_name"))),
        ("Environment", s(str_at(&a, "environment"))),
        ("Call site", call_site),
        ("First seen", s(str_at(&a, "first_seen"))),
        ("Last seen", s(str_at(&a, "last_seen"))),
        ("Threshold", a.get("notify_threshold").map(text_of).filter(|v| !v.is_empty())),
    ]) + "\n\n---\n\nFiled from Better Stack error tracking.";
    let mut it: Item = item(title, description, ("betterstack-error", id), lifecycle);
    it.input.insert("labels".into(), json!(["Bug"]));
    // A new error is High; a spike makes it Urgent. Other events leave the priority as it is.
    match event.as_str() {
        "spike" => set(&mut it, "priority", json!(1)),
        "new_error" | "threshold" => {
            it.input.insert("priority".into(), json!(2));
        }
        _ => {}
    }
    link(&mut it.delivery, "Better Stack error", str_at(&a, "error_url"));
    it.delivery.follow_up = Some(match lifecycle {
        Lifecycle::Resolve => "Resolved in Better Stack.".to_string(),
        Lifecycle::Cancel => "Ignored in Better Stack.".to_string(),
        _ if event == "reoccurred" => format!("The error came back in Better Stack (it was {}).", str_at(&a, "previous_state").unwrap_or("closed")),
        _ => "Unresolved again in Better Stack.".to_string(),
    });
    Ok(Mapped::Items(vec![it]))
}
