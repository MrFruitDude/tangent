//! Inbound halves of the monitoring connectors: one payload mapper per vendor on the inbound
//! endpoint (`POST /api/inbound/<token>/<vendor>`), on top of the alert lifecycle of `alerts.rs`.
//!
//! Each mapper reads the vendor's webhook body, checks its signature when the address has a
//! signing secret, and turns it into alert items: the record fires (files an issue, or reopens
//! the issue when it was closed: a regression), resolves (completes it), is ignored or muted
//! (cancels it), or carries a comment (added to the issue the record filed). Every item also
//! carries the record as an external link, so the issue shows the vendor's indicator and the
//! write-back (`writeback.rs`) knows where to send status changes and comments.
//!
//! **Linking.** A record already linked to an issue in the address's team (someone pasted its
//! URL, or a link written earlier) is not filed again: its first delivery attaches to that issue,
//! and from then on its lifecycle moves that issue ("file or link").
//!
//! Payload shapes and the docs they come from (fixtures in `server/tests/fixtures/monitoring/`):
//! - **Honeybadger** (docs.honeybadger.io/guides/integrations/webhook and payloads/v2): `{event:
//!   occurred|resolved|unresolved|assigned|commented, message, project, fault: {id, project_id,
//!   klass, message, url, environment, tags, assignee}, notice: {url, request: {url}}, actor,
//!   comment}`. Authenticated with the project's `Honeybadger-Token` header (or a Bearer token).
//! - **Spike** (docs.spike.sh): Tangent accepts a custom webhook carrying the incident
//!   as the REST API returns it (`counterId`, `_id`, `message`, `status` NACK|ACK|RES, `priority`
//!   p1-p5, `severity`, `service.name`), with an `event` such as `incident.triggered`. Shared
//!   secret header.
//! - **Flare** (flareapp.io/downloads/flare-api.yaml, `webhooks`): `{type: NewErrorOccurredNotification|
//!   ErrorReoccurredNotification|ErrorOccurredManyTimesNotification|ResolvedErrorReoccurredNotification,
//!   errorOccurrence: {error_id, exception_class, exception_message, …}}`, `{type: ErrorResolvedNotification|
//!   ErrorUnresolvedNotification|ErrorSnoozedNotification|ErrorUnsnoozedNotification, error: {id,
//!   exception_class, exception_message, latest_occurrence_url_on_flare, project}}` and
//!   `{type: ErrorNoteCreatedNotification, comment, user, error}`. `Signature`: hex HMAC-SHA256.
//! - **Rollbar** (docs.rollbar.com/docs/webhooks): `{event_name: new_item|occurrence|resolved_item|
//!   reactivated_item|reopened_item|exp_repeat_item|item_velocity|deploy, data: {url, item: {id,
//!   counter, title, environment, level, status, project_id}}}`. No signature: the address's
//!   secret goes in a header.
//! - **Laravel Nightwatch** (nightwatch.laravel.com/docs/webhooks): `{event: issue.opened|
//!   issue.resolved|issue.reopened|issue.ignored, webhook_id, payload: {issue: {id, number, title,
//!   url}}}`. `Nightwatch-Signature`: hex HMAC-SHA256 of the body.
//! - **Datadog**: a Webhooks-integration payload is a template the user writes; Tangent's is in
//!   docs/integrations/inbound.md. Monitor alerts: `{alert_id, alert_transition, title, body,
//!   link, priority, aggreg_key}` from `$ALERT_ID`, `$ALERT_TRANSITION` (Triggered, Re-Triggered,
//!   Warn, No Data, Recovered), `$EVENT_TITLE`, `$EVENT_MSG`, `$LINK`, `$PRIORITY`, `$AGGREG_KEY`.
//!   Cases: `{case: {id, key, title, description, status OPEN|IN_PROGRESS|CLOSED, priority P1-P5,
//!   url}, comment?}`. Shared secret header (the integration's custom headers).
//! - **Highlight** (highlight.io/docs/general/product-features/general-features/webhooks):
//!   `{Event: ERRORS_ALERT, AlertName, ErrorCount, ErrorTitle, ErrorURL, SessionURL,
//!   UserIdentifier, VisitedURL}`. The error group's secure id is the path segment after
//!   `/errors/` in `ErrorURL`. Shared secret header.

use super::Vendor;
use crate::adapters::{bad, check_signature, id_at, is_url, object, str_at};
use crate::alerts::{Item, Mapped, check_shared_secret, item, lines, link, occurrence, priority_word, set};
use crate::inbound::{Lifecycle, Target};
use crate::store::external_links::ExternalLink;
use crate::Store;
use axum::http::{HeaderMap, StatusCode};
use rusqlite::OptionalExtension;
use serde_json::{Value as Json, json};

type Failure = (StatusCode, String);

/// Comments the write-back sends start with this, so a vendor's webhook echoing them back is
/// not imported as a new comment.
pub const ECHO_MARK: &str = "From Tangent";

/// Map one monitoring vendor's delivery; `None` when `adapter` is not a monitoring vendor.
pub(crate) fn map(store: &Store, target: &Target, adapter: &str, headers: &HeaderMap, body: &[u8], now: i64) -> Option<Result<Mapped, Failure>> {
    let v = Vendor::parse(adapter).filter(|v| v.inbound())?;
    // A vendor Tangent writes back to (with the workspace's token) takes signed deliveries only:
    // an unsigned address could otherwise make records anyone can aim the write-back at.
    if !v.writes().is_empty() && target.signing_secret.is_none() {
        return Some(Err((
            StatusCode::UNAUTHORIZED,
            format!("{} deliveries need an address with a signing secret, because Tangent writes back to {} with the workspace's credentials: add one to this address", v.name(), v.name()),
        )));
    }
    let mapped = match v {
        Vendor::Honeybadger => honeybadger(target, headers, body),
        Vendor::Spike => spike(target, headers, body),
        Vendor::Flare => flare(target, headers, body),
        Vendor::Rollbar => rollbar(target, headers, body),
        Vendor::Nightwatch => nightwatch(target, headers, body),
        Vendor::Datadog => datadog(target, headers, body),
        Vendor::Highlight => highlight(target, headers, body),
        Vendor::Sentry => return None,
    };
    let _ = now;
    Some(mapped.map(|m| match m {
        Mapped::Items(items) => Mapped::Items(items.into_iter().map(|it| follow_links(store, target, it)).collect()),
        other => other,
    }))
}

/// A record that is already linked to an issue of the address's team, but was never filed by
/// this address, attaches to that issue instead of filing a new one.
fn follow_links(store: &Store, target: &Target, mut it: Item) -> Item {
    let (Some(link), Some((source, ext))) = (it.external.clone(), it.delivery.source.clone()) else { return it };
    if it.delivery.attach_to.is_some() || crate::inbound::seen(store, &target.team_id, &source, &ext).is_some() {
        return it;
    }
    let linked: Option<String> = store
        .with_conn(|c| {
            c.query_row(
                "SELECT a.issue_id FROM attachments a JOIN issues i ON i.id = a.issue_id WHERE a.source = ?1 \
                 AND (a.url = ?3 OR a.id IN (SELECT attachment_id FROM monitoring_records WHERE vendor = ?1 AND external_id = ?2)) \
                 AND i.team_id = ?4 AND i.archived_at IS NULL ORDER BY a.created_at LIMIT 1",
                rusqlite::params![link.source, link.external_id, link.url, target.team_id],
                |r| r.get(0),
            )
            .optional()
        })
        .ok()
        .flatten();
    if let Some(issue) = linked {
        it.delivery.attach_to = Some(issue);
        // A comment for a linked record lands as itself, not as the record's summary.
        it.only_if_seen = false;
    }
    it
}

fn record(it: &mut Item, v: Vendor, external_id: &str, url: Option<&str>, title: &str, subtitle: Option<String>) {
    // Only the vendor's own id form becomes a record the write-back follows.
    if !super::valid_external_id(v, external_id) {
        return;
    }
    if let Some(u) = url.filter(|u| is_url(u)) {
        it.external = Some(ExternalLink {
            issue_id: String::new(),
            source: v.id().into(),
            external_id: external_id.into(),
            url: u.into(),
            title: Some(title.chars().take(200).collect()),
            subtitle,
            metadata: None,
        });
    }
}

/// A comment from the vendor on a record filed before (skipped when it is one Tangent sent).
fn comment_item(v: Vendor, source_id: &str, comment_id: String, author: Option<&str>, body: &str) -> Option<Item> {
    let text = body.trim();
    if text.is_empty() || text.starts_with(ECHO_MARK) {
        return None;
    }
    let mut it = item(String::new(), String::new(), (v.id(), source_id.to_string()), Lifecycle::File);
    it.delivery.follow_up = Some(match author {
        Some(a) => format!("**{a}** commented in {}:\n\n{text}", v.name()),
        None => format!("Comment from {}:\n\n{text}", v.name()),
    });
    it.only_if_seen = true;
    it.message = Some((format!("{}-comment", v.id()), comment_id));
    Some(it)
}

fn note(v: Vendor, l: Lifecycle) -> String {
    match l {
        Lifecycle::Resolve => format!("Resolved in {}.", v.name()),
        Lifecycle::Cancel => format!("Ignored in {}.", v.name()),
        _ => format!("Reopened in {}: it happened again.", v.name()),
    }
}

fn skip(why: String) -> Result<Mapped, Failure> {
    Ok(Mapped::Skip(why))
}

// ---- Honeybadger --------------------------------------------------------------------------------

fn honeybadger(target: &Target, headers: &HeaderMap, body: &[u8]) -> Result<Mapped, Failure> {
    if let Some(secret) = target.signing_secret.as_deref() {
        let sent = headers.get("honeybadger-token").and_then(|v| v.to_str().ok()).map(str::trim);
        match sent {
            Some(s) if crate::adapters::same(s, secret) => {}
            Some(_) => return Err((StatusCode::UNAUTHORIZED, "the Honeybadger-Token does not match this address's signing secret".into())),
            None => check_shared_secret(target, headers).map_err(|(s, _)| (s, "this address needs Honeybadger's Honeybadger-Token header (the address's signing secret)".to_string()))?,
        }
    }
    let v = Vendor::Honeybadger;
    let o = Json::Object(object(body)?);
    let event = str_at(&o, "event").ok_or_else(|| bad("event is missing"))?.to_string();
    let Some(fault) = o.get("fault").filter(|f| f.is_object()) else { return skip(format!("Honeybadger event '{event}' is not about an error")) };
    let fid = id_at(fault, "id").ok_or_else(|| bad("fault.id is missing"))?;
    let pid = id_at(fault, "project_id").or_else(|| o.get("project").and_then(|p| id_at(p, "id"))).ok_or_else(|| bad("fault.project_id is missing"))?;
    let ext = format!("{pid}/{fid}");
    let url = str_at(fault, "url").map(str::to_string);
    if event == "commented" {
        let c = o.get("comment").cloned().unwrap_or(Json::Null);
        let author = c.get("author").and_then(|a| str_at(a, "name").or(str_at(a, "email"))).or_else(|| o.get("actor").and_then(|a| str_at(a, "name"))).map(str::to_string);
        let cid = id_at(&c, "id").unwrap_or_else(|| format!("{ext}:{}", crate::adapters::hex(&crate::adapters::hmac_bytes("hb", str_at(&c, "body").unwrap_or_default().as_bytes()))));
        return Ok(match comment_item(v, &ext, cid, author.as_deref(), str_at(&c, "body").unwrap_or_default()) {
            Some(it) => Mapped::Items(vec![it]),
            None => Mapped::Skip("an empty comment, or one Tangent sent".into()),
        });
    }
    let lifecycle = match event.as_str() {
        "occurred" | "unresolved" | "rate_exceeded" | "volume_spike" => Lifecycle::Firing,
        "resolved" => Lifecycle::Resolve,
        "assigned" => Lifecycle::Firing,
        other => return skip(format!("Honeybadger event '{other}' is not handled")),
    };
    let klass = str_at(fault, "klass").unwrap_or("Error");
    let message = str_at(fault, "message").unwrap_or_default();
    let title = if message.is_empty() { klass.to_string() } else { format!("{klass}: {message}") };
    let env = str_at(fault, "environment").map(str::to_string);
    let mut description = lines(&[
        ("Error", Some(title.clone())),
        ("Project", o.get("project").and_then(|p| str_at(p, "name")).map(str::to_string)),
        ("Environment", env.clone()),
        ("Location", match (str_at(fault, "component"), str_at(fault, "action")) {
            (Some(c), Some(a)) => Some(format!("{c}#{a}")),
            (Some(c), None) => Some(c.to_string()),
            _ => None,
        }),
        ("Request", o.get("notice").and_then(|n| n.get("request")).and_then(|r| str_at(r, "url")).map(str::to_string)),
        ("Occurrences", id_at(fault, "notices_count")),
    ]);
    description.push_str("\n\n---\n\nFrom Honeybadger.");
    let mut it = item(title.clone(), description, (v.id(), ext.clone()), lifecycle);
    if event != "assigned" {
        it.delivery.follow_up = Some(note(v, lifecycle));
    }
    if let Some(email) = fault.get("assignee").and_then(|a| str_at(a, "email")) {
        set(&mut it, "assignee", json!(email));
    }
    link(&mut it.delivery, "Honeybadger fault", url.as_deref());
    occurrence(&mut it.delivery, "Honeybadger notice", o.get("notice").and_then(|n| str_at(n, "url")));
    record(&mut it, v, &ext, url.as_deref(), &title, env);
    Ok(Mapped::Items(vec![it]))
}

// ---- Spike --------------------------------------------------------------------------------------

fn spike(target: &Target, headers: &HeaderMap, body: &[u8]) -> Result<Mapped, Failure> {
    check_shared_secret(target, headers)?;
    spike_payload(Json::Object(object(body)?))
}

pub(super) fn spike_payload(o: Json) -> Result<Mapped, Failure> {
    let v = Vendor::Spike;
    let inc = o.get("incident").filter(|i| i.is_object()).unwrap_or(&o);
    let id = id_at(inc, "counterId").or_else(|| id_at(inc, "_id")).or_else(|| id_at(inc, "id")).ok_or_else(|| bad("the incident's counterId is missing"))?;
    let event = str_at(&o, "event").unwrap_or_default().to_ascii_lowercase();
    let status = str_at(inc, "status").unwrap_or_default().to_ascii_uppercase();
    if event.contains("note") || event.contains("comment") {
        let n = o.get("note").or(o.get("comment")).cloned().unwrap_or(Json::Null);
        if n["archived"] == true {
            return Ok(Mapped::Skip("archived Spike note".into()));
        }
        let text = n.as_str().map(str::to_string).or_else(|| str_at(&n, "content").or(str_at(&n, "body")).or(str_at(&n, "message")).map(str::to_string)).unwrap_or_default();
        let author = n.get("author").or(n.get("user")).and_then(|u| str_at(u, "name").or(str_at(u, "email"))).map(str::to_string);
        let cid = id_at(&n, "_id").or_else(|| id_at(&n, "id")).unwrap_or_else(|| format!("{id}:{}", crate::adapters::hex(&crate::adapters::hmac_bytes("spike", text.as_bytes()))));
        return Ok(match comment_item(v, &id, cid, author.as_deref(), &text) {
            Some(it) => Mapped::Items(vec![it]),
            None => Mapped::Skip("an empty note, or one Tangent sent".into()),
        });
    }
    let lifecycle = if event.ends_with("resolved") || status == "RES" || status == "RESOLVED" {
        Lifecycle::Resolve
    } else {
        Lifecycle::Firing
    };
    let title = str_at(inc, "message").or(str_at(inc, "title")).unwrap_or("Spike incident").to_string();
    let service = inc.get("service").and_then(|s| str_at(s, "name").map(str::to_string)).or_else(|| str_at(inc, "service").map(str::to_string));
    let url = str_at(inc, "url").or(str_at(inc, "link")).map(str::to_string).unwrap_or_else(|| format!("https://app.spike.sh/incidents/{id}"));
    let mut description = lines(&[("Incident", Some(id.clone())), ("Service", service.clone()), ("Severity", str_at(inc, "severity").map(str::to_uppercase))]);
    description.push_str("\n\n---\n\nFrom Spike.");
    let mut it = item(title.clone(), description, (v.id(), id.clone()), lifecycle);
    it.delivery.acknowledged = status == "ACK" || event == "incident.acknowledged";
    it.delivery.follow_up = Some(if it.delivery.acknowledged {
        let who = o.get("acknowledged_by").or(inc.get("acknowledgedBy")).and_then(|u| str_at(u, "name").or(str_at(u, "email")));
        match who {
            Some(w) => format!("Acknowledged in Spike by {w}."),
            None => "Acknowledged in Spike.".into(),
        }
    } else { note(v, lifecycle) });
    if let Some(p) = str_at(inc, "priority").map(|p| if p.eq_ignore_ascii_case("p5") { "p4" } else { p }).and_then(priority_word) {
        set(&mut it, "priority", json!(p));
    }
    link(&mut it.delivery, "Spike incident", Some(&url));
    record(&mut it, v, &id, Some(&url), &title, service);
    Ok(Mapped::Items(vec![it]))
}

// ---- Flare --------------------------------------------------------------------------------------

fn flare(target: &Target, headers: &HeaderMap, body: &[u8]) -> Result<Mapped, Failure> {
    check_signature(target, headers, &["signature"], body)?;
    let v = Vendor::Flare;
    let o = Json::Object(object(body)?);
    let kind = str_at(&o, "type").ok_or_else(|| bad("type (the notification) is missing"))?.to_string();
    let (error, lifecycle): (Json, Lifecycle) = match kind.as_str() {
        "NewErrorOccurredNotification" | "ErrorReoccurredNotification" | "ErrorOccurredManyTimesNotification" | "ResolvedErrorReoccurredNotification" => {
            let occ = o.get("errorOccurrence").cloned().ok_or_else(|| bad("errorOccurrence is missing"))?;
            // The occurrence names its error by `error_id` (or a nested `error`).
            let mut e = occ.get("error").filter(|e| e.is_object()).cloned().unwrap_or_else(|| json!({}));
            for k in ["exception_class", "exception_message", "stage", "entry_point_value"] {
                if e.get(k).is_none() && let Some(val) = occ.get(k) {
                    e[k] = val.clone();
                }
            }
            if e.get("id").is_none() {
                e["id"] = occ.get("error_id").cloned().unwrap_or(Json::Null);
            }
            e["occurrence_id"] = occ.get("id").cloned().unwrap_or(Json::Null);
            (e, Lifecycle::Firing)
        }
        "ErrorResolvedNotification" => (o.get("error").cloned().unwrap_or(Json::Null), Lifecycle::Resolve),
        "ErrorUnresolvedNotification" | "ErrorUnsnoozedNotification" => (o.get("error").cloned().unwrap_or(Json::Null), Lifecycle::Firing),
        "ErrorSnoozedNotification" => (o.get("error").cloned().unwrap_or(Json::Null), Lifecycle::Cancel),
        "ErrorNoteCreatedNotification" => {
            let e = o.get("error").cloned().unwrap_or(Json::Null);
            let id = id_at(&e, "id").ok_or_else(|| bad("error.id is missing"))?;
            let text = str_at(&o, "comment").unwrap_or_default().to_string();
            let cid = format!("{id}:{}", crate::adapters::hex(&crate::adapters::hmac_bytes("flare", text.as_bytes())));
            return Ok(match comment_item(v, &id, cid, str_at(&o, "user"), &text) {
                Some(it) => Mapped::Items(vec![it]),
                None => Mapped::Skip("an empty note, or one Tangent sent".into()),
            });
        }
        other => return skip(format!("Flare notification '{other}' is not about an error")),
    };
    let id = id_at(&error, "id").ok_or_else(|| bad("the error id is missing"))?;
    let class = str_at(&error, "exception_class").unwrap_or("Error");
    let message = str_at(&error, "exception_message").unwrap_or_default();
    let title = if message.is_empty() { class.to_string() } else { format!("{class}: {message}") };
    let project = error.get("project").cloned().unwrap_or(Json::Null);
    let url = str_at(&error, "latest_occurrence_url_on_flare")
        .map(str::to_string)
        .or_else(|| id_at(&project, "id").map(|p| format!("https://flareapp.io/projects/{p}/errors/{id}")))
        .unwrap_or_else(|| format!("https://flareapp.io/errors/{id}"));
    let mut description = lines(&[
        ("Error", Some(title.clone())),
        ("Project", str_at(&project, "name").map(str::to_string)),
        ("Stage", str_at(&error, "stage").map(str::to_string)),
        ("Entry point", str_at(&error, "entry_point_value").map(str::to_string)),
        ("Occurrences", id_at(&error, "occurrence_count")),
    ]);
    description.push_str("\n\n---\n\nFrom Flare.");
    let mut it = item(title.clone(), description, (v.id(), id.clone()), lifecycle);
    it.delivery.follow_up = Some(match kind.as_str() {
        "ErrorSnoozedNotification" => "Snoozed in Flare.".into(),
        _ => note(v, lifecycle),
    });
    link(&mut it.delivery, "Flare error", Some(&url));
    record(&mut it, v, &id, Some(&url), &title, str_at(&error, "stage").map(str::to_string));
    Ok(Mapped::Items(vec![it]))
}

// ---- Rollbar ------------------------------------------------------------------------------------

fn rollbar(target: &Target, headers: &HeaderMap, body: &[u8]) -> Result<Mapped, Failure> {
    check_shared_secret(target, headers)?;
    let v = Vendor::Rollbar;
    let o = Json::Object(object(body)?);
    let event = str_at(&o, "event_name").ok_or_else(|| bad("event_name is missing"))?.to_string();
    let lifecycle = match event.as_str() {
        "new_item" | "occurrence" | "reactivated_item" | "reopened_item" | "exp_repeat_item" | "item_velocity" => Lifecycle::Firing,
        "resolved_item" => Lifecycle::Resolve,
        other => return skip(format!("Rollbar event '{other}' is not about an item")),
    };
    let data = o.get("data").cloned().unwrap_or(Json::Null);
    let it_json = data.get("item").cloned().ok_or_else(|| bad("data.item is missing"))?;
    let id = id_at(&it_json, "id").ok_or_else(|| bad("data.item.id is missing"))?;
    let title = str_at(&it_json, "title").unwrap_or("Rollbar item").to_string();
    let url = str_at(&data, "url").map(str::to_string);
    let env = str_at(&it_json, "environment").map(str::to_string);
    let mut description = lines(&[
        ("Item", id_at(&it_json, "counter").map(|c| format!("#{c}"))),
        ("Environment", env.clone()),
        ("Occurrences", id_at(&it_json, "total_occurrences")),
        ("Language", it_json.get("last_occurrence").and_then(|l| str_at(l, "language")).map(str::to_string)),
    ]);
    description.push_str("\n\n---\n\nFrom Rollbar.");
    let mut it = item(title.clone(), description, (v.id(), id.clone()), lifecycle);
    it.delivery.follow_up = Some(note(v, lifecycle));
    let level = it_json.get("level").and_then(Json::as_i64).map(|l| match l {
        50.. => 1,
        40..=49 => 2,
        30..=39 => 3,
        _ => 4,
    });
    if let Some(p) = level {
        set(&mut it, "priority", json!(p));
    }
    link(&mut it.delivery, "Rollbar item", url.as_deref());
    record(&mut it, v, &id, url.as_deref(), &title, env);
    Ok(Mapped::Items(vec![it]))
}

// ---- Laravel Nightwatch -------------------------------------------------------------------------

fn nightwatch(target: &Target, headers: &HeaderMap, body: &[u8]) -> Result<Mapped, Failure> {
    check_signature(target, headers, &["nightwatch-signature"], body)?;
    let v = Vendor::Nightwatch;
    let o = Json::Object(object(body)?);
    let event = str_at(&o, "event").ok_or_else(|| bad("event is missing"))?.to_string();
    let lifecycle = match event.as_str() {
        "issue.opened" | "issue.reopened" => Lifecycle::Firing,
        "issue.resolved" => Lifecycle::Resolve,
        "issue.ignored" => Lifecycle::Cancel,
        other => return skip(format!("Nightwatch event '{other}' is not about an issue")),
    };
    let issue = o.get("payload").and_then(|p| p.get("issue")).or(o.get("issue")).cloned().ok_or_else(|| bad("payload.issue is missing"))?;
    let id = id_at(&issue, "id").ok_or_else(|| bad("payload.issue.id is missing"))?;
    let title = str_at(&issue, "title").unwrap_or("Nightwatch issue").to_string();
    let url = str_at(&issue, "url").map(str::to_string);
    let number = id_at(&issue, "number").map(|n| if n.starts_with('#') { n } else { format!("#{n}") });
    let mut description = lines(&[("Issue", number.clone()), ("Type", str_at(&issue, "type").map(str::to_string)), ("Application", o.get("payload").and_then(|p| p.get("application")).and_then(|a| str_at(a, "name")).map(str::to_string))]);
    description.push_str("\n\n---\n\nFrom Laravel Nightwatch.");
    let mut it = item(title.clone(), description, (v.id(), id.clone()), lifecycle);
    it.delivery.follow_up = Some(note(v, lifecycle));
    link(&mut it.delivery, "Nightwatch issue", url.as_deref());
    record(&mut it, v, &id, url.as_deref(), &title, number);
    Ok(Mapped::Items(vec![it]))
}

// ---- Datadog ------------------------------------------------------------------------------------

fn datadog(target: &Target, headers: &HeaderMap, body: &[u8]) -> Result<Mapped, Failure> {
    check_shared_secret(target, headers)?;
    let v = Vendor::Datadog;
    let o = Json::Object(crate::alerts::lenient::object(body)?);
    if let Some(case) = o.get("case").filter(|c| c.is_object()) {
        let id = id_at(case, "id").ok_or_else(|| bad("case.id is missing"))?;
        let ext = format!("case:{id}");
        if let Some(c) = o.get("comment").filter(|c| !c.is_null()) {
            let text = c.as_str().map(str::to_string).or_else(|| str_at(c, "comment").or(str_at(c, "body")).map(str::to_string)).unwrap_or_default();
            let author = c.get("author").and_then(|a| str_at(a, "name").or(str_at(a, "email"))).map(str::to_string);
            let cid = id_at(c, "id").unwrap_or_else(|| format!("{ext}:{}", crate::adapters::hex(&crate::adapters::hmac_bytes("dd", text.as_bytes()))));
            return Ok(match comment_item(v, &ext, cid, author.as_deref(), &text) {
                Some(it) => Mapped::Items(vec![it]),
                None => Mapped::Skip("an empty comment, or one Tangent sent".into()),
            });
        }
        let lifecycle = match str_at(case, "status").unwrap_or("OPEN").to_ascii_uppercase().as_str() {
            "CLOSED" | "RESOLVED" => Lifecycle::Resolve,
            "ARCHIVED" => Lifecycle::Cancel,
            _ => Lifecycle::Firing,
        };
        let key = str_at(case, "key").map(str::to_string);
        let title = str_at(case, "title").unwrap_or("Datadog case").to_string();
        let url = str_at(case, "url").map(str::to_string);
        let mut description = str_at(case, "description").map(|d| format!("{d}\n\n")).unwrap_or_default();
        description.push_str(&format!("---\n\nFrom Datadog case {}.", key.clone().unwrap_or_else(|| id.clone())));
        let mut it = item(title.clone(), description, (v.id(), ext.clone()), lifecycle);
        it.delivery.follow_up = Some(match lifecycle {
            Lifecycle::Resolve => "Closed in Datadog.".into(),
            Lifecycle::Cancel => "Archived in Datadog.".into(),
            _ => "Reopened in Datadog.".into(),
        });
        it.delivery.update.insert("title".into(), json!(title));
        if let Some(p) = str_at(case, "priority").map(|p| if p.eq_ignore_ascii_case("p5") { "p4" } else { p }).and_then(priority_word) {
            set(&mut it, "priority", json!(p));
        }
        if let Some(email) = case.get("assignee").and_then(|a| str_at(a, "email")) {
            set(&mut it, "assignee", json!(email));
        }
        link(&mut it.delivery, "Datadog case", url.as_deref());
        record(&mut it, v, &ext, url.as_deref(), &title, key);
        return Ok(Mapped::Items(vec![it]));
    }
    let monitor = id_at(&o, "alert_id").ok_or_else(|| bad("send a case object or a monitor alert (alert_id); see docs/integrations/inbound.md"))?;
    let transition = str_at(&o, "alert_transition").unwrap_or("Triggered").to_string();
    let lifecycle = match transition.to_ascii_lowercase().as_str() {
        "recovered" | "ok" | "resolved" => Lifecycle::Resolve,
        "triggered" | "re-triggered" | "warn" | "re-warn" | "no data" | "re-no data" | "alert" => Lifecycle::Firing,
        other => return skip(format!("Datadog transition '{other}' is not handled")),
    };
    let group = str_at(&o, "aggreg_key").filter(|k| !k.starts_with('$')).map(str::to_string);
    let ext = match &group {
        Some(g) => format!("monitor:{monitor}:{g}"),
        None => format!("monitor:{monitor}"),
    };
    let title = str_at(&o, "title").unwrap_or("Datadog monitor alert").trim_start_matches("[Triggered] ").trim_start_matches("[Recovered] ").to_string();
    let url = str_at(&o, "link").map(str::to_string);
    let mut description = str_at(&o, "body").map(|b| format!("{b}\n\n")).unwrap_or_default();
    description.push_str(&format!("---\n\nFrom Datadog monitor {monitor}."));
    let mut it = item(title.clone(), description, (v.id(), ext.clone()), lifecycle);
    it.delivery.follow_up = Some(match lifecycle {
        Lifecycle::Resolve => "Recovered in Datadog.".into(),
        _ => format!("{transition} again in Datadog."),
    });
    if let Some(p) = str_at(&o, "priority").map(|p| if p.eq_ignore_ascii_case("p5") { "p4" } else { p }).and_then(priority_word) {
        set(&mut it, "priority", json!(p));
    }
    link(&mut it.delivery, "Datadog monitor", url.as_deref());
    record(&mut it, v, &ext, url.as_deref(), &title, group);
    Ok(Mapped::Items(vec![it]))
}

// ---- Highlight ----------------------------------------------------------------------------------

fn highlight(target: &Target, headers: &HeaderMap, body: &[u8]) -> Result<Mapped, Failure> {
    check_shared_secret(target, headers)?;
    let v = Vendor::Highlight;
    let o = Json::Object(object(body)?);
    let event = str_at(&o, "Event").unwrap_or("ERRORS_ALERT").to_string();
    if event != "ERRORS_ALERT" && event != "ERROR_ALERT" {
        return skip(format!("Highlight event '{event}' is not an error alert"));
    }
    let url = str_at(&o, "ErrorURL").ok_or_else(|| bad("ErrorURL is missing"))?.to_string();
    let secure = url.split("/errors/").nth(1).and_then(|r| r.split(['/', '?', '#']).next()).filter(|s| !s.is_empty()).ok_or_else(|| bad("ErrorURL names no error group"))?.to_string();
    let group_url = url.split("/instances/").next().unwrap_or(&url).to_string();
    let title = str_at(&o, "ErrorTitle").unwrap_or("Highlight error").to_string();
    let mut description = lines(&[
        ("Error", Some(title.clone())),
        ("Alert", str_at(&o, "AlertName").map(str::to_string)),
        ("Count", id_at(&o, "ErrorCount")),
        ("User", str_at(&o, "UserIdentifier").map(str::to_string)),
        ("Page", str_at(&o, "VisitedURL").map(str::to_string)),
    ]);
    description.push_str("\n\n---\n\nFrom Highlight.");
    let mut it = item(title.clone(), description, (v.id(), secure.clone()), Lifecycle::Firing);
    it.delivery.follow_up = Some(note(v, Lifecycle::Firing));
    link(&mut it.delivery, "Highlight error", Some(&group_url));
    occurrence(&mut it.delivery, "Highlight session", str_at(&o, "SessionURL"));
    record(&mut it, v, &secure, Some(&group_url), &title, str_at(&o, "AlertName").map(str::to_string));
    Ok(Mapped::Items(vec![it]))
}
