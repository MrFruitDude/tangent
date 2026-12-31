//! Linear-shaped webhooks. A background task follows the op log (so edits from the native apps
//! fire webhooks too), builds Linear payloads for issue, comment and label changes, and POSTs
//! them with an HMAC-SHA256 `Linear-Signature`. Deliveries never run on the request path.

use super::db::{self, now_ms, plain_rows};
use super::{Caller, Config, Env, PRIORITY_LABELS, entities};
use crate::store::{Op, Store, now, read_row};
use hmac::{Hmac, Mac};
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value as Json, json};
use sha2::Sha256;
use std::sync::Arc;

/// Linear's `type` for the Tangent entities that produce webhooks.
fn linear_type(entity: &str) -> Option<&'static str> {
    match entity {
        "issues" => Some("Issue"),
        "comments" => Some("Comment"),
        "labels" => Some("IssueLabel"),
        "projects" => Some("Project"),
        "cycles" => Some("Cycle"),
        "project_updates" => Some("ProjectUpdate"),
        other => super::webhook_streams::linear_type(other),
    }
}

fn camel(snake: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for c in snake.chars() {
        if c == '_' {
            up = true;
        } else if up {
            out.extend(c.to_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// HMAC-SHA256 of the exact body bytes, hex-encoded, as `Linear-Signature` carries it.
pub fn sign(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key length");
    mac.update(body);
    mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// The row as Linear field names, plus the related objects Linear embeds.
fn shape(env: &Env, entity: &str, row: &Json) -> Json {
    let mut out = Map::new();
    if let Some(obj) = row.as_object() {
        for (k, v) in obj {
            out.insert(camel(k), v.clone());
        }
    }
    let rel = |e: &crate::schema::Entity, id: Option<&str>| id.and_then(|id| env.store.with_conn(|c| read_row(c, e, id).ok().flatten()));
    match entity {
        "issues" => {
            let p = row["priority"].as_i64().unwrap_or(0);
            out.insert("priorityLabel".into(), json!(PRIORITY_LABELS.get(p as usize).copied().unwrap_or("No priority")));
            out.insert("boardOrder".into(), row["sort_order"].clone());
            if let Ok(identifier) = env.identifier(row) {
                out.insert("url".into(), json!(format!("{}/issue/{identifier}", env.config.public_url)));
                out.insert("identifier".into(), json!(identifier));
            }
            if let Some(t) = rel(&crate::schema::TEAMS, row["team_id"].as_str()) {
                out.insert("team".into(), json!({ "id": t["id"], "key": t["key"], "name": t["name"] }));
            }
            if let Some(s) = rel(&crate::schema::WORKFLOW_STATES, row["state_id"].as_str()) {
                out.insert("state".into(), json!({ "id": s["id"], "name": s["name"], "color": s["color"], "type": s["type"] }));
            }
            if let Some(u) = rel(&crate::schema::USERS, row["assignee_id"].as_str()) {
                out.insert("assignee".into(), json!({ "id": u["id"], "name": u["name"], "email": u["email"] }));
            }
            let labels: Vec<Json> = row["label_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| rel(&crate::schema::LABELS, id.as_str()))
                .map(|l| json!({ "id": l["id"], "name": l["name"], "color": l["color"] }))
                .collect();
            out.insert("labels".into(), Json::Array(labels));
        }
        "projects" => {
            // Linear calls a project's status its `state`.
            out.insert("state".into(), row["status"].clone());
            out.insert("url".into(), json!(format!("{}/project/{}", env.config.public_url, row["id"].as_str().unwrap_or_default())));
            if let Some(u) = rel(&crate::schema::USERS, row["lead_id"].as_str()) {
                out.insert("lead".into(), json!({ "id": u["id"], "name": u["name"], "email": u["email"] }));
            }
            let teams: Vec<Json> = row["team_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| rel(&crate::schema::TEAMS, id.as_str()))
                .map(|t| json!({ "id": t["id"], "key": t["key"], "name": t["name"] }))
                .collect();
            out.insert("teams".into(), Json::Array(teams));
        }
        "cycles" => {
            if let Some(t) = rel(&crate::schema::TEAMS, row["team_id"].as_str()) {
                out.insert("team".into(), json!({ "id": t["id"], "key": t["key"], "name": t["name"] }));
            }
        }
        "comments" => {
            if let Some(i) = rel(&crate::schema::ISSUES, row["issue_id"].as_str()) {
                out.insert("issue".into(), json!({ "id": i["id"], "title": i["title"], "identifier": env.identifier(&i).ok() }));
            }
            if let Some(u) = rel(&crate::schema::PROJECT_UPDATES, row["project_update_id"].as_str()) {
                let project = rel(&crate::schema::PROJECTS, u["project_id"].as_str());
                out.insert(
                    "projectUpdate".into(),
                    json!({ "id": u["id"], "health": entities::health_out(u["health"].as_str()), "project": project.map(|p| json!({ "id": p["id"], "name": p["name"] })) }),
                );
                let anchor = format!("comment-{}", row["id"].as_str().unwrap_or_default());
                out.insert("url".into(), json!(entities::project_update_url(env, &u, &anchor)));
            }
            if let Some(u) = rel(&crate::schema::USERS, row["user_id"].as_str()) {
                out.insert("user".into(), json!({ "id": u["id"], "name": u["name"] }));
            }
        }
        "project_updates" => {
            out.insert("health".into(), json!(entities::health_out(row["health"].as_str())));
            if let Some(p) = rel(&crate::schema::PROJECTS, row["project_id"].as_str()) {
                out.insert("project".into(), json!({ "id": p["id"], "name": p["name"], "url": entities::project_url(env, &p) }));
            }
            if let Some(u) = rel(&crate::schema::USERS, row["user_id"].as_str()) {
                out.insert("user".into(), json!({ "id": u["id"], "name": u["name"] }));
            }
            out.insert("url".into(), json!(entities::project_update_url(env, row, &format!("update-{}", row["id"].as_str().unwrap_or_default()))));
        }
        other => super::webhook_streams::shape(env, other, row, &mut out),
    }
    Json::Object(out)
}

/// `shape` for other webhook streams (`webhook_streams.rs`).
pub(crate) fn shape_row(env: &Env, entity: &str, row: &Json) -> Json {
    shape(env, entity, row)
}

/// The row as the op before `op` left it (`None`: `op` created it).
pub(crate) fn previous(store: &Store, op: &Op) -> Option<Json> {
    store.with_conn(|c| {
        c.query_row(
            "SELECT data FROM ops WHERE entity = ?1 AND entity_id = ?2 AND seq < ?3 ORDER BY seq DESC LIMIT 1",
            params![op.entity, op.id, op.seq],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()
        .ok()
        .flatten()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
    })
}

/// The teams an event belongs to, for webhooks scoped to one team (a project can span several).
fn team_of(store: &Store, entity: &str, row: &Json) -> Vec<String> {
    match entity {
        // A comment on a project update belongs to the teams of the update's project.
        "comments" if row["issue_id"].is_null() => store
            .with_conn(|c| {
                c.query_row(
                    "SELECT p.team_ids FROM project_updates u JOIN projects p ON p.id = u.project_id WHERE u.id = ?1",
                    [row["project_update_id"].as_str().unwrap_or_default()],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()
                .ok()
                .flatten()
                .flatten()
            })
            .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
            .unwrap_or_default(),
        "comments" => store
            .with_conn(|c| c.query_row("SELECT team_id FROM issues WHERE id = ?1", [row["issue_id"].as_str().unwrap_or_default()], |r| r.get(0)).optional().ok().flatten())
            .into_iter()
            .collect(),
        "project_updates" => store
            .with_conn(|c| c.query_row("SELECT team_ids FROM projects WHERE id = ?1", [row["project_id"].as_str().unwrap_or_default()], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten())
            .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
            .unwrap_or_default(),
        "projects" => row["team_ids"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect(),
        other if super::webhook_streams::linear_type(other).is_some() => super::webhook_streams::team_of(store, other, row).unwrap_or_default(),
        _ => row["team_id"].as_str().map(str::to_string).into_iter().collect(),
    }
}

/// Build the payload (without `webhookId`/`webhookTimestamp`) and the team scope for an op.
/// The event for `op` as `view` may read it (`Access::redact`): a project's links to teams the
/// receiving webhook cannot see are left out (TEAM-16).
fn event(env: &Env, op: &Op, view: &crate::access::Access) -> Option<(&'static str, Vec<String>, Json)> {
    let ty = linear_type(&op.entity)?;
    // A comment on a Tangent page is not a Linear `Comment` event: Linear sends those for
    // issues, projects and updates, and this API serves no `Document` type yet.
    let on_page = |r: &Json| r["document_id"].is_string();
    if op.entity == "comments" && (op.data.as_ref().is_some_and(on_page) || previous(&env.store, op).as_ref().is_some_and(on_page)) {
        return None;
    }
    let mut prev = previous(&env.store, op).map(|p| view.redact(&op.entity, p));
    let mut data = op.data.clone().map(|d| view.redact(&op.entity, d));
    // Who of a person's own agents works on an issue stays in the workspace (agent_delegate.rs).
    if op.entity == "issues" {
        if let (Some(p), Some(d)) = (&prev, &data)
            && crate::agent_delegate::only_change(p, d)
        {
            return None;
        }
        prev = prev.map(crate::agent_delegate::unlisted);
        data = data.map(crate::agent_delegate::unlisted);
    }
    // An issue going to the trash is removed, as in Linear; a restore creates it again, and
    // nothing is sent about it (or comments on it) while it is in the trash.
    let trashed = |r: &Json| r["trashed_at"].is_string();
    let issue_trashed = |r: &Json| {
        env.store
            .with_conn(|c| c.query_row("SELECT trashed_at IS NOT NULL FROM issues WHERE id = ?1", [r["issue_id"].as_str().unwrap_or_default()], |r| r.get::<_, bool>(0)))
            .unwrap_or(false)
    };
    let (action, row) = match (&data, &prev) {
        (None, Some(p)) if op.entity == "issues" && trashed(p) => return None, // purged from the trash
        (None, Some(p)) => ("remove", p.clone()),
        (None, None) => return None,
        (Some(d), _) if op.entity == "comments" && issue_trashed(d) => return None,
        (Some(d), None) => ("create", d.clone()),
        (Some(d), Some(p)) if op.entity == "issues" => match (trashed(p), trashed(d)) {
            (false, true) => ("remove", d.clone()),
            (true, false) => ("create", d.clone()),
            (true, true) => return None,
            (false, false) => ("update", d.clone()),
        },
        (Some(d), Some(_)) => ("update", d.clone()),
    };
    if super::webhook_streams::skip(&env.store, &op.entity, &row) {
        return None;
    }
    let mut payload = json!({
        "action": action,
        "type": ty,
        "createdAt": op.created_at,
        "organizationId": env.store.with_conn(db::organization_id).ok(),
        "data": shape(env, &op.entity, &row),
    });
    if let Some(url) = payload["data"]["url"].as_str().map(str::to_string) {
        payload["url"] = json!(url);
    } else if op.entity == "comments" {
        payload["url"] = json!(format!("{}#comment-{}", payload["data"]["issue"]["identifier"].as_str().map(|i| format!("{}/issue/{i}", env.config.public_url)).unwrap_or_default(), op.id));
    }
    if action == "update"
        && let (Some(before), Some(after)) = (prev.as_ref().and_then(Json::as_object), row.as_object())
    {
        let changed: Map<String, Json> = before.iter().filter(|(k, v)| after.get(*k) != Some(*v)).map(|(k, v)| (camel(k), v.clone())).collect();
        if changed.is_empty() {
            return None; // e.g. a no-op re-save
        }
        payload["updatedFrom"] = Json::Object(changed);
    }
    if let Some(actor) = op.actor_id.as_deref().and_then(|a| env.store.with_conn(|c| read_row(c, &crate::schema::USERS, a).ok().flatten())) {
        // An installed app acting as itself (`actor=app`) is Linear's OAuth client actor
        // (`OauthClientActorWebhookPayload`: id, name, type; the type in the camelCase Linear's
        // actor sources use). Its id stays the app's user id, which is the app's `viewer.id`, so
        // clients that skip their own changes keep recognizing them.
        let app: Option<String> = env
            .store
            .with_conn(|c| c.query_row("SELECT name FROM oauth_apps WHERE actor_user_id = ?1", [actor["id"].as_str().unwrap_or_default()], |r| r.get(0)))
            .ok();
        payload["actor"] = match app {
            Some(name) => json!({ "id": actor["id"], "type": "oauthClient", "name": name }),
            None => json!({ "id": actor["id"], "type": "user", "name": actor["name"], "email": actor["email"] }),
        };
    }
    Some((ty, team_of(&env.store, &op.entity, &row), payload))
}

fn subscribers(store: &Store, ty: &str, teams: &[String]) -> Vec<Json> {
    let hooks = store.with_conn(|c| plain_rows(c, "SELECT * FROM webhooks WHERE enabled = 1", [])).unwrap_or_default();
    hooks
        .into_iter()
        .filter(|h| {
            let types: Vec<String> = h["resource_types"].as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
            let in_scope = h["all_public_teams"].as_i64() == Some(1) || h["team_id"].as_str().is_some_and(|t| teams.iter().any(|x| x == t));
            types.iter().any(|t| t == ty) && in_scope
        })
        .collect()
}

pub(crate) async fn deliver(store: Arc<Store>, config: Arc<Config>, webhook_id: String, mut payload: Json) {
    let delivery = uuid::Uuid::new_v4().to_string();
    let ty = payload["type"].as_str().unwrap_or_default().to_string();
    for attempt in 0..=config.webhook_retries.len() {
        if attempt > 0 {
            tokio::time::sleep(config.webhook_retries[attempt - 1]).await;
        }
        // Re-read each time: the webhook may have been disabled, deleted or given a new secret.
        let hook = store.with_conn(|c| plain_rows(c, "SELECT * FROM webhooks WHERE id = ?1 AND enabled = 1", [&webhook_id])).ok().and_then(|mut v| v.pop());
        let Some(hook) = hook else { return };
        // Recheck the subscriber's access and app event selection on every attempt
        // including retries (`rest_hooks::view`).
        if (hook["rest_hook"].as_i64() == Some(1) || hook["app_client_id"].is_string()) && !store.with_conn(|c| super::rest_hooks::still_sees(c, &hook, &payload)).unwrap_or(false) {
            if hook["rest_hook"].as_i64() == Some(1) {
                let _ = store.with_conn(super::rest_hooks::prune);
            }
            return;
        }
        let (url, secret) = (hook["url"].as_str().unwrap_or_default().to_string(), hook["secret"].as_str().unwrap_or_default().to_string());
        // Fresh timestamp and signature per attempt: receivers reject stale timestamps.
        let ts = now_ms();
        payload["webhookTimestamp"] = json!(ts);
        payload["webhookId"] = json!(webhook_id);
        let body = serde_json::to_vec(&payload).unwrap_or_default();
        // Checked at each attempt (DNS can change) and pinned to the checked address; a URL
        // inside the server's network fails without being called (`outbound::guard`).
        let (status, error) = match crate::outbound::guard(&store, &url).await {
            Err(e) => (None, format!("not sent: {e}")),
            Ok((host, addr)) => {
                let pinned = crate::outbound::pinned_client(&host, addr, config.webhook_timeout);
                match post(&pinned, &url, &delivery, &ty, ts, &secret, body).await {
                    None => return super::webhook_streams::delivered(&store, &webhook_id),
                    Some(failure) => failure,
                }
            }
        };
        tracing::warn!(webhook = %webhook_id, attempt, ?status, "webhook delivery failed: {error}");
        let _ = store.with_conn(|c| {
            c.execute(
                "INSERT INTO webhook_failures (id, webhook_id, execution_id, url, http_status, response_or_error, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![uuid::Uuid::new_v4().to_string(), webhook_id, delivery, url, status, error, now()],
            )
        });
    }
    // Every attempt failed (API-15).
    super::webhook_streams::failed_delivery(&store, &config, &webhook_id);
}

/// One signed POST. `None` on success, else the status and what to record: the status only,
/// never what the receiver wrote back (it may be an internal service's error page).
pub(crate) async fn post(client: &reqwest::Client, url: &str, delivery: &str, ty: &str, ts: i64, secret: &str, body: Vec<u8>) -> Option<(Option<u16>, String)> {
    let signature = sign(secret, &body);
    let result = client
        .post(url)
        .header("Content-Type", "application/json; charset=utf-8")
        .header("User-Agent", "Tangent-Webhook/1")
        .header("Linear-Delivery", delivery)
        .header("Linear-Event", ty)
        .header("Linear-Timestamp", ts.to_string())
        .header("Linear-Signature", signature)
        .body(body)
        .send()
        .await;
    match result {
        Ok(r) if r.status().is_success() => None,
        Ok(r) => {
            let status = r.status().as_u16();
            Some((Some(status), format!("the server answered HTTP {status}")))
        }
        Err(e) if e.is_timeout() => Some((None, "the server did not answer in time".into())),
        Err(_) => Some((None, "the server could not be reached".into())),
    }
}

fn dispatch(env: &Env, op: &Op) {
    // Private rows never leave the server: notifications, other people's views.
    if op.audience.is_some() {
        return;
    }
    super::webhook_streams::dispatch(env, op);
    let Some((ty, teams, _)) = event(env, op, &crate::access::Access::server()) else { return };
    // Workspace-wide webhooks see what someone outside every private team sees (`access.rs`);
    // team webhooks see their own team too, and nobody sees a page private to its people.
    for hook in subscribers(&env.store, ty, &teams) {
        // A REST hook (`rest_hooks.rs`) sees what its subscriber sees.
        let view = match env.store.with_conn(|c| super::rest_hooks::view(c, &hook)) {
            Ok(Some(v)) => v,
            // A REST hook that may no longer deliver goes (`rest_hooks::prune`).
            Ok(None) => {
                let _ = env.store.with_conn(super::rest_hooks::prune);
                continue;
            }
            Err(_) => continue,
        };
        if !view.sees_op(op) {
            continue;
        }
        let Some((_, _, payload)) = event(env, op, &view) else { continue };
        if !super::rest_hooks::wants(&hook, &payload) {
            continue;
        }
        let id = hook["id"].as_str().unwrap_or_default().to_string();
        tokio::spawn(deliver(env.store.clone(), env.config.clone(), id, payload.clone()));
    }
}

/// Start the webhook dispatcher. It resumes from where it stopped (`compat_meta.webhook_seq`);
/// on first start it begins at the current end of the op log rather than replaying history.
pub fn spawn(store: Arc<Store>, config: Arc<Config>) -> tokio::task::JoinHandle<()> {
    let mut rx = store.events.subscribe();
    let env = Env { store: store.clone(), config: config.clone(), caller: Caller::full(String::new()), access: crate::access::Access::server(), file_url_ttl: None, cache: super::RequestCache::off() };
    // Fix the starting point now, not when the task first runs, so no write slips past.
    let saved = store.with_conn(|c| db::meta_get(c, "webhook_seq")).ok().flatten().and_then(|s| s.parse::<i64>().ok());
    let mut last = match saved {
        Some(s) => s,
        None => store.with_conn(|c| c.query_row("SELECT COALESCE(MAX(seq), 0) FROM ops", [], |r| r.get(0))).unwrap_or(0),
    };
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(config.webhook_tick);
        loop {
            // Non-data events queued outside the op log (`webhook_streams.rs`).
            super::webhook_streams::drain(&store, &config);
            // Always read from the log; the broadcast is only a wake-up, so a lagged receiver loses nothing.
            loop {
                let Ok(batch) = store.ops_since(last, 500) else { break };
                let Some(end) = batch.last().map(|o| o.seq) else { break };
                for op in &batch {
                    dispatch(&env, op);
                }
                last = end;
                let _ = store.with_conn(|c| db::meta_set(c, "webhook_seq", &last.to_string()));
            }
            tokio::select! {
                r = rx.recv() => match r {
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                },
                _ = super::webhook_streams::WAKE.notified() => {}
                // SLA deadlines come with time, not with writes.
                _ = tick.tick() => super::webhook_streams::sla_tick(&env),
            }
        }
    })
}
