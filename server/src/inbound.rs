//! Generic inbound endpoint: `POST /api/inbound/<token>` creates an issue from a small JSON
//! body, so alerting tools, forms and automation services (Sentry, Zapier, Make, n8n) can file
//! issues without an API client. Tokens belong to one team and are created and revoked by
//! workspace members (`/api/inbound-tokens`). See docs/integrations/inbound.md.

use crate::compat::CompatState;
use crate::compat::db::plain_rows;
use crate::lookup;
use crate::store::{Mutation, Store, hash_token};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value as Json, json};

/// Fixed id of the system user that inbound issues are created by.
pub const INBOUND_USER_ID: &str = "system-inbound";

fn reply(status: StatusCode, body: Json) -> Response {
    (status, axum::Json(body)).into_response()
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    reply(status, json!({ "error": { "message": message.into() } }))
}

// ---- receiving -------------------------------------------------------------------------

pub async fn receive(State(st): State<CompatState>, Path(token): Path<String>, body: Bytes) -> Response {
    let store = st.store.clone();
    let public_url = st.config.public_url.clone();
    match tokio::task::spawn_blocking(move || create_from(&store, &public_url, &token, &body)).await {
        Ok(r) => r,
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn create_from(store: &Store, public_url: &str, token: &str, body: &[u8]) -> Response {
    // The token decides everything else, so an unknown token is a 404 whatever the body says.
    let Some(target) = target_by_token(store, token) else { return error(StatusCode::NOT_FOUND, "unknown inbound token") };
    let input: Map<String, Json> = match serde_json::from_slice(body) {
        Ok(Json::Object(o)) => o,
        Ok(_) => return error(StatusCode::BAD_REQUEST, "the body must be a JSON object"),
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("the body is not JSON: {e}")),
    };
    let mut input = input;
    let delivery = match generic_delivery(&mut input, target.alert_lifecycle) {
        Ok(d) => d,
        Err(msg) => return error(StatusCode::BAD_REQUEST, msg),
    };
    respond(file_issue(store, public_url, &target, &input, delivery))
}

/// The generic body's delivery fields: `external_id` (a redelivery with the same id returns
/// the first issue) and `links` (URLs, or `{title, url}` objects, attached to the issue). The
/// alert keys (`status`, `comment`, `attach_to`) are read only on an address that turned on
/// `alert_lifecycle`; elsewhere they are ignored, as they always were.
fn generic_delivery(input: &mut Map<String, Json>, alert_lifecycle: bool) -> Result<Delivery, String> {
    let mut d = Delivery::default();
    match input.remove("external_id") {
        None | Some(Json::Null) => {}
        Some(Json::String(id)) if !id.trim().is_empty() && id.len() <= 200 => d.source = Some(("json".into(), id.trim().to_string())),
        Some(Json::Number(n)) => d.source = Some(("json".into(), n.to_string())),
        Some(_) => return Err("external_id must be a non-empty string of at most 200 characters".into()),
    }
    match input.remove("links") {
        None | Some(Json::Null) => {}
        Some(Json::Array(list)) => {
            for l in list {
                let (title, url) = match &l {
                    Json::String(u) => (u.clone(), u.clone()),
                    Json::Object(o) => {
                        let url = o.get("url").and_then(Json::as_str).ok_or("each link needs a url")?.to_string();
                        (o.get("title").and_then(Json::as_str).map(str::to_string).unwrap_or_else(|| url.clone()), url)
                    }
                    _ => return Err("links must be URLs or {title, url} objects".into()),
                };
                if !(url.starts_with("https://") || url.starts_with("http://")) {
                    return Err(format!("link '{url}' must be an http(s) URL"));
                }
                d.links.push((title, url));
            }
        }
        Some(_) => return Err("links must be a list".into()),
    }
    if alert_lifecycle {
        crate::alerts::generic_fields(input, &mut d)?;
    }
    Ok(d)
}

/// Turn the result of `file_issue` into an HTTP answer.
pub fn respond(result: Result<(StatusCode, Json), (StatusCode, String)>) -> Response {
    match result {
        Ok((status, body)) => reply(status, body),
        Err((status, message)) => error(status, message),
    }
}

/// Where an inbound delivery files its issue: the token's team, plus the presets (template)
/// set on the token's address.
#[derive(Clone, Debug)]
pub struct Target {
    pub token_id: String,
    pub team_id: String,
    pub template: Map<String, Json>,
    /// Shared secret vendor adapters check signatures with (`Tally-Signature`, Survicate's
    /// `Hmac`, `X-Formcrafts-Signature`). When set, an unsigned or badly signed delivery is refused.
    pub signing_secret: Option<String>,
    /// The generic body reads `status`, `comment` and `attach_to` (alerts.rs). Off by default,
    /// so senders that happen to use those keys keep filing as before.
    pub alert_lifecycle: bool,
    /// A template's own intake address (ISS-05, intake_addresses.rs): the issue gets that
    /// issue template's properties, while the email still fills the title and description.
    pub template_id: Option<String>,
}

fn target_where(store: &Store, clause: &str, value: &str) -> Option<Target> {
    let sql = format!("SELECT t.id, t.team_id, s.template, s.signing_secret, COALESCE(s.alert_lifecycle, 0), s.template_id FROM inbound_tokens t LEFT JOIN inbound_token_settings s ON s.token_id = t.id WHERE {clause}");
    store
        .with_conn(|c| {
            c.query_row(&sql, [value], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, bool>(4)?, r.get::<_, Option<String>>(5)?))
            })
            .optional()
        })
        .ok()
        .flatten()
        .map(|(token_id, team_id, template, signing_secret, alert_lifecycle, template_id)| Target {
            token_id,
            team_id,
            template: template.and_then(|t| serde_json::from_str::<Map<String, Json>>(&t).ok()).unwrap_or_default(),
            signing_secret: signing_secret.filter(|s| !s.is_empty()),
            alert_lifecycle,
            template_id,
        })
}

/// The target of a secret inbound token, or `None` when it is unknown or revoked.
pub fn target_by_token(store: &Store, token: &str) -> Option<Target> {
    target_where(store, "t.token_hash = ?1 AND s.allquiet_region IS NULL AND s.allquiet_key IS NULL", &hash_token(token))
}

/// A lookup address accepts only signed All Quiet deliveries. The original
/// general-purpose addresses still support full All Quiet payloads.
pub(crate) fn allquiet_target(store: &Store, token: &str) -> Option<Target> {
    target_where(store, "t.token_hash = ?1", &hash_token(token))
}

/// The target whose email address has this local part (any case).
pub fn target_by_email_alias(store: &Store, alias: &str) -> Option<Target> {
    // A template address whose template is gone takes no mail (the tick deletes it).
    target_where(
        store,
        "s.email_alias = lower(?1) AND s.allquiet_region IS NULL AND s.allquiet_key IS NULL AND (s.template_id IS NULL OR COALESCE(s.intake_kind, '') != 'template' OR EXISTS (SELECT 1 FROM templates tpl WHERE tpl.id = s.template_id))",
        alias.trim(),
    )
}

/// Extra context for one delivery, from a vendor adapter or the email intake.
#[derive(Default, Debug)]
pub struct Delivery {
    /// `(source, external id)`, e.g. `("tally", "<response id>")`. A second delivery with the
    /// same pair into the same team returns the first issue (200, `duplicate: true`).
    pub source: Option<(String, String)>,
    /// Link attachments `(title, url)` to put on the new issue.
    pub links: Vec<(String, String)>,
    /// Uploaded files (`files.id`) to attach to the new issue.
    pub files: Vec<String>,
    /// Things left out of the issue, reported back under `ignored`.
    pub ignored: Map<String, Json>,
    /// When `source` was filed before, add this as a comment on that issue instead of doing
    /// nothing (a later answer to the same survey response, a workflow step on a submission).
    /// With a `lifecycle` other than `File`, it is the note added when the state changes.
    pub follow_up: Option<String>,
    /// What this delivery means for the issue its `source` names (alerts, incidents, findings).
    pub lifecycle: Lifecycle,
    /// An active incident a responder has taken into progress.
    pub acknowledged: bool,
    /// Attach to this existing issue (identifier or id, in the address's team) instead of
    /// filing a new one: the links are added and the description becomes a comment.
    pub attach_to: Option<String>,
    /// Fields to bring up to date on an issue filed before (`title`, `priority`, `assignee`,
    /// `due_date`), when a vendor reports a change to the alert or finding.
    pub update: Map<String, Json>,
    /// Links that describe one occurrence (an event, a session replay) rather than the alert
    /// itself. Later deliveries add at most a few per title, so a noisy alert cannot pile up
    /// thousands of attachments on its issue.
    pub occurrence_links: Vec<(String, String)>,
    /// The delivery is an open alert even without a lifecycle (a generic body with an
    /// `external_id` on an address with `alert_lifecycle`): it holds its issue open.
    pub tracked: bool,
}

/// What a delivery does to the issue of an alert, incident or finding. See `alerts.rs`.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifecycle {
    /// Form-style: file once; a redelivery adds `follow_up` as a comment.
    #[default]
    File,
    /// The alert fires: file it, or reopen its issue when that was closed. A repeat while the
    /// issue is open changes nothing (alerting tools resend firing alerts on a timer).
    Firing,
    /// The alert resolved or the finding was fixed: move its issue to the team's first
    /// completed state. Nothing is filed for an alert Tangent never saw.
    Resolve,
    /// The alert or finding was dismissed (ignored, not doing): move its issue to canceled.
    Cancel,
}

/// File one issue for `target` from a mapped input (the fields of the JSON body of
/// `POST /api/inbound/<token>`). Returns 201 and `{id, identifier, url, ignored}`, or 200 with
/// `duplicate: true` when `delivery.source` was filed before.
pub fn file_issue(store: &Store, public_url: &str, target: &Target, input: &Map<String, Json>, delivery: Delivery) -> Result<(StatusCode, Json), (StatusCode, String)> {
    let answer = |c: &rusqlite::Connection, id: &str| {
        let identifier = lookup::issue(c, id).map(|i| lookup::identifier(c, &i)).unwrap_or_default();
        json!({ "id": id, "identifier": identifier, "url": format!("{public_url}/issue/{identifier}") })
    };
    if let Some(reference) = delivery.attach_to.clone() {
        return crate::alerts::attach(store, public_url, target, input, delivery, &reference);
    }
    let closing = matches!(delivery.lifecycle, Lifecycle::Resolve | Lifecycle::Cancel);
    let archived = |id: &str| store.with_conn(|c| crate::alerts::tracking::archived(c, id));
    // An alert whose issue was archived and that fires again gets a new issue (`repoint`).
    let mut repoint = false;
    if let Some((source, external)) = &delivery.source
        && delivery.lifecycle != Lifecycle::File
        && let Some(id) = seen(store, &target.team_id, source, external)
        && archived(&id)
    {
        if closing {
            let mut body = store.with_conn(|c| answer(c, &id));
            body["skipped"] = json!("the issue this alert filed is archived; it is left as it is");
            return Ok((StatusCode::OK, body));
        }
        repoint = true;
    }
    if let Some((source, external)) = &delivery.source
        && delivery.lifecycle != Lifecycle::File
        && !repoint
        && let Some(id) = seen(store, &target.team_id, source, external)
    {
        // An alert, incident or finding filed before: bring its issue's state and fields up to date.
        store.ensure_system_user(INBOUND_USER_ID, "Inbound", "#8A8F98").map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let mut delivery = delivery;
        if let (Some(Json::String(prefix)), Some(Json::String(title))) = (target.template.get("title_prefix"), delivery.update.get("title")) {
            let t = format!("{prefix}{}", title.trim());
            delivery.update.insert("title".into(), json!(t));
        }
        let changed = crate::alerts::bring_up_to_date(store, &id, &delivery)?;
        let mut body = store.with_conn(|c| answer(c, &id));
        body["duplicate"] = json!(true);
        body["transition"] = json!(changed.transition);
        body["updated"] = json!(changed.fields);
        body["ignored"] = json!(changed.ignored);
        if changed.still_open > 0 {
            body["still_open"] = json!(changed.still_open);
        }
        if let Some(note) = changed.note {
            body["note"] = json!(note);
        }
        return Ok((StatusCode::OK, body));
    }
    if closing {
        // Never file an alert that is already over.
        return Ok((StatusCode::OK, json!({ "skipped": "this delivery closes an alert that was never filed here" })));
    }
    if let Some((source, external)) = &delivery.source
        && !repoint
    {
        let seen: Option<String> = store.with_conn(|c| {
            c.query_row(
                "SELECT issue_id FROM inbound_sources WHERE team_id = ?1 AND source = ?2 AND external_id = ?3",
                params![target.team_id, source, external],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
        });
        if let Some(id) = seen {
            // Files saved for this delivery (email or form attachments) are not needed again.
            if !delivery.files.is_empty() {
                store.with_conn(|c| -> rusqlite::Result<()> {
                    for f in &delivery.files {
                        c.execute("DELETE FROM files WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM attachments WHERE file_id = ?1)", [f])?;
                    }
                    Ok(())
                })
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            }
            let mut commented = false;
            let is_archived = archived(&id);
            if let Some(text) = delivery.follow_up.as_deref().filter(|t| !t.trim().is_empty())
                && !is_archived
            {
                store.ensure_system_user(INBOUND_USER_ID, "Inbound", "#8A8F98").map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
                let mut data = Map::new();
                data.insert("issue_id".into(), json!(id));
                data.insert("body".into(), json!(text));
                let m = Mutation { mutation_id: None, entity: "comments".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data };
                store.mutate(INBOUND_USER_ID, Some("inbound"), &[m]).map_err(|e| (StatusCode::BAD_REQUEST, e.message))?;
                commented = true;
            }
            let mut body = store.with_conn(|c| answer(c, &id));
            body["duplicate"] = json!(true);
            body["commented"] = json!(commented);
            if is_archived {
                body["archived"] = json!(true);
            }
            body["ignored"] = json!({});
            return Ok((StatusCode::OK, body));
        }
    }
    let input = with_template(&target.template, input);
    let (mut data, mut ignored) = store.with_conn(|c| issue_data(c, &target.team_id, &input)).map_err(|m| (StatusCode::BAD_REQUEST, m))?;
    if delivery.acknowledged && let Some(state) = store.with_conn(|c| crate::alerts::first_state(c, &target.team_id, &["started"])).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))? {
        data.insert("state_id".into(), json!(state));
    }
    // A template's address (ISS-05): its properties and sub-issues, the email's own text.
    let applied = match &target.template_id {
        Some(t) => store.with_conn(|c| crate::intake_addresses::apply_template(c, INBOUND_USER_ID, t, &mut data)).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
        None => crate::intake_addresses::Applied::default(),
    };
    // The answer says when the template's agent was left out (uninstalled or out of reach).
    if let Some(note) = applied.skipped_agent {
        ignored["agent"] = json!(note);
    }
    let sub_issues = applied.subs;
    // Provenance (templates.rs): email intake, or another inbound channel.
    let via_email = matches!(&delivery.source, Some((s, _)) if s == "email");
    data.insert("source".into(), json!(if via_email { "email" } else { "inbound" }));
    for (k, v) in &delivery.ignored {
        ignored[k] = v.clone();
    }
    store.ensure_system_user(INBOUND_USER_ID, "Inbound", "#8A8F98").map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let id = uuid::Uuid::new_v4().to_string();
    let mut batch = vec![Mutation { mutation_id: None, entity: "issues".into(), id: id.clone(), kind: "create".into(), data }];
    let attachment = |data: Json| Mutation {
        mutation_id: None,
        entity: "attachments".into(),
        id: uuid::Uuid::new_v4().to_string(),
        kind: "create".into(),
        data: data.as_object().cloned().unwrap_or_default(),
    };
    let mut seen_urls = Vec::new();
    for (title, url) in delivery.links.iter().chain(&delivery.occurrence_links) {
        if !seen_urls.contains(url) {
            seen_urls.push(url.clone());
            batch.push(attachment(json!({ "issue_id": id, "kind": "link", "title": title, "url": url })));
        }
    }
    for file in &delivery.files {
        batch.push(attachment(json!({ "issue_id": id, "kind": "file", "file_id": file })));
    }
    for mut sub in sub_issues {
        sub.insert("parent_id".into(), json!(id));
        sub.insert("source".into(), json!(if via_email { "email" } else { "inbound" }));
        batch.push(Mutation { mutation_id: None, entity: "issues".into(), id: uuid::Uuid::new_v4().to_string(), kind: "create".into(), data: sub });
    }
    store.mutate(INBOUND_USER_ID, Some("inbound"), &batch).map_err(|e| (StatusCode::BAD_REQUEST, e.message))?;
    let mut body = store.with_conn(|c| {
        let _ = c.execute("UPDATE inbound_tokens SET last_used_at = ?1 WHERE id = ?2", params![crate::store::now(), target.token_id]);
        if let Some((source, external)) = &delivery.source {
            let state = crate::alerts::tracking::state_of(&delivery);
            if repoint {
                let _ = crate::alerts::tracking::repoint(c, &target.team_id, source, external, &id, state);
            } else {
                let _ = c.execute(
                    "INSERT OR IGNORE INTO inbound_sources (team_id, source, external_id, issue_id, created_at, alert_state) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![target.team_id, source, external, id, crate::store::now(), state],
                );
            }
        }
        answer(c, &id)
    });
    body["ignored"] = ignored;
    Ok((StatusCode::CREATED, body))
}

/// The issue an earlier delivery with this `(source, external id)` became in `team_id`.
pub fn seen(store: &Store, team_id: &str, source: &str, external: &str) -> Option<String> {
    store.with_conn(|c| {
        c.query_row("SELECT issue_id FROM inbound_sources WHERE team_id = ?1 AND source = ?2 AND external_id = ?3", params![team_id, source, external], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    })
}

/// Record that a delivery `(source, external id)` was handled by `issue_id`.
pub fn remember(store: &Store, team_id: &str, source: &str, external: &str, issue_id: &str) {
    let _ = store.with_conn(|c| {
        c.execute(
            "INSERT OR IGNORE INTO inbound_sources (team_id, source, external_id, issue_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![team_id, source, external, issue_id, crate::store::now()],
        )
    });
}

/// Apply an address's presets: the delivery's own values win, labels are combined, a
/// `title_prefix` goes in front of the title, and a preset `description` follows the
/// delivery's own text.
pub fn with_template(template: &Map<String, Json>, input: &Map<String, Json>) -> Map<String, Json> {
    let mut out = input.clone();
    for (k, v) in template {
        match k.as_str() {
            "title_prefix" => {
                if let (Some(prefix), Some(Json::String(title))) = (v.as_str(), out.get("title")) {
                    let t = format!("{prefix}{}", title.trim());
                    out.insert("title".into(), json!(t));
                }
            }
            "description" => {
                let preset = v.as_str().unwrap_or_default();
                let joined = match out.get("description").and_then(Json::as_str) {
                    Some(own) if !own.trim().is_empty() => format!("{own}\n\n{preset}"),
                    _ => preset.to_string(),
                };
                out.insert("description".into(), json!(joined));
            }
            "labels" => {
                let mut all: Vec<Json> = v.as_array().cloned().unwrap_or_default();
                if let Some(Json::Array(own)) = out.get("labels") {
                    all.extend(own.iter().cloned());
                }
                out.insert("labels".into(), Json::Array(all));
            }
            _ => {
                if out.get(k).is_none_or(Json::is_null) {
                    out.insert(k.clone(), v.clone());
                }
            }
        }
    }
    out
}

/// The presets an address may carry, checked when the address is made.
pub const TEMPLATE_FIELDS: &[&str] = &["title_prefix", "description", "labels", "priority", "assignee", "project"];

/// Validate the body and turn it into issue fields. Unknown labels and an unknown assignee do
/// not fail the request (an alert should still be filed); they are returned as `ignored`.
fn issue_data(c: &rusqlite::Connection, team_id: &str, input: &Map<String, Json>) -> Result<(Map<String, Json>, Json), String> {
    let mut data = Map::new();
    let title = match input.get("title") {
        Some(Json::String(t)) if !t.trim().is_empty() => t.trim(),
        _ => return Err("title is required and must be a non-empty string".into()),
    };
    data.insert("team_id".into(), json!(team_id));
    data.insert("title".into(), json!(title.chars().take(500).collect::<String>()));
    match input.get("description") {
        None | Some(Json::Null) => {}
        Some(Json::String(d)) => {
            data.insert("description".into(), json!(d));
        }
        Some(_) => return Err("description must be a string".into()),
    }
    match input.get("team") {
        None | Some(Json::Null) => {}
        Some(Json::String(key)) => {
            let team = lookup::team_by_key(c, key)?;
            if team.as_ref().and_then(|t| t["id"].as_str()) != Some(team_id) {
                return Err(format!("this token files issues in one team only; '{key}' is not that team"));
            }
        }
        Some(_) => return Err("team must be a team key".into()),
    }
    match input.get("priority") {
        None | Some(Json::Null) => {}
        Some(v) => {
            data.insert("priority".into(), json!(lookup::priority(v)?));
        }
    }
    let mut ignored = json!({});
    match input.get("labels") {
        None | Some(Json::Null) => {}
        Some(Json::Array(list)) => {
            let (mut ids, mut unknown) = (Vec::<String>::new(), Vec::<Json>::new());
            for l in list {
                let name = l.as_str().ok_or("labels must be a list of label names")?;
                // A group or an archived label (a preset made before it was archived) is left
                // out, so the delivery is still filed.
                match lookup::label(c, team_id, name) {
                    Ok(label) if crate::store::labels::not_applicable(c, &label).is_some() => unknown.push(json!(name)),
                    Ok(label) => {
                        let id = label["id"].as_str().unwrap_or_default().to_string();
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                    Err(_) => unknown.push(json!(name)),
                }
            }
            data.insert("label_ids".into(), json!(ids));
            if !unknown.is_empty() {
                ignored["labels"] = Json::Array(unknown);
            }
        }
        Some(_) => return Err("labels must be a list of label names".into()),
    }
    match input.get("project") {
        None | Some(Json::Null) => {}
        Some(Json::String(name)) => match lookup::project(c, name) {
            Ok(p) => {
                data.insert("project_id".into(), p["id"].clone());
            }
            Err(_) => ignored["project"] = json!(name),
        },
        Some(_) => return Err("project must be a project name or id".into()),
    }
    match input.get("due_date") {
        None | Some(Json::Null) => {}
        Some(Json::String(d)) if crate::time::is_date(d) => {
            data.insert("due_date".into(), json!(d));
        }
        Some(_) => return Err("due_date must be a date like 2027-01-31".into()),
    }
    match input.get("assignee") {
        None | Some(Json::Null) => {}
        Some(Json::String(email)) => {
            let found: Option<String> = c
                // Only active people, and in a private team only its members, can be assigned
                // (the same rule as alerts::member_by_email); anyone else is `ignored`.
                .query_row(
                    "SELECT u.id FROM users u WHERE u.kind = 'person' AND u.active = 1 AND lower(u.email) = lower(?1) \
                     AND (NOT COALESCE((SELECT private FROM teams WHERE id = ?2), 0) OR EXISTS (SELECT 1 FROM team_members m WHERE m.team_id = ?2 AND m.user_id = u.id))",
                    [email.trim(), team_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            match found {
                Some(id) => {
                    data.insert("assignee_id".into(), json!(id));
                }
                None => ignored["assignee"] = json!(email),
            }
        }
        Some(_) => return Err("assignee must be an email address".into()),
    }
    Ok((data, ignored))
}

// ---- managing tokens -------------------------------------------------------------------

/// Whoever the workspace permission `manage_integrations` allows (members by default; never
/// guests) manages inbound tokens.
fn member(st: &CompatState, headers: &HeaderMap) -> Result<String, Response> {
    let user = crate::api::bearer_user(&st.store, headers).ok_or_else(|| error(StatusCode::UNAUTHORIZED, "send a Tangent token as `Authorization: Bearer <token>`"))?;
    match st.store.with_conn(|c| crate::members::allowed(c, "manage_integrations", &user)) {
        Ok(true) => Ok(user),
        Ok(false) => Err(error(StatusCode::FORBIDDEN, "your role cannot manage integrations in this workspace")),
        Err(e) => Err(error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

pub async fn list_tokens(State(st): State<CompatState>, headers: HeaderMap) -> Response {
    if let Err(r) = member(&st, &headers) {
        return r;
    }
    let found = st.store.with_conn(|c| {
        plain_rows(
            c,
            "SELECT t.id, t.team_id, teams.key AS team_key, t.label, t.creator_id, t.created_at, t.last_used_at, s.email_alias, s.template, s.allquiet_region, s.signing_secret IS NOT NULL AS signed, COALESCE(s.alert_lifecycle, 0) AS alert_lifecycle \
             FROM inbound_tokens t JOIN teams ON teams.id = t.team_id LEFT JOIN inbound_token_settings s ON s.token_id = t.id ORDER BY t.created_at",
            [],
        )
    });
    match found {
        Ok(mut tokens) => {
            for t in &mut tokens {
                let template = t["template"].as_str().and_then(|s| serde_json::from_str::<Json>(s).ok()).unwrap_or_else(|| json!({}));
                t["template"] = template;
                t["signed"] = json!(t["signed"].as_i64() == Some(1));
                t["alert_lifecycle"] = json!(t["alert_lifecycle"].as_i64() == Some(1));
                if t["allquiet_region"].is_string() {
                    t["adapters"] = json!(["allquiet"]);
                    t["email_alias"] = Json::Null;
                } else {
                    t["adapters"] = json!(crate::adapters::NAMES);
                }
                t["email_address"] = json!(t["email_alias"].as_str().and_then(|a| email_address(&st.config, a)));
            }
            reply(StatusCode::OK, json!({ "tokens": tokens }))
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// The full intake address for an alias, when the server has an intake domain
/// (`TANGENT_INBOUND_EMAIL_DOMAIN`).
pub fn email_address(config: &crate::compat::Config, alias: &str) -> Option<String> {
    config.inbound_email_domain.as_deref().map(|d| format!("{alias}@{d}"))
}

fn valid_alias(a: &str) -> bool {
    let b = a.as_bytes();
    (3..=64).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-'))
}

/// Check an address template: only known presets, with values of the right type.
fn check_template(c: &rusqlite::Connection, team_id: &str, t: &Map<String, Json>) -> Result<(), String> {
    for (k, v) in t {
        if !TEMPLATE_FIELDS.contains(&k.as_str()) {
            return Err(format!("template field '{k}' is not supported; use {}", TEMPLATE_FIELDS.join(", ")));
        }
        match k.as_str() {
            "labels" => {
                let names = v.as_array().filter(|l| l.iter().all(Json::is_string)).ok_or("template labels must be a list of label names")?;
                for n in names {
                    let label = lookup::label(c, team_id, n.as_str().unwrap_or_default())?;
                    if let Some(why) = crate::store::labels::not_applicable(c, &label) {
                        return Err(why);
                    }
                }
            }
            "priority" => {
                lookup::priority(v)?;
            }
            "project" => {
                lookup::project(c, v.as_str().ok_or("template project must be a project name")?)?;
            }
            _ => {
                v.as_str().ok_or(format!("template {k} must be text"))?;
            }
        }
    }
    Ok(())
}

pub async fn create_token(State(st): State<CompatState>, headers: HeaderMap, body: Bytes) -> Response {
    let user = match member(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input: Map<String, Json> = match serde_json::from_slice(&body) {
        Ok(Json::Object(o)) => o,
        _ => return error(StatusCode::BAD_REQUEST, "send a JSON object with `team` (a team key or id) and an optional `label`"),
    };
    let Some(team_ref) = input.get("team").and_then(Json::as_str) else { return error(StatusCode::BAD_REQUEST, "team is required") };
    let label = input.get("label").and_then(Json::as_str).unwrap_or("inbound").to_string();
    let team = match st.store.with_conn(|c| lookup::team(c, team_ref)) {
        Ok(t) => t,
        Err(msg) => return error(StatusCode::BAD_REQUEST, msg),
    };
    let team_id = team["id"].as_str().unwrap_or_default().to_string();
    // Every address also gets an email local part: a chosen one, or `<team key>-<random>`.
    let template = match input.get("template") {
        None | Some(Json::Null) => Map::new(),
        Some(Json::Object(t)) => t.clone(),
        Some(_) => return error(StatusCode::BAD_REQUEST, "template must be an object of issue presets"),
    };
    if let Err(msg) = st.store.with_conn(|c| check_template(c, &team_id, &template)) {
        return error(StatusCode::BAD_REQUEST, msg);
    }
    let alias = match input.get("email_alias") {
        None | Some(Json::Null) => {
            let key = team["key"].as_str().unwrap_or("team").to_ascii_lowercase();
            format!("{key}-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
        }
        Some(Json::String(a)) if valid_alias(&a.trim().to_ascii_lowercase()) => a.trim().to_ascii_lowercase(),
        Some(_) => return error(StatusCode::BAD_REQUEST, "email_alias must be 3-64 characters: lowercase letters, digits, '.', '_' or '-'"),
    };
    let signing_secret = match input.get("signing_secret") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) if (8..=200).contains(&s.trim().len()) => Some(s.trim().to_string()),
        Some(_) => return error(StatusCode::BAD_REQUEST, "signing_secret must be 8-200 characters"),
    };
    let alert_lifecycle = match input.get("alert_lifecycle") {
        None | Some(Json::Null) => false,
        Some(Json::Bool(b)) => *b,
        Some(_) => return error(StatusCode::BAD_REQUEST, "alert_lifecycle must be true or false"),
    };
    let id = uuid::Uuid::new_v4().to_string();
    let (region, encrypted) = match input.get("allquiet") {
        None => (None, None),
        Some(config) => {
            let Some(region @ ("us" | "eu")) = config["region"].as_str() else {
                return error(StatusCode::BAD_REQUEST, "Choose the US or EU All Quiet region.");
            };
            let Some(key) = config["api_key"].as_str().map(str::trim).filter(|s| (8..=4096).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic())) else {
                return error(StatusCode::BAD_REQUEST, "Enter an All Quiet API key with incidents:get access.");
            };
            if signing_secret.as_deref().is_none_or(|s| s == key) {
                return error(StatusCode::BAD_REQUEST, "Use a separate webhook secret for All Quiet.");
            }
            let Ok(sealed) = crate::connections::key(&st.store)
                .and_then(|k| crate::connections::seal(&k, &format!("allquiet:{id}:{region}"), key.as_bytes())) else {
                return error(StatusCode::INTERNAL_SERVER_ERROR, "Could not store the All Quiet key.");
            };
            (Some(region), Some(sealed))
        }
    };
    let token = format!("tangent_in_{}", uuid::Uuid::new_v4().simple());
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    // 0: the caller cannot see the team; 2: the email alias is taken; 1: saved.
    let saved = st.store.with_conn(|c| -> rusqlite::Result<u8> {
        let tx = c.unchecked_transaction()?;
        let c = &tx;
        if !crate::access::Access::for_user(c, &user)?.sees_team(&team_id) {
            return Ok(0);
        }
        let taken: bool = c.query_row("SELECT COUNT(*) FROM inbound_token_settings WHERE email_alias = ?1", [&alias], |r| r.get::<_, i64>(0))? > 0;
        if taken {
            return Ok(2);
        }
        c.execute(
            "INSERT INTO inbound_tokens (id, token_hash, team_id, label, creator_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, hash_token(&token), team_id, label, user, crate::store::now()],
        )?;
        c.execute(
            "INSERT INTO inbound_token_settings (token_id, email_alias, template, signing_secret, alert_lifecycle, allquiet_region, allquiet_key) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![id, alias, Json::Object(template.clone()).to_string(), signing_secret, alert_lifecycle, region, encrypted],
        )?;
        crate::audit::log(c, &origin, now, "integration.inbound_token_created", Some(&user), Some(("team", &team_id)), json!({ "label": label }))?;
        tx.commit()?;
        Ok(1)
    });
    match saved {
        Ok(1) => {}
        Ok(0) => return error(StatusCode::BAD_REQUEST, format!("no team '{team_ref}'")),
        Ok(_) => return error(StatusCode::CONFLICT, format!("the email address '{alias}' is taken")),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
    reply(
        StatusCode::CREATED,
        json!({
            "id": id, "token": token, "team_id": team_id, "team_key": team["key"], "label": label,
            "url": format!("{}/api/inbound/{token}", st.config.public_url),
            "email_alias": region.is_none().then_some(&alias), "email_address": email_address(&st.config, &alias).filter(|_| region.is_none()), "template": template,
            "signed": signing_secret.is_some(), "allquiet_region": region, "alert_lifecycle": alert_lifecycle, "adapters": if region.is_some() { &["allquiet"][..] } else { crate::adapters::NAMES },
        }),
    )
}

/// `PUT /api/inbound-tokens/<id>/signing-secret`: replace an address's signing secret in place.
/// The token and URL stay, so the vendor keeps its webhook URL and only takes the new secret;
/// the old secret stops verifying at once (deliveries read the secret on every request). Send
/// `{"signing_secret": "…"}` (8-200 characters) or `{}` for one the server makes; the answer
/// shows it once. Who may manage addresses may do this, for the teams they see: another team's
/// address answers like one that doesn't exist. Audited as `integration.inbound_secret_rotated`
/// (without the secret).
pub async fn rotate_secret(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let user = match member(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let input: Map<String, Json> = match body.is_empty() {
        true => Map::new(),
        false => match serde_json::from_slice(&body) {
            Ok(Json::Object(o)) => o,
            _ => return error(StatusCode::BAD_REQUEST, "send a JSON object with an optional `signing_secret`"),
        },
    };
    let secret = match input.get("signing_secret") {
        None | Some(Json::Null) => format!("tangent_sig_{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple()),
        Some(Json::String(s)) if (8..=200).contains(&s.trim().len()) => s.trim().to_string(),
        Some(_) => return error(StatusCode::BAD_REQUEST, "signing_secret must be 8-200 characters"),
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let done = st.store.with_conn(|c| -> rusqlite::Result<bool> {
        let team: Option<String> = c.query_row("SELECT team_id FROM inbound_tokens WHERE id = ?1", [&id], |r| r.get(0)).optional()?;
        let Some(team) = team else { return Ok(false) };
        if !crate::access::Access::for_user(c, &user)?.sees_team(&team) {
            return Ok(false);
        }
        c.execute(
            "INSERT INTO inbound_token_settings (token_id, signing_secret) VALUES (?1, ?2) ON CONFLICT(token_id) DO UPDATE SET signing_secret = excluded.signing_secret",
            params![id, secret],
        )?;
        crate::audit::log(c, &origin, now, "integration.inbound_secret_rotated", Some(&user), Some(("inbound_token", &id)), json!({ "team_id": team }))?;
        Ok(true)
    });
    match done {
        Ok(true) => reply(StatusCode::OK, json!({ "id": id, "signed": true, "signing_secret": secret })),
        Ok(false) => error(StatusCode::NOT_FOUND, "no inbound token with that id"),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn revoke_token(State(st): State<CompatState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let user = match member(&st, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let origin = crate::audit::Origin::from_headers(&headers);
    let now = st.store.now_ms();
    let done = st.store.with_conn(|c| -> rusqlite::Result<usize> {
        let n = c.execute("DELETE FROM inbound_tokens WHERE id = ?1", [&id])?;
        if n > 0 {
            crate::audit::log(c, &origin, now, "integration.inbound_token_revoked", Some(&user), Some(("inbound_token", &id)), json!({}))?;
        }
        Ok(n)
    });
    match done {
        Ok(0) => error(StatusCode::NOT_FOUND, "no inbound token with that id"),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
