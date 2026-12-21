//! Alert, incident and security-finding intake: vendor adapters on the inbound endpoint
//! (`POST /api/inbound/<token>/<adapter>`) for tools that send outbound webhooks, and the
//! lifecycle every alert shares.
//!
//! An alert is filed once per external id (`inbound_sources`, keyed by team, source and id).
//! Later deliveries for the same id bring that issue up to date instead of filing again:
//! a resolved alert or fixed finding moves the issue to the team's first completed state, a
//! dismissed one to canceled, and an alert that fires again reopens a closed issue. Changes are
//! written through `Store::mutate` as the system "Inbound" user, so they reach sync, history,
//! webhooks and access scopes like any other edit. A delivery can also attach to an existing
//! issue (`attach_to`) instead of filing one: its links are added and its text becomes a comment.
//!
//! Payload shapes, signature schemes and the docs each came from are listed per adapter below
//! and in docs/integrations/inbound.md. Fixtures are in `server/tests/fixtures/alerts/`.

use crate::adapters::{bad, check_signature, hex, hmac_bytes, id_at, is_url, object, same, str_at, text_of};
use crate::inbound::{self, Delivery, INBOUND_USER_ID, Lifecycle, Target};
use crate::lookup;
use crate::store::{Mutation, Store};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use base64::Engine;
use rusqlite::OptionalExtension;
use serde_json::{Map, Value as Json, json};
use sha2::{Digest, Sha256};

pub(crate) mod allquiet_api;
mod betterstack_errors;
pub mod lenient;
pub mod tracking;

type Failure = (StatusCode, String);

/// One issue's worth of a delivery: the generic inbound fields plus the delivery context.
pub(crate) struct Item {
    pub(crate) input: Map<String, Json>,
    pub(crate) delivery: Delivery,
    /// Only act when the delivery's source was filed before (a comment on an incident).
    pub(crate) only_if_seen: bool,
    /// `(source, id)` of this exact message, so a retried delivery is not applied twice.
    pub(crate) message: Option<(String, String)>,
    /// The vendor record as an external link (`source`, `external_id`, URL) put on the issue the
    /// delivery filed or updated, so the record's two-way connector can write back to it
    /// (monitoring/writeback.rs). `issue_id` is filled in after filing.
    pub(crate) external: Option<crate::store::external_links::ExternalLink>,
}

pub(crate) enum Mapped {
    Items(Vec<Item>),
    Skip(String),
    /// An on-call shift changed (incident.io): the team's triage duty follows it.
    Shift(Json),
}

/// Handle the alert adapters; `None` when `adapter` is not one of them.
pub fn handle(store: &Store, public_url: &str, target: &Target, adapter: &str, headers: &HeaderMap, body: &[u8]) -> Option<Response> {
    let now = store.now_ms();
    let mapped = match adapter {
        "posthog" => posthog(target, headers, body, now),
        "incidentio" => incidentio(target, headers, body, now),
        "rootly" => rootly(target, headers, body, now),
        "betterstack" => betterstack(target, headers, body),
        "groundcover" => groundcover(target, headers, body),
        "aikido" => aikido(target, headers, body, now),
        "orca" => orca(store, target, headers, body),
        // Two-way monitoring connectors (monitoring/adapters.rs).
        other => crate::monitoring::adapters::map(store, target, other, headers, body, now)?,
    };
    let items = match mapped {
        Err(e) => return Some(inbound::respond(Err(e))),
        Ok(Mapped::Skip(reason)) => return Some(inbound::respond(Ok((StatusCode::OK, json!({ "skipped": reason }))))),
        Ok(Mapped::Shift(shift)) => return Some(inbound::respond(crate::triage_duty::apply_shift(store, target, &shift))),
        Ok(Mapped::Items(items)) => items,
    };
    // Most deliveries are one alert. Alertmanager-style groups and Rootly's action items can be
    // several: each is filed or updated on its own and the answers are listed under `results`.
    let single = items.len() == 1;
    let mut results = Vec::new();
    let mut created = false;
    for it in items {
        let r = one(store, public_url, target, it);
        if single {
            return Some(inbound::respond(r));
        }
        match r {
            Ok((status, body)) => {
                created |= status == StatusCode::CREATED;
                results.push(body);
            }
            Err((_, message)) => results.push(json!({ "error": { "message": message } })),
        }
    }
    let status = if created { StatusCode::CREATED } else { StatusCode::OK };
    Some(inbound::respond(Ok((status, json!({ "results": results })))))
}

pub(crate) fn one(store: &Store, public_url: &str, target: &Target, it: Item) -> Result<(StatusCode, Json), Failure> {
    let issue_of = |source: &Option<(String, String)>| source.as_ref().and_then(|(s, e)| inbound::seen(store, &target.team_id, s, e));
    if let Some(issue) = issue_of(&it.message) {
        let identifier = store.with_conn(|c| lookup::issue(c, &issue).map(|i| lookup::identifier(c, &i)).unwrap_or_default());
        return Ok((StatusCode::OK, json!({ "id": issue, "identifier": identifier, "url": format!("{public_url}/issue/{identifier}"), "duplicate": true, "ignored": {} })));
    }
    if it.only_if_seen && issue_of(&it.delivery.source).is_none() {
        return Ok((StatusCode::OK, json!({ "skipped": "this delivery is about something never filed here" })));
    }
    let message = it.message.clone();
    let external = it.external.clone();
    let r = inbound::file_issue(store, public_url, target, &it.input, it.delivery)?;
    if let (Some((s, e)), Some(id)) = (&message, r.1["id"].as_str()) {
        inbound::remember(store, &target.team_id, s, e, id);
    }
    if let (Some(mut link), Some(id)) = (external, r.1["id"].as_str()) {
        link.issue_id = id.to_string();
        crate::monitoring::link_record(store, &link);
    }
    Ok(r)
}

// ---- the generic body ----------------------------------------------------------------------

/// The generic JSON body's alert fields: `status` (`firing`, `resolved` or `canceled`), `comment`
/// (the note added when the state changes) and `attach_to` (an existing issue in the address's
/// team). With a status, `title`, `priority`, `assignee` and `due_date` also update an issue
/// filed earlier for the same `external_id`.
pub fn generic_fields(input: &mut Map<String, Json>, d: &mut Delivery) -> Result<(), String> {
    match input.remove("status") {
        None | Some(Json::Null) => {}
        Some(Json::String(s)) => {
            d.lifecycle = lifecycle_word(&s).ok_or_else(|| format!("status '{s}' is not one of firing, resolved, canceled"))?;
        }
        Some(_) => return Err("status must be firing, resolved or canceled".into()),
    }
    match input.remove("comment") {
        None | Some(Json::Null) => {}
        Some(Json::String(s)) => d.follow_up = Some(s),
        Some(_) => return Err("comment must be text".into()),
    }
    match input.remove("attach_to") {
        None | Some(Json::Null) => {}
        Some(Json::String(s)) if !s.trim().is_empty() => d.attach_to = Some(s.trim().to_string()),
        Some(_) => return Err("attach_to must be an issue identifier such as TNG-12".into()),
    }
    // On a lifecycle address, a delivery with an `external_id` is an open alert until it says
    // otherwise, so it holds its issue open when another alert on that issue resolves.
    d.tracked = d.source.is_some();
    if d.lifecycle != Lifecycle::File {
        for k in ["title", "priority", "assignee", "due_date"] {
            if let Some(v) = input.get(k).filter(|v| !v.is_null()) {
                d.update.insert(k.into(), v.clone());
            }
        }
    }
    Ok(())
}

fn lifecycle_word(s: &str) -> Option<Lifecycle> {
    Some(match s.trim().to_ascii_lowercase().as_str() {
        "firing" | "alerting" | "open" | "opened" | "triggered" | "started" | "reopened" | "active" => Lifecycle::Firing,
        "resolved" | "closed" | "fixed" | "done" | "completed" | "ok" => Lifecycle::Resolve,
        "canceled" | "cancelled" | "dismissed" | "ignored" | "not_doing" | "deleted" => Lifecycle::Cancel,
        _ => return None,
    })
}

// ---- lifecycle -------------------------------------------------------------------------------

/// What `bring_up_to_date` changed.
pub struct Changed {
    /// `resolved`, `canceled` or `reopened` when the issue's state moved.
    pub transition: Option<&'static str>,
    /// Names of the fields that changed.
    pub fields: Vec<String>,
    pub ignored: Json,
    /// Other alerts on the issue that are still open, when this one closed but the issue stays
    /// open because of them.
    pub still_open: i64,
    /// What happened when it differs from what was asked (a cancel completed the issue).
    pub note: Option<String>,
}

fn internal(e: impl std::fmt::Display) -> Failure {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

pub(crate) fn first_state(c: &rusqlite::Connection, team_id: &str, types: &[&str]) -> rusqlite::Result<Option<String>> {
    for ty in types {
        let found: Option<String> = c
            .query_row("SELECT id FROM workflow_states WHERE team_id = ?1 AND type = ?2 ORDER BY position LIMIT 1", [team_id, ty], |r| r.get(0))
            .optional()?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// At most this many occurrence links (`Delivery::occurrence_links`) with the same title on
/// one issue: the first few events and replays of an error, not every one of thousands.
pub const OCCURRENCE_LINKS_PER_TITLE: usize = 5;

/// Link attachments of a delivery that the issue does not carry yet: every new `links` URL,
/// and `occurrence_links` while fewer than `OCCURRENCE_LINKS_PER_TITLE` share their title.
fn new_links(c: &rusqlite::Connection, issue_id: &str, d: &Delivery) -> rusqlite::Result<Vec<(String, String)>> {
    let existing: Vec<(Option<String>, String)> = c
        .prepare("SELECT title, url FROM attachments WHERE issue_id = ?1 AND url IS NOT NULL")?
        .query_map([issue_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut have: Vec<String> = existing.iter().map(|(_, u)| u.clone()).collect();
    let mut titled: Vec<String> = existing.into_iter().filter_map(|(t, _)| t).collect();
    let mut out = Vec::new();
    for (title, url) in &d.links {
        if !have.contains(url) {
            have.push(url.clone());
            out.push((title.clone(), url.clone()));
        }
    }
    for (title, url) in &d.occurrence_links {
        if !have.contains(url) && titled.iter().filter(|t| *t == title).count() < OCCURRENCE_LINKS_PER_TITLE {
            have.push(url.clone());
            titled.push(title.clone());
            out.push((title.clone(), url.clone()));
        }
    }
    Ok(out)
}

fn mutation(entity: &str, id: String, kind: &str, data: Json) -> Mutation {
    Mutation { mutation_id: None, entity: entity.into(), id, kind: kind.into(), data: data.as_object().cloned().unwrap_or_default() }
}

/// Apply a later delivery for an alert filed before (`issue_id`): move the state as its
/// lifecycle says, update changed fields, add new links, and note a state change as a comment.
pub fn bring_up_to_date(store: &Store, issue_id: &str, d: &Delivery) -> Result<Changed, Failure> {
    let (batch, changed) = store
        .with_conn(|c| -> Result<(Vec<Mutation>, Changed), Failure> {
            let issue = lookup::issue(c, issue_id).map_err(|e| (StatusCode::NOT_FOUND, e))?;
            let team_id = issue["team_id"].as_str().unwrap_or_default().to_string();
            let current: Option<String> = c
                .query_row("SELECT type FROM workflow_states WHERE id = ?1", [issue["state_id"].as_str().unwrap_or_default()], |r| r.get(0))
                .optional()
                .map_err(internal)?;
            let closed = matches!(current.as_deref(), Some("completed" | "canceled"));
            // This alert's own state, then whether others on the same issue keep it open.
            let mut still_open = 0;
            if let Some((s, e)) = &d.source {
                tracking::mark(c, &team_id, s, e, tracking::state_of(d)).map_err(internal)?;
                if matches!(d.lifecycle, Lifecycle::Resolve | Lifecycle::Cancel) {
                    still_open = tracking::others_open(c, issue_id, s, e).map_err(internal)?;
                }
            }
            let (state, transition) = match d.lifecycle {
                _ if still_open > 0 => (None, None),
                Lifecycle::Resolve if current.as_deref() != Some("completed") => (first_state(c, &team_id, &["completed"]).map_err(internal)?, Some("resolved")),
                Lifecycle::Cancel if !closed => (first_state(c, &team_id, &["canceled", "completed"]).map_err(internal)?, Some("canceled")),
                Lifecycle::Firing if d.acknowledged && current.as_deref() != Some("started") => (first_state(c, &team_id, &["started"]).map_err(internal)?, Some("acknowledged")),
                Lifecycle::Firing if closed => (crate::store::workflow::default_state(c, &team_id).map_err(internal)?, Some("reopened")),
                _ => (None, None),
            };
            let mut transition = state.as_ref().and(transition);
            let mut note = None;
            // A team without a canceled state: the issue is completed instead, and said so.
            if transition == Some("canceled")
                && let Some(s) = &state
                && c.query_row("SELECT type FROM workflow_states WHERE id = ?1", [s], |r| r.get::<_, String>(0)).map_err(internal)? != "canceled"
            {
                transition = Some("resolved");
                note = Some("the team has no canceled state, so the issue was completed instead".to_string());
            }
            let mut data = Map::new();
            if let Some(s) = &state {
                data.insert("state_id".into(), json!(s));
            }
            let mut fields = Vec::new();
            let mut ignored = json!({});
            for (k, v) in &d.update {
                let value = match k.as_str() {
                    "title" => match v.as_str().map(str::trim).filter(|t| !t.is_empty()) {
                        Some(t) => ("title", json!(t.chars().take(500).collect::<String>())),
                        None => continue,
                    },
                    "priority" => ("priority", json!(lookup::priority(v).map_err(|e| (StatusCode::BAD_REQUEST, e))?)),
                    "due_date" => match v.as_str().filter(|s| crate::time::is_date(s)) {
                        Some(s) => ("due_date", json!(s)),
                        None => continue,
                    },
                    "assignee" => match member_by_email(c, &team_id, v.as_str().unwrap_or_default()).map_err(internal)? {
                        Some(id) => ("assignee_id", json!(id)),
                        None => {
                            ignored["assignee"] = v.clone();
                            continue;
                        }
                    },
                    _ => continue,
                };
                if issue.get(value.0) != Some(&value.1) {
                    data.insert(value.0.into(), value.1);
                    fields.push(k.clone());
                }
            }
            let mut batch = Vec::new();
            if !data.is_empty() {
                batch.push(mutation("issues", issue_id.to_string(), "update", Json::Object(data)));
            }
            for (title, url) in new_links(c, issue_id, d).map_err(internal)? {
                batch.push(mutation("attachments", uuid::Uuid::new_v4().to_string(), "create", json!({ "issue_id": issue_id, "kind": "link", "title": title, "url": url })));
            }
            if transition.is_some()
                && let Some(note) = d.follow_up.as_deref().filter(|t| !t.trim().is_empty())
            {
                batch.push(mutation("comments", uuid::Uuid::new_v4().to_string(), "create", json!({ "issue_id": issue_id, "body": note })));
            }
            Ok((batch, Changed { transition, fields, ignored, still_open, note }))
        })?;
    if !batch.is_empty() {
        store.mutate(INBOUND_USER_ID, Some("inbound"), &batch).map_err(|e| (StatusCode::BAD_REQUEST, e.message))?;
    }
    Ok(changed)
}

/// A person's id by email (any case) when they can be assigned an issue in `team_id`: an active
/// person, and a member of the team when it is private. `None` otherwise.
fn member_by_email(c: &rusqlite::Connection, team_id: &str, email: &str) -> rusqlite::Result<Option<String>> {
    if email.trim().is_empty() {
        return Ok(None);
    }
    c.query_row(
        "SELECT u.id FROM users u WHERE u.kind = 'person' AND u.active = 1 AND lower(u.email) = lower(?1) \
         AND (NOT COALESCE((SELECT private FROM teams WHERE id = ?2), 0) OR EXISTS (SELECT 1 FROM team_members m WHERE m.team_id = ?2 AND m.user_id = u.id))",
        [email.trim(), team_id],
        |r| r.get(0),
    )
    .optional()
}

/// Attach a delivery to an existing issue in the address's team: add its links, post its text
/// as a comment, and remember its source id so later deliveries update that issue.
pub fn attach(store: &Store, public_url: &str, target: &Target, input: &Map<String, Json>, d: Delivery, reference: &str) -> Result<(StatusCode, Json), Failure> {
    // An address only ever touches its own team: anything else is the same 404 as a missing issue.
    let issue = store
        .with_conn(|c| lookup::issue(c, reference).ok())
        .filter(|i| i["team_id"].as_str() == Some(target.team_id.as_str()))
        .ok_or_else(|| (StatusCode::NOT_FOUND, format!("no issue '{reference}' in this address's team")))?;
    let id = issue["id"].as_str().unwrap_or_default().to_string();
    if store.with_conn(|c| tracking::archived(c, &id)) {
        return Err((StatusCode::CONFLICT, format!("issue '{reference}' is archived; nothing was attached")));
    }
    store.ensure_system_user(INBOUND_USER_ID, "Inbound", "#8A8F98").map_err(internal)?;
    let text = d.follow_up.clone().filter(|t| !t.trim().is_empty()).or_else(|| {
        let title = input.get("title").and_then(Json::as_str).unwrap_or_default().trim();
        let description = input.get("description").and_then(Json::as_str).unwrap_or_default().trim();
        let joined = match (title.is_empty(), description.is_empty()) {
            (false, false) => format!("**{title}**\n\n{description}"),
            (false, true) => format!("**{title}**"),
            (true, false) => description.to_string(),
            (true, true) => return None,
        };
        Some(joined)
    });
    // A redelivery adds nothing: the comment goes in only with the first attach of a source.
    let repeat = d.source.as_ref().is_some_and(|(s, e)| inbound::seen(store, &target.team_id, s, e).is_some());
    let (batch, added) = store.with_conn(|c| -> Result<_, Failure> {
        let links = new_links(c, &id, &d).map_err(internal)?;
        let mut batch: Vec<Mutation> = links
            .iter()
            .map(|(title, url)| mutation("attachments", uuid::Uuid::new_v4().to_string(), "create", json!({ "issue_id": id, "kind": "link", "title": title, "url": url })))
            .collect();
        if !repeat && let Some(t) = &text {
            batch.push(mutation("comments", uuid::Uuid::new_v4().to_string(), "create", json!({ "issue_id": id, "body": t })));
        }
        Ok((batch, links.len()))
    })?;
    if !batch.is_empty() {
        store.mutate(INBOUND_USER_ID, Some("inbound"), &batch).map_err(|e| (StatusCode::BAD_REQUEST, e.message))?;
    }
    if let Some((s, e)) = &d.source {
        inbound::remember(store, &target.team_id, s, e, &id);
        // The attached alert now counts towards the issue: open until it resolves. The mark only
        // lands when this source maps to this issue (a source filed elsewhere keeps its own).
        store
            .with_conn(|c| c.execute("UPDATE inbound_sources SET alert_state = ?4 WHERE team_id = ?1 AND source = ?2 AND external_id = ?3 AND issue_id = ?5", rusqlite::params![target.team_id, s, e, tracking::state_of(&d), id]))
            .map_err(internal)?;
    }
    let identifier = store.with_conn(|c| lookup::identifier(c, &issue));
    Ok((StatusCode::OK, json!({ "id": id, "identifier": identifier, "url": format!("{public_url}/issue/{identifier}"), "attached": true, "links_added": added, "ignored": {} })))
}

// ---- signatures ------------------------------------------------------------------------------

const FIVE_MINUTES: i64 = 5 * 60;

/// Standard Webhooks (svix): `webhook-signature: v1,<base64>` over `<id>.<timestamp>.<body>`,
/// keyed with the secret after its `whsec_` prefix, base64-decoded. Also accepts the `svix-`
/// header names. Timestamps more than five minutes away are refused (replays).
pub(crate) fn check_standard_webhooks(target: &Target, headers: &HeaderMap, body: &[u8], now_ms: i64) -> Result<(), Failure> {
    let Some(secret) = target.signing_secret.as_deref() else { return Ok(()) };
    let get = |n: &str| headers.get(format!("webhook-{n}")).or(headers.get(format!("svix-{n}"))).and_then(|v| v.to_str().ok()).map(str::to_string);
    let unauthorized = |m: &str| Err((StatusCode::UNAUTHORIZED, m.to_string()));
    let (Some(id), Some(ts), Some(sigs)) = (get("id"), get("timestamp"), get("signature")) else {
        return unauthorized("this address needs a signed delivery (webhook-id, webhook-timestamp, webhook-signature)");
    };
    let Ok(ts_secs) = ts.trim().parse::<i64>() else { return unauthorized("webhook-timestamp is not a number") };
    if (now_ms / 1000 - ts_secs).abs() > FIVE_MINUTES {
        return unauthorized("webhook-timestamp is too far from now");
    }
    let key = match secret.strip_prefix("whsec_") {
        Some(b64) => base64::engine::general_purpose::STANDARD.decode(b64).map_err(|_| (StatusCode::UNAUTHORIZED, "the address's whsec_ secret is not base64".to_string()))?,
        None => secret.as_bytes().to_vec(),
    };
    let mut signed = format!("{id}.{}.", ts.trim()).into_bytes();
    signed.extend_from_slice(body);
    let expected = base64::engine::general_purpose::STANDARD.encode(hmac_key(&key, &signed));
    let ok = sigs.split_whitespace().filter_map(|s| s.strip_prefix("v1,")).any(|s| same(s, &expected));
    if ok { Ok(()) } else { unauthorized("the signature does not match this address's signing secret") }
}

fn hmac_key(key: &[u8], data: &[u8]) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// For vendors that sign nothing but let you add a header or Basic auth (Better Stack,
/// groundcover, All Quiet, Orca, PostHog): when the address has a signing secret,
/// `X-Tangent-Secret`, `Authorization: Bearer <secret>` or Basic auth with the secret as the
/// password must carry it.
pub(crate) fn check_shared_secret(target: &Target, headers: &HeaderMap) -> Result<(), Failure> {
    let Some(secret) = target.signing_secret.as_deref() else { return Ok(()) };
    let authorization = headers.get("authorization").and_then(|v| v.to_str().ok()).map(str::trim);
    let basic = authorization
        .and_then(|a| a.strip_prefix("Basic "))
        .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b.trim()).ok())
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|pair| pair.split_once(':').map(|(_, password)| password.to_string()));
    let sent = headers
        .get("x-tangent-secret")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .or_else(|| authorization.and_then(|a| a.strip_prefix("Bearer ")).map(|s| s.trim().to_string()))
        .or(basic);
    match sent.as_deref() {
        Some(s) if same(s, secret) => Ok(()),
        Some(_) => Err((StatusCode::UNAUTHORIZED, "the secret header does not match this address's signing secret".into())),
        None => Err((StatusCode::UNAUTHORIZED, "this address needs its secret in an X-Tangent-Secret header".into())),
    }
}

// ---- shared mapping helpers ------------------------------------------------------------------

pub(crate) fn item(title: String, description: String, source: (&str, String), lifecycle: Lifecycle) -> Item {
    let mut input = Map::new();
    input.insert("title".into(), json!(title.lines().next().unwrap_or_default().chars().take(500).collect::<String>()));
    input.insert("description".into(), json!(description));
    let delivery = Delivery { source: Some((source.0.to_string(), source.1)), lifecycle, ..Delivery::default() };
    Item { input, delivery, only_if_seen: false, message: None, external: None }
}

pub(crate) fn link(d: &mut Delivery, title: &str, url: Option<&str>) {
    if let Some(u) = url.filter(|u| is_url(u)) {
        d.links.push((title.to_string(), u.to_string()));
    }
}

pub(crate) fn occurrence(d: &mut Delivery, title: &str, url: Option<&str>) {
    if let Some(u) = url.filter(|u| is_url(u)) {
        d.occurrence_links.push((title.to_string(), u.to_string()));
    }
}

/// Set a field both on a new issue and as an update for an issue filed before.
pub(crate) fn set(it: &mut Item, key: &str, value: Json) {
    if value.is_null() {
        return;
    }
    it.input.insert(key.into(), value.clone());
    it.delivery.update.insert(key.into(), value);
}

pub(crate) fn priority_word(s: &str) -> Option<i64> {
    Some(match s.trim().to_ascii_lowercase().as_str() {
        "critical" | "urgent" | "p0" | "p1" | "sev1" | "sev0" | "s1" | "imminent compromise" | "hazardous" => 1,
        "high" | "p2" | "sev2" | "s2" | "error" => 2,
        "medium" | "moderate" | "p3" | "sev3" | "s3" | "warning" => 3,
        "low" | "minor" | "p4" | "sev4" | "s4" | "info" | "informational" => 4,
        _ => return None,
    })
}

pub(crate) fn lines(pairs: &[(&str, Option<String>)]) -> String {
    pairs.iter().filter_map(|(k, v)| v.as_ref().filter(|v| !v.trim().is_empty()).map(|v| format!("**{k}:** {v}"))).collect::<Vec<_>>().join("\n\n")
}

fn s(v: Option<&str>) -> Option<String> {
    v.map(str::to_string)
}

// ---- PostHog -----------------------------------------------------------------------------------
// A PostHog webhook destination (CDP). The default body is `{"event": "{event}", "person":
// "{person}"}` (github.com/PostHog/posthog nodejs/src/cdp/templates/_destinations/webhook/
// webhook.template.ts): `event` is `{uuid, event, distinct_id, properties, elements_chain,
// timestamp, url}` and `person` is `{id, name, url, properties}`; a `project: {id, name, url}`
// can be added to the template. Signing is optional: Standard Webhooks headers, or
// `X-Hub-Signature-256: sha256=<hex>` (HMAC of the body).
//
// - `$exception` events become bug issues named "<type>: <message>", one per PostHog error
//   tracking issue (`$exception_issue_id`), or per event when that is missing. A new
//   occurrence reopens the issue if it was closed (a regression).
// - Any other event (an analytics action, a rage click, a survey answer) files one issue.
// - Session replays: `$session_id` links the replay (`<project>/replay/<id>`).
// - `"attach_to": "TNG-12"` at the top level, or a `tangent_issue` event property, attaches the
//   event to that existing issue instead (links plus a comment).

fn posthog(target: &Target, headers: &HeaderMap, body: &[u8], now: i64) -> Result<Mapped, Failure> {
    // PostHog's webhook destination can sign (Standard Webhooks, or an HMAC header from a
    // template), or just send a custom header: any of the three proves the address's secret.
    if headers.contains_key("webhook-signature") {
        check_standard_webhooks(target, headers, body, now)?;
    } else if headers.contains_key("x-hub-signature-256") {
        check_signature(target, headers, &["x-hub-signature-256"], body)?;
    } else {
        check_shared_secret(target, headers).map_err(|(s, _)| (s, "this address needs a signed delivery (webhook-signature or X-Hub-Signature-256) or its secret in an X-Tangent-Secret header".to_string()))?;
    }
    let o = Json::Object(object(body)?);
    let event = o.get("event").filter(|e| e.is_object()).ok_or_else(|| bad("a PostHog delivery has an event object (the {event} global)"))?;
    let name = str_at(event, "event").ok_or_else(|| bad("event.event (the event name) is missing"))?;
    let uuid = id_at(event, "uuid").ok_or_else(|| bad("event.uuid is missing"))?;
    let props = event.get("properties").cloned().unwrap_or(json!({}));
    let person = o.get("person").cloned().unwrap_or(Json::Null);
    let who = str_at(&person, "name")
        .map(str::to_string)
        .or_else(|| person.get("properties").and_then(|p| str_at(p, "email")).map(str::to_string))
        .or_else(|| str_at(event, "distinct_id").map(str::to_string));
    // The project's address: `project.url`, or the part of `event.url` before `/events/`.
    let project_url = o
        .get("project")
        .and_then(|p| str_at(p, "url"))
        .map(|u| u.trim_end_matches('/').to_string())
        .or_else(|| str_at(event, "url").and_then(|u| u.split_once("/events/")).map(|(base, _)| base.to_string()));
    let session = str_at(&props, "$session_id").map(str::to_string);
    let current_url = str_at(&props, "$current_url").map(str::to_string);

    let mut it = if name == "$exception" {
        // `$exception_list: [{type, value}]` (current SDKs) or `$exception_type`/`$exception_message`.
        let first = props.get("$exception_list").and_then(Json::as_array).and_then(|l| l.first()).cloned().unwrap_or(Json::Null);
        let ty = str_at(&first, "type").or(str_at(&props, "$exception_type")).unwrap_or("Error").to_string();
        let message = str_at(&first, "value").or(str_at(&props, "$exception_message")).unwrap_or("").to_string();
        let issue_id = id_at(&props, "$exception_issue_id");
        let frames: Vec<String> = first
            .get("stacktrace")
            .and_then(|s| s.get("frames"))
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
            .rev()
            .take(5)
            .filter_map(|f| Some(format!("- `{}` in {}:{}", str_at(f, "function").unwrap_or("?"), str_at(f, "filename").or(str_at(f, "source"))?, text_of(f.get("lineno").unwrap_or(&Json::Null)))))
            .collect();
        let mut description = lines(&[
            ("Exception", Some(format!("{ty}: {message}"))),
            ("Page", current_url.clone()),
            ("Person", who.clone()),
            ("Browser", str_at(&props, "$browser").map(|b| format!("{b} {}", text_of(props.get("$browser_version").unwrap_or(&Json::Null))).trim().to_string())),
            ("OS", s(str_at(&props, "$os"))),
            ("App version", s(str_at(&props, "$app_version"))),
        ]);
        if !frames.is_empty() {
            description.push_str(&format!("\n\n**Top frames:**\n{}", frames.join("\n")));
        }
        description.push_str("\n\n---\n\nFiled from PostHog error tracking.");
        let key = issue_id.clone().unwrap_or_else(|| uuid.clone());
        let mut it = item(if message.is_empty() { ty.clone() } else { format!("{ty}: {message}") }, description, ("posthog-exception", key), Lifecycle::Firing);
        if let (Some(base), Some(id)) = (&project_url, &issue_id) {
            link(&mut it.delivery, "PostHog error tracking issue", Some(&format!("{base}/error_tracking/{id}")));
        }
        it.input.insert("labels".into(), json!(["Bug"]));
        it
    } else {
        let pretty = name.strip_prefix('$').map(|n| n.replace('_', " ")).unwrap_or_else(|| name.to_string());
        let title = match &who {
            Some(w) => format!("{pretty}: {w}"),
            None => pretty.clone(),
        };
        let interesting: Vec<String> = props
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| !k.starts_with('$'))
            .map(|(k, v)| format!("- {k}: {}", text_of(v)))
            .take(20)
            .collect();
        let mut description = lines(&[("Event", Some(format!("`{name}`"))), ("Person", who.clone()), ("Page", current_url.clone()), ("When", s(str_at(event, "timestamp")))]);
        if !interesting.is_empty() {
            description.push_str(&format!("\n\n**Properties:**\n{}", interesting.join("\n")));
        }
        description.push_str("\n\n---\n\nFiled from PostHog.");
        item(title, description, ("posthog-event", uuid.clone()), Lifecycle::File)
    };
    // The event, its person and its replay describe this one occurrence: an error seen thousands
    // of times keeps only the first few of each on its issue (`OCCURRENCE_LINKS_PER_TITLE`).
    occurrence(&mut it.delivery, "PostHog event", str_at(event, "url"));
    occurrence(&mut it.delivery, "PostHog person", str_at(&person, "url"));
    if let (Some(base), Some(sid)) = (&project_url, &session) {
        occurrence(&mut it.delivery, "Session replay", Some(&format!("{base}/replay/{sid}")));
    }
    it.delivery.attach_to = str_at(&o, "attach_to").or(str_at(&props, "tangent_issue")).map(str::to_string);
    Ok(Mapped::Items(vec![it]))
}

// ---- incident.io -------------------------------------------------------------------------------
// docs.incident.io/openapi/webhooks.json: `{"event_type": "public_incident.follow_up_created_v2",
// "public_incident.follow_up_created_v2": {id, incident_id, title, description, status,
// priority: {name}, assignee: {email}, labels, external_issue_reference, …}}` (v1 has no title or
// priority). Signed by Svix with Standard Webhooks headers (`webhook-id`, `webhook-timestamp`,
// `webhook-signature: v1,<base64>`, secret `whsec_…`). Follow-ups become issues; `completed`
// resolves the issue, `not_doing` or `deleted` cancels it, `outstanding` reopens it. Incident
// events are acknowledged (follow-ups are what incident.io exports), and private incidents send
// only an id, so they are skipped.

fn incidentio(target: &Target, headers: &HeaderMap, body: &[u8], now: i64) -> Result<Mapped, Failure> {
    check_standard_webhooks(target, headers, body, now)?;
    let o = Json::Object(object(body)?);
    let kind = str_at(&o, "event_type").ok_or_else(|| bad("event_type is missing"))?.to_string();
    if kind == "schedule.shift_change_v1" {
        return Ok(Mapped::Shift(o.get(&kind).cloned().ok_or_else(|| bad(format!("the {kind} object is missing")))?));
    }
    if !kind.contains(".follow_up_") {
        return Ok(Mapped::Skip(format!("incident.io event '{kind}' is not a follow-up")));
    }
    let f = o.get(&kind).ok_or_else(|| bad(format!("the {kind} object is missing")))?;
    let id = id_at(f, "id").ok_or_else(|| bad("the follow-up id is missing"))?;
    if kind.starts_with("private_incident.") || (f.get("status").is_none() && f.get("description").is_none()) {
        return Ok(Mapped::Skip("a private incident's follow-up carries only its id".into()));
    }
    let status = str_at(f, "status").unwrap_or("outstanding");
    let lifecycle = match status {
        "completed" => Lifecycle::Resolve,
        "not_doing" | "deleted" => Lifecycle::Cancel,
        _ => Lifecycle::Firing,
    };
    let desc = str_at(f, "description").unwrap_or("").to_string();
    let title = str_at(f, "title").map(str::to_string).unwrap_or_else(|| desc.lines().next().unwrap_or("Incident follow-up").to_string());
    let incident = id_at(f, "incident_id");
    let mut description = desc.clone();
    if description.trim().is_empty() || description.trim() == title.trim() {
        description.clear();
    } else {
        description.push_str("\n\n");
    }
    description.push_str(&format!("---\n\nFollow-up from incident.io{}.", incident.as_deref().map(|i| format!(" (incident {i})")).unwrap_or_default()));
    let mut it = item(title.clone(), description, ("incidentio-follow-up", id), lifecycle);
    if let Some(p) = f.get("priority").and_then(|p| str_at(p, "name")).and_then(priority_word) {
        set(&mut it, "priority", json!(p));
    }
    if let Some(email) = f.get("assignee").and_then(|a| str_at(a, "email")) {
        set(&mut it, "assignee", json!(email));
    }
    it.delivery.update.insert("title".into(), json!(title));
    if let Some(labels) = f.get("labels").and_then(Json::as_array) {
        it.input.insert("labels".into(), Json::Array(labels.iter().filter(|l| l.is_string()).cloned().collect()));
    }
    let note = match lifecycle {
        Lifecycle::Resolve => "Completed in incident.io.",
        Lifecycle::Cancel => "Marked as not doing in incident.io.",
        _ => "Reopened in incident.io.",
    };
    it.delivery.follow_up = Some(note.into());
    link(&mut it.delivery, "incident.io follow-up", str_at(f, "permalink").or(f.get("external_issue_reference").and_then(|r| str_at(r, "issue_permalink"))));
    Ok(Mapped::Items(vec![it]))
}

// ---- Rootly ------------------------------------------------------------------------------------
// docs.rootly.com/configuration/webhooks and /configuration/event-payloads: `{"event": {id, type,
// issued_at}, "data": {<incident>: id, sequential_id, title, summary, status, url, severity,
// action_items: [{id, summary, description, kind, priority, status, due_date, …}], …}}`, signed
// `X-Rootly-Signature: t=<unix>,v1=<hex HMAC-SHA256 of t + raw body>`. Every action item of an
// incident event becomes a follow-up issue: `done` resolves it, `cancelled` cancels it, and
// `open`/`in_progress` keep it open (or reopen it).

fn rootly(target: &Target, headers: &HeaderMap, body: &[u8], now: i64) -> Result<Mapped, Failure> {
    if let Some(secret) = target.signing_secret.as_deref() {
        let header = headers.get("x-rootly-signature").and_then(|v| v.to_str().ok()).ok_or((StatusCode::UNAUTHORIZED, "this address needs a signed delivery (X-Rootly-Signature)".to_string()))?;
        let part = |k: &str| header.split(',').find_map(|p| p.trim().strip_prefix(k)).map(str::to_string);
        let (Some(t), Some(v1)) = (part("t="), part("v1=")) else { return Err((StatusCode::UNAUTHORIZED, "X-Rootly-Signature needs t= and v1=".into())) };
        let ts: i64 = t.parse().map_err(|_| (StatusCode::UNAUTHORIZED, "the signature timestamp is not a number".to_string()))?;
        if (now / 1000 - ts).abs() > FIVE_MINUTES {
            return Err((StatusCode::UNAUTHORIZED, "the signature timestamp is too far from now".into()));
        }
        let mut signed = t.into_bytes();
        signed.extend_from_slice(body);
        if !same(&v1.to_ascii_lowercase(), &hex(&hmac_bytes(secret, &signed))) {
            return Err((StatusCode::UNAUTHORIZED, "the signature does not match this address's signing secret".into()));
        }
    }
    let o = Json::Object(object(body)?);
    let kind = o.get("event").and_then(|e| str_at(e, "type")).ok_or_else(|| bad("event.type is missing"))?.to_string();
    if !kind.starts_with("incident.") || kind == "incident.deleted" || kind.starts_with("incident.scheduled") {
        return Ok(Mapped::Skip(format!("Rootly event '{kind}' carries no follow-ups")));
    }
    let incident = o.get("data").filter(|d| d.is_object()).ok_or_else(|| bad("data (the incident) is missing"))?;
    let reference = match (id_at(incident, "sequential_id"), str_at(incident, "title")) {
        (Some(n), Some(t)) => format!("#{n} {t}"),
        (None, Some(t)) => t.to_string(),
        (Some(n), None) => format!("#{n}"),
        (None, None) => "an incident".into(),
    };
    let mut items = Vec::new();
    for a in incident.get("action_items").and_then(Json::as_array).into_iter().flatten() {
        let Some(id) = id_at(a, "id") else { continue };
        let lifecycle = match str_at(a, "status").unwrap_or("open") {
            "done" | "completed" | "resolved" => Lifecycle::Resolve,
            "cancelled" | "canceled" => Lifecycle::Cancel,
            _ => Lifecycle::Firing,
        };
        let summary = str_at(a, "summary").or(str_at(a, "description")).unwrap_or("Incident follow-up").to_string();
        let mut description = str_at(a, "description").filter(|d| d.trim() != summary.trim()).map(|d| format!("{d}\n\n")).unwrap_or_default();
        description.push_str(&format!("---\n\nAction item from Rootly incident {reference}."));
        let mut it = item(summary.clone(), description, ("rootly-action-item", id), lifecycle);
        it.delivery.update.insert("title".into(), json!(summary));
        if let Some(p) = str_at(a, "priority").and_then(priority_word) {
            set(&mut it, "priority", json!(p));
        }
        if let Some(due) = str_at(a, "due_date").map(|d| d.chars().take(10).collect::<String>()).filter(|d| crate::time::is_date(d)) {
            set(&mut it, "due_date", json!(due));
        }
        if let Some(email) = a.get("assigned_to_user").and_then(|u| str_at(u, "email")) {
            set(&mut it, "assignee", json!(email));
        }
        link(&mut it.delivery, "Rootly incident", str_at(incident, "url").or(str_at(incident, "short_url")));
        it.delivery.follow_up = Some(match lifecycle {
            Lifecycle::Resolve => "Marked done in Rootly.".into(),
            Lifecycle::Cancel => "Cancelled in Rootly.".into(),
            _ => "Reopened in Rootly.".into(),
        });
        items.push(it);
    }
    if items.is_empty() {
        return Ok(Mapped::Skip(format!("Rootly incident {reference} has no action items yet")));
    }
    Ok(Mapped::Items(items))
}

// ---- Better Stack ------------------------------------------------------------------------------
// betterstack.com/docs/uptime/api/create-outgoing-webhook-integration/: an incident_change
// webhook posts `{"event"?, "data": {id, type: "incident", attributes: {name, url, cause,
// started_at, acknowledged_at, resolved_at, response_content, response_url, screenshot_url}}}`,
// and comment events add `comment: {attributes: {content, user_email, …}}`. The state comes from
// `resolved_at`. Deliveries are not signed; set a secret header (`X-Tangent-Secret`) in Better
// Stack when the address has a signing secret.

fn betterstack(target: &Target, headers: &HeaderMap, body: &[u8]) -> Result<Mapped, Failure> {
    check_shared_secret(target, headers)?;
    // A custom request body template pastes values in as they are, so read it leniently.
    let o = Json::Object(lenient::object(body)?);
    let data = o.get("data").filter(|d| d.is_object()).ok_or_else(|| bad("data (the incident) is missing"))?;
    // Better Stack Errors sends `type: error` (and `release`) with the same `{data}` envelope.
    match str_at(data, "type") {
        Some("error") => return betterstack_errors::error(data),
        Some("release") => return Ok(Mapped::Skip("a Better Stack release is not an error".into())),
        Some("incident") | None => {}
        Some(other) => return Ok(Mapped::Skip(format!("Better Stack sends '{other}', which is not an incident or error"))),
    }
    let id = id_at(data, "id").ok_or_else(|| bad("data.id is missing"))?;
    let a = data.get("attributes").cloned().unwrap_or(json!({}));
    let monitored = str_at(&a, "url").map(str::to_string);
    let cause = str_at(&a, "cause").map(str::to_string);
    let title = str_at(&a, "name")
        .map(str::to_string)
        .unwrap_or_else(|| format!("{} is down", monitored.clone().unwrap_or_else(|| "A monitor".into())));
    if let Some(comment) = o.get("comment") {
        // A comment on the incident (a responder's note, or an investigation summary posted to
        // it) goes onto the incident's issue; one on an incident never filed is acknowledged.
        let ca = comment.get("attributes").unwrap_or(comment);
        let text = str_at(ca, "content").unwrap_or("").to_string();
        let by = str_at(ca, "user_email").map(|e| format!(" ({e})")).unwrap_or_default();
        let mut it = item(title, String::new(), ("betterstack-incident", id), Lifecycle::File);
        it.delivery.follow_up = Some(format!("Better Stack comment{by}:\n\n{text}"));
        it.only_if_seen = true;
        it.message = Some(("betterstack-comment".into(), id_at(comment, "id").unwrap_or_else(|| hex(&Sha256::digest(text.as_bytes()))[..16].to_string())));
        return Ok(Mapped::Items(vec![it]));
    }
    let resolved = a.get("resolved_at").is_some_and(|v| !v.is_null());
    let description = lines(&[
        ("Monitor", monitored.clone()),
        ("Cause", cause),
        ("Started", s(str_at(&a, "started_at"))),
        ("Acknowledged", s(str_at(&a, "acknowledged_at"))),
        ("Response", str_at(&a, "response_content").map(|r| format!("`{}`", r.chars().take(300).collect::<String>()))),
    ]) + "\n\n---\n\nFiled from a Better Stack incident.";
    let mut it = item(title, description, ("betterstack-incident", id), if resolved { Lifecycle::Resolve } else { Lifecycle::Firing });
    it.input.insert("priority".into(), json!(1));
    link(&mut it.delivery, "Failing response", str_at(&a, "response_url"));
    link(&mut it.delivery, "Screenshot", str_at(&a, "screenshot_url"));
    it.delivery.follow_up = Some(if resolved { format!("Resolved in Better Stack at {}.", str_at(&a, "resolved_at").unwrap_or("?")) } else { "The incident started again in Better Stack.".into() });
    Ok(Mapped::Items(vec![it]))
}

// ---- groundcover -------------------------------------------------------------------------------
// docs.groundcover.com/automate/connected-apps/generic-webhook (and "Using predefined
// variables"): the Generic Webhook body is a template. docs/integrations/inbound.md gives the
// one to paste, which sends `{status, alertname, fingerprint?, value, threshold, timestamp,
// labels, urls: {issue, monitor}}`; `status` is `alerting`, `resolved` or `test`. A Prometheus
// Alertmanager or Grafana style group (`{alerts: [{status, labels, annotations, fingerprint,
// generatorURL}]}`) is read too, one issue per alert.

fn alert_key(labels: &Json) -> String {
    let mut pairs: Vec<String> = labels.as_object().into_iter().flatten().map(|(k, v)| format!("{k}={}", text_of(v))).collect();
    pairs.sort();
    hex(&Sha256::digest(pairs.join(",").as_bytes()))[..16].to_string()
}

fn groundcover(target: &Target, headers: &HeaderMap, body: &[u8]) -> Result<Mapped, Failure> {
    check_shared_secret(target, headers)?;
    let o = Json::Object(lenient::object(body)?);
    let one = |a: &Json, labels: &Json, annotations: &Json| -> Result<Option<Item>, Failure> {
        let status = str_at(a, "status").unwrap_or("alerting").to_ascii_lowercase();
        let lifecycle = match status.as_str() {
            "test" => return Ok(None),
            "resolved" | "ok" | "normal" => Lifecycle::Resolve,
            _ => Lifecycle::Firing,
        };
        let name = str_at(a, "alertname").or(str_at(labels, "alertname")).or(str_at(a, "title")).unwrap_or("groundcover alert").to_string();
        let key = id_at(a, "fingerprint").unwrap_or_else(|| format!("{name}:{}", alert_key(labels)));
        let scope: Vec<String> = ["cluster", "namespace", "workload", "service", "pod", "env"].iter().filter_map(|k| str_at(labels, k).map(|v| format!("{k}={v}"))).collect();
        let title = match str_at(annotations, "summary") {
            Some(sum) => sum.to_string(),
            None if !scope.is_empty() => format!("{name} ({})", scope.join(", ")),
            None => name.clone(),
        };
        let all_labels: Vec<String> = labels.as_object().into_iter().flatten().map(|(k, v)| format!("`{k}={}`", text_of(v))).collect();
        let description = lines(&[
            ("Alert", Some(name.clone())),
            ("Details", s(str_at(annotations, "description"))),
            ("Value", a.get("value").map(text_of).filter(|v| !v.is_empty())),
            ("Threshold", a.get("threshold").map(text_of).filter(|v| !v.is_empty())),
            ("Fired at", s(str_at(a, "timestamp").or(str_at(a, "startsAt")))),
            ("Labels", (!all_labels.is_empty()).then(|| all_labels.join(" "))),
        ]) + "\n\n---\n\nFiled from a groundcover alert.";
        let mut it = item(title, description, ("groundcover", key), lifecycle);
        // A label `severity` (Alertmanager), or groundcover's own `severity` (S1-S4).
        if let Some(p) = str_at(labels, "severity").or(str_at(a, "severity")).and_then(priority_word) {
            it.input.insert("priority".into(), json!(p));
        }
        let urls = a.get("urls").cloned().unwrap_or(Json::Null);
        link(&mut it.delivery, "groundcover issue", str_at(&urls, "issue"));
        link(&mut it.delivery, "groundcover monitor", str_at(&urls, "monitor").or(str_at(a, "generatorURL")));
        it.delivery.follow_up = Some(if lifecycle == Lifecycle::Resolve { "The alert resolved in groundcover.".into() } else { "The alert fired again in groundcover.".into() });
        Ok(Some(it))
    };
    let mut items = Vec::new();
    if let Some(list) = o.get("alerts").and_then(Json::as_array) {
        for a in list {
            let labels = a.get("labels").cloned().unwrap_or(json!({}));
            let ann = a.get("annotations").cloned().unwrap_or(json!({}));
            items.extend(one(a, &labels, &ann)?);
        }
    } else {
        let labels = o.get("labels").cloned().unwrap_or(json!({}));
        let ann = o.get("annotations").cloned().unwrap_or(json!({}));
        items.extend(one(&o, &labels, &ann)?);
    }
    if items.is_empty() {
        return Ok(Mapped::Skip("a groundcover test notification".into()));
    }
    Ok(Mapped::Items(items))
}

// ---- All Quiet ---------------------------------------------------------------------------------
// docs.allquiet.app/integrations/outbound/webhook: the outbound webhook's body is a Handlebars
// template over the incident object, sent on creation and on every update. The incident has
// `id`, `status` (`Open`, `Resolved`), `severity`, `url` and `attributes: [{name, value}]`
// (`attributesByName` too); docs/integrations/inbound.md gives the template that sends it.

fn allquiet(body: &[u8]) -> Result<Item, Failure> {
    // Handlebars HTML-escapes `{{value}}` (quotes arrive as `&quot;`) and leaves line breaks and
    // backslashes raw: repair the JSON, then decode the entities.
    let mut o = Json::Object(lenient::object(body)?);
    lenient::html_unescape(&mut o);
    allquiet_item(&o)
}

fn allquiet_item(o: &Json) -> Result<Item, Failure> {
    let inc = o.get("incident").filter(|i| i.is_object()).unwrap_or(o);
    let id = id_at(inc, "id").or(id_at(inc, "incidentId")).ok_or_else(|| bad("the incident id is missing"))?;
    let mut attrs: Vec<(String, String)> = inc
        .get("attributes")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| Some((str_at(a, "name")?.to_string(), text_of(a.get("value")?))))
        .collect();
    if let Some(by) = inc.get("attributesByName").and_then(Json::as_object) {
        for (k, v) in by {
            if !attrs.iter().any(|(n, _)| n == k) {
                // `attributesByName` maps a name to the whole attribute (`{name, value, …}`).
                attrs.push((k.clone(), text_of(v.get("value").unwrap_or(v))));
            }
        }
    }
    let attr = |n: &str| attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.clone()).filter(|v| !v.is_empty());
    let title = str_at(inc, "title").map(str::to_string).or(attr("Title")).or(attr("Message")).unwrap_or_else(|| format!("All Quiet incident {id}"));
    let status = str_at(inc, "status").map(str::to_string).or(attr("Status")).unwrap_or_else(|| "Open".into());
    let severity = str_at(inc, "severity").map(str::to_string).or(attr("Severity"));
    let lifecycle = if status.eq_ignore_ascii_case("resolved") { Lifecycle::Resolve } else { Lifecycle::Firing };
    // Keep the original context without freezing changing issue properties in the body.
    let mut details = attrs.iter()
        .filter(|(k, _)| !["title", "status", "severity"].iter().any(|field| k.eq_ignore_ascii_case(field)))
        .map(|(k, v)| format!("**{k}:** {v}"))
        .collect::<Vec<_>>();
    details.push("Filed from an All Quiet incident.".into());
    let description = details.join("\n\n");
    let mut it = item(title, description, ("allquiet", id), lifecycle);
    if let Some(p) = severity.as_deref().and_then(priority_word) {
        set(&mut it, "priority", json!(p));
    }
    link(&mut it.delivery, "All Quiet incident", str_at(inc, "url").or(str_at(o, "url")));
    it.delivery.follow_up = Some(if lifecycle == Lifecycle::Resolve { "Resolved in All Quiet.".into() } else { "Opened again in All Quiet.".into() });
    Ok(it)
}

// ---- Aikido Security ---------------------------------------------------------------------------
// apidocs.aikido.dev/reference/webhooks: `{"event_type": "issue.open.created", "created_at",
// "dispatched_at", "workspace_id", "payload": {issue_id, type, severity_score, severity,
// status, …}}`, signed in `X-Aikido-Webhook-Signature` (hex HMAC-SHA256 of the body;
// help.aikido.dev/miscellaneous-integrations/aikido-webhooks). Opened issues are filed with a
// priority from their severity; `issue.closed` resolves, `issue.snoozed` and
// `issue.ignored.manual` cancel, `issue.unignored` reopens, a manual severity change updates the
// priority, and `issue.sla.breached` raises it to urgent.

fn aikido(target: &Target, headers: &HeaderMap, body: &[u8], now: i64) -> Result<Mapped, Failure> {
    check_signature(target, headers, &["x-aikido-webhook-signature"], body)?;
    let o = Json::Object(object(body)?);
    if target.signing_secret.is_some()
        && let Some(at) = o.get("dispatched_at").and_then(Json::as_i64)
        && (now / 1000 - at).abs() > FIVE_MINUTES
    {
        return Err((StatusCode::UNAUTHORIZED, "dispatched_at is too far from now".into()));
    }
    let kind = str_at(&o, "event_type").ok_or_else(|| bad("event_type is missing"))?.to_string();
    let p = o.get("payload").cloned().unwrap_or(json!({}));
    let lifecycle = match kind.as_str() {
        k if k.starts_with("issue.open.created") => Lifecycle::Firing,
        "issue.unignored" | "issue.severity.changed.manual" | "issue.sla.breached" => Lifecycle::Firing,
        "issue.closed" => Lifecycle::Resolve,
        "issue.snoozed" | "issue.ignored.manual" => Lifecycle::Cancel,
        other => return Ok(Mapped::Skip(format!("Aikido event '{other}' is not about an issue"))),
    };
    let id = id_at(&p, "issue_id").ok_or_else(|| bad("payload.issue_id is missing"))?;
    let ty = match str_at(&p, "type").unwrap_or("") {
        "open_source" => "Vulnerable dependency",
        "leaked_secret" => "Leaked secret",
        "cloud" => "Cloud misconfiguration",
        "iac" => "Infrastructure-as-code issue",
        "sast" => "Code issue (SAST)",
        "surface_monitoring" => "Exposed surface",
        "malware" => "Malware in a dependency",
        _ => "Security issue",
    };
    let subject = str_at(&p, "rule").or(str_at(&p, "affected_package")).or(str_at(&p, "cve_id")).or(str_at(&p, "affected_file"));
    let title = match subject {
        Some(s) => format!("{ty}: {s}"),
        None => format!("{ty} (Aikido issue {id})"),
    };
    let severity = str_at(&p, "severity").map(str::to_string);
    let description = lines(&[
        ("Type", Some(ty.to_string())),
        ("Severity", severity.clone().map(|s| format!("{s} (score {})", text_of(p.get("severity_score").unwrap_or(&Json::Null))))),
        ("CVE", s(str_at(&p, "cve_id"))),
        ("Package", s(str_at(&p, "affected_package"))),
        ("File", s(str_at(&p, "affected_file"))),
        ("Repository", s(str_at(&p, "code_repo_name"))),
    ]) + &format!("\n\n---\n\nAikido issue {id}.");
    let mut it = item(title, description, ("aikido", id), lifecycle);
    let mut priority = severity.as_deref().and_then(priority_word);
    if kind == "issue.sla.breached" {
        priority = Some(1);
        it.delivery.follow_up = Some("The fix deadline (SLA) for this issue passed in Aikido.".into());
    }
    if let Some(pr) = priority {
        set(&mut it, "priority", json!(pr));
    }
    if kind != "issue.sla.breached" {
        it.delivery.follow_up = Some(match lifecycle {
            Lifecycle::Resolve => "Aikido closed this issue: the finding is fixed.".into(),
            Lifecycle::Cancel => format!("Aikido {}.", if kind == "issue.snoozed" { "snoozed this issue" } else { "marked this issue as ignored" }),
            _ => "Aikido reopened this issue.".into(),
        });
    }
    it.input.insert("labels".into(), json!(["Security"]));
    Ok(Mapped::Items(vec![it]))
}

// ---- Orca Security -----------------------------------------------------------------------------
// Orca's webhook integration sends the alert (the body's fields can be chosen; the default is
// the alert object): `{type_string, description, details, recommendation, asset_name, category,
// source, alert_labels, state: {alert_id, severity, risk_level, status, score, created_at}}`
// (field paths as read by Port's Orca guide, docs.port.io; Orca's own docs need a login). An
// owner is found in `owner`/`owner_email`, `state.owner`, or an asset tag `owner` (object, or
// `owner|email` strings in `asset_tags_info_list`); when that is a member, the issue goes to
// them, and otherwise to the address's preset assignee. `closed` resolves, `dismissed` cancels.

fn orca(store: &Store, target: &Target, headers: &HeaderMap, body: &[u8]) -> Result<Mapped, Failure> {
    check_shared_secret(target, headers)?;
    let o = Json::Object(object(body)?);
    let alert = o.get("alert").filter(|a| a.is_object()).unwrap_or(&o);
    let state = alert.get("state").cloned().unwrap_or(json!({}));
    let id = id_at(&state, "alert_id").or(id_at(alert, "alert_id")).ok_or_else(|| bad("state.alert_id is missing"))?;
    let status = str_at(&state, "status").or(str_at(alert, "status")).unwrap_or("open").to_ascii_lowercase();
    let lifecycle = match status.as_str() {
        "closed" | "resolved" => Lifecycle::Resolve,
        "dismissed" => Lifecycle::Cancel,
        _ => Lifecycle::Firing,
    };
    let kind = str_at(alert, "type_string").or(str_at(alert, "title")).unwrap_or("Orca alert");
    let asset = str_at(alert, "asset_name");
    let title = match asset {
        Some(a) => format!("{kind} on {a}"),
        None => kind.to_string(),
    };
    let tags = alert.get("asset_tags").or(alert.get("tags")).cloned().unwrap_or(Json::Null);
    let owner = str_at(alert, "owner")
        .or(str_at(alert, "owner_email"))
        .or(str_at(&state, "owner"))
        .or(str_at(&tags, "owner"))
        .map(str::to_string)
        .or_else(|| {
            alert.get("asset_tags_info_list").and_then(Json::as_array).into_iter().flatten().filter_map(Json::as_str).find_map(|t| t.strip_prefix("owner|").map(str::to_string))
        });
    let labels: Vec<String> = alert.get("alert_labels").and_then(Json::as_array).into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect();
    let description = lines(&[
        ("Asset", s(asset)),
        ("Category", s(str_at(alert, "category"))),
        ("Risk", s(str_at(&state, "risk_level")).or(s(str_at(&state, "severity")))),
        ("Score", state.get("score").map(text_of).filter(|v| !v.is_empty())),
        ("Account", s(str_at(alert, "account_name").or(str_at(alert, "cloud_account_id")))),
        ("Owner", owner.clone()),
        ("What Orca found", s(str_at(alert, "description"))),
        ("Details", s(str_at(alert, "details"))),
        ("Recommendation", s(str_at(alert, "recommendation"))),
        ("Orca labels", (!labels.is_empty()).then(|| labels.join(", "))),
    ]) + &format!("\n\n---\n\nOrca alert {id}.");
    let mut it = item(title, description, ("orca", id), lifecycle);
    if let Some(p) = str_at(&state, "risk_level").or(str_at(&state, "severity")).and_then(priority_word) {
        set(&mut it, "priority", json!(p));
    }
    // Route to the owner when they can be assigned here; otherwise leave it to the address's preset.
    if let Some(email) = owner.as_deref()
        && store.with_conn(|c| member_by_email(c, &target.team_id, email)).map_err(internal)?.is_some()
    {
        set(&mut it, "assignee", json!(email));
    }
    it.input.insert("labels".into(), json!(["Security"]));
    link(&mut it.delivery, "Orca alert", str_at(alert, "url").or(str_at(alert, "alert_url")));
    it.delivery.follow_up = Some(match lifecycle {
        Lifecycle::Resolve => "Orca closed this alert.".into(),
        Lifecycle::Cancel => "This alert was dismissed in Orca.".into(),
        _ => "The alert is open again in Orca.".into(),
    });
    Ok(Mapped::Items(vec![it]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_map_to_lifecycles_and_priorities() {
        assert_eq!(lifecycle_word("Resolved"), Some(Lifecycle::Resolve));
        assert_eq!(lifecycle_word("alerting"), Some(Lifecycle::Firing));
        assert_eq!(lifecycle_word("not_doing"), Some(Lifecycle::Cancel));
        assert_eq!(lifecycle_word("maybe"), None);
        assert_eq!(priority_word("Critical"), Some(1));
        assert_eq!(priority_word("hazardous"), Some(1));
        assert_eq!(priority_word("low"), Some(4));
        assert_eq!(alert_key(&json!({"b": "2", "a": "1"})), alert_key(&json!({"a": "1", "b": "2"})), "label order does not change the key");
    }
}
