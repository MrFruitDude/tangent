//! Manual incident import and refresh via Spike's documented REST API. Only explicit
//! imports are watched. A webhook or a pasted URL cannot initiate reads with the org key.
use super::vendors::{Client, call};
use super::{Action, Vendor, admin, credentials, error, segment, valid_external_id, vendor_answer};
use crate::{Store, alerts, compat::CompatState, inbound};
use axum::{
    Json as AxumJson,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use reqwest::Method;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value as Json, json};
use std::time::Duration;

fn in_team(client: &Client, id: &str) -> bool {
    valid_external_id(Vendor::Spike, id)
        && id
            .rsplit_once('-')
            .is_some_and(|(uid, n)| client.creds["team_uid"] == uid && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

async fn notes(store: &Store, client: &Client, id: &str) -> Result<Vec<Json>, String> {
    let mut r = call(store, client, Method::GET, &format!("/incidents/{}/notes/list", segment(id)), None).await?;
    if r["success"] != true || r["incident"]["counterId"] != id {
        return Err("Spike did not return the requested incident’s notes".into());
    }
    match r["notes"].take() {
        Json::Array(notes) => Ok(notes),
        _ => Err("Missing Spike notes".into()),
    }
}

pub(super) async fn send(store: &Store, client: &Client, id: &str, action: Action, text: &str) -> Result<Json, String> {
    if !in_team(client, id) {
        return Err("Check the Spike team and incident counter ID. Reconnect older Spike connections.".into());
    }
    if action == Action::Comment {
        if text.trim().is_empty() || text.encode_utf16().count() > 10_000 {
            return Err("Spike notes must contain 1–10,000 characters including the issue link".into());
        }
        // The URL fragment identifies the original comment, even for two identical replies.
        if notes(store, client, id).await?.iter().any(|n| n["content"] == text) {
            return Ok(Json::Null);
        }
        if super::connection_id(store, Vendor::Spike) != client.connection || !store.with_conn(|c| super::settings(c, Vendor::Spike).sync_comments) {
            return Ok(Json::Null);
        }
        let r = call(
            store,
            client,
            Method::POST,
            &format!("/incidents/{}/notes", segment(id)),
            Some(json!({"content": text})),
        )
        .await?;
        if r["success"] != true || !r["note"]["_id"].is_string() {
            return Err("Spike did not confirm the note".into());
        }
        return Ok(r);
    }
    let path = match action {
        Action::Resolve => "/incidents/resolve",
        Action::Start => "/incidents/acknowledge",
        _ => return Ok(Json::Null),
    };
    let r = call(store, client, Method::POST, path, Some(json!({"ids": [id]}))).await?;
    if r["success"] != true || !r["incidents"].as_array().is_some_and(|a| a.iter().any(|i| i["counterId"] == id)) {
        return Err("Spike did not confirm the status change".into());
    }
    Ok(r)
}

pub(super) async fn sync(State(st): State<CompatState>, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let user = match admin(&st, &headers) {
        Ok(user) => user,
        Err(r) => return r,
    };
    let Ok(input) = serde_json::from_slice::<Json>(&body) else {
        return error(StatusCode::BAD_REQUEST, "Send an incident and a destination team");
    };
    let id = input["counter_id"].as_str().unwrap_or_default().trim();
    let dest = input["team_id"].as_str().unwrap_or_default();
    let Some(team) = st.store.with_conn(|c| {
        let t = crate::lookup::team(c, dest).ok()?;
        let team = t["id"].as_str()?;
        crate::access::Access::for_user(c, &user).ok()?.sees_team(team).then(|| team.to_owned())
    }) else {
        return error(StatusCode::BAD_REQUEST, "Choose a team you can access");
    };
    match refresh(&st.store, &st.config.public_url, &team, id, None).await {
        Ok(ident) => {
            let mut out = vendor_answer(&st, Vendor::Spike);
            out["synced_issue"] = json!(ident);
            AxumJson(out).into_response()
        }
        Err(e) => error(StatusCode::BAD_REQUEST, e),
    }
}

fn apply(store: &Store, base: &str, target: &inbound::Target, payload: Json) -> Result<Json, String> {
    let alerts::Mapped::Items(items) = super::adapters::spike_payload(payload).map_err(|e| e.1)? else {
        return Ok(Json::Null);
    };
    let mut result = Json::Null;
    for item in items {
        result = alerts::one(store, base, target, item).map_err(|e| e.1)?.1;
    }
    Ok(result)
}

async fn refresh(store: &Store, base: &str, team: &str, id: &str, expected: Option<&str>) -> Result<String, String> {
    let (conn, creds) = credentials(store, Vendor::Spike)?;
    let client = Client::new(Vendor::Spike, Some(conn.clone()), &creds);
    if expected.is_some_and(|c| c != conn) || !in_team(&client, id) {
        return Err("Enter an incident ID from the connected Spike team, such as ops-116".into());
    }
    let r = call(store, &client, Method::GET, &format!("/incidents/{}", segment(id)), None).await?;
    let inc = &r["incident"];
    let status = inc["status"].as_str().unwrap_or_default();
    if inc["counterId"] != id || !matches!(status, "ACK" | "NACK" | "RES") || !inc["message"].is_string() {
        return Err("Spike did not return the requested incident".into());
    }
    let messages = notes(store, &client, id).await?;
    if super::connection_id(store, Vendor::Spike).as_deref() != Some(&conn) {
        return Err("Spike connection changed".into());
    }
    let target = inbound::Target {
        token_id: String::new(),
        team_id: team.into(),
        template: Default::default(),
        signing_secret: None,
        alert_lifecycle: true,
        template_id: None,
    };
    let previous = inbound::seen(store, team, "spike", id);
    let last: Option<String> = store
        .with_conn(|c| {
            c.query_row(
                "SELECT s.last_status FROM spike_imports s JOIN issues i ON i.id=s.issue_id AND i.team_id=s.team_id
         JOIN monitoring_records m ON m.issue_id=i.id AND m.vendor='spike' AND m.external_id=s.counter_id
         JOIN attachments a ON a.id=m.attachment_id AND a.issue_id=i.id
         WHERE s.connection_id=?1 AND s.team_id=?2 AND s.counter_id=?3 AND s.issue_id=?4 AND i.archived_at IS NULL",
                params![conn, team, id, previous],
                |r| r.get(0),
            )
            .optional()
        })
        .map_err(|_| "Cannot read Spike links")?;
    if expected.is_some() && last.as_deref().is_none_or(str::is_empty) {
        return Err("Spike link was removed".into());
    }
    if let Some(issue) = &previous {
        let active = store.with_conn(|c| {
            c.query_row(
                "SELECT EXISTS(SELECT 1 FROM issues WHERE id=?1 AND team_id=?2 AND archived_at IS NULL)",
                params![issue, team],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false)
        });
        if !active {
            return Err("This incident’s issue was moved or archived".into());
        }
    }
    // Only actual changes in Spike move the issue. Repeating an old ACK must not
    // undo a local move to Todo or a resolution still waiting in the outbox.
    if last.as_deref() != Some(status) {
        if previous.is_none() && status == "RES" {
            return Err("Choose an active incident. This one is already resolved.".into());
        }
        apply(store, base, &target, json!({"incident": inc}))?;
    }
    let issue = inbound::seen(store, team, "spike", id).ok_or("Could not link the Spike incident")?;
    if last.as_deref() != Some(status) {
        store
            .with_conn(|c| {
                c.execute(
                    "INSERT OR REPLACE INTO spike_imports(connection_id,team_id,counter_id,issue_id,last_status) VALUES (?1,?2,?3,?4,?5)",
                    params![conn, team, id, issue, status],
                )
            })
            .map_err(|_| "Could not save the Spike link")?;
    }
    for note in messages {
        if note["_id"].is_string() && note["content"].is_string() && note["archived"] != true {
            apply(
                store,
                base,
                &target,
                json!({"event":"incident.note_added","incident":{"counterId":id},"note":note}),
            )?;
        }
    }
    store.with_conn(|c| crate::lookup::issue(c, &issue).map(|i| crate::lookup::identifier(c, &i)))
}

pub(super) async fn poll(store: &Store, base: &str) {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let rows = store.with_conn(|c| -> rusqlite::Result<Vec<(String, String, String)>> {
            let mut stmt = c.prepare(
                "SELECT DISTINCT s.connection_id,s.team_id,s.counter_id FROM spike_imports s
                JOIN issues i ON i.id=s.issue_id AND i.team_id=s.team_id
                JOIN monitoring_records m ON m.issue_id=i.id AND m.vendor='spike' AND m.external_id=s.counter_id
                JOIN attachments a ON a.id=m.attachment_id AND a.issue_id=i.id WHERE i.archived_at IS NULL AND s.last_status<>''",
            )?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect()
        });
        for (conn, team, id) in rows.unwrap_or_default() {
            if let Err(e) = refresh(store, base, &team, &id, Some(&conn)).await {
                tracing::warn!("Spike incident refresh failed: {e}");
            }
        }
    }
}
