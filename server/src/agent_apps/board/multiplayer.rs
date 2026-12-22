use super::*;
use axum::extract::Query;
use axum::response::sse::{Event, KeepAlive, Sse};

pub(super) fn record(c: &Connection, w: &Work, v: &Viewer, action: &str, now: i64) -> Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO agent_work_shared(task,state) VALUES(?,?)",
        params![w.id, json!(w.shared).to_string()],
    )?;
    c.execute(
        "INSERT INTO agent_work_activity VALUES(?,?,?,?,?)",
        params![w.id, w.version, v.id(), action, now],
    )?;
    Ok(())
}

pub(super) fn list_for(store: &Store, v: &Viewer) -> Result<Vec<Value>> {
    let now = store.now_ms();
    store.with_conn(|c| read(c, v, None)?.iter().map(|w| w.view(c, v, now)).collect())
}

pub(super) fn validate_pr(link: String) -> Result<String> {
    if !regex::Regex::new(r"^https://github\.com/[a-zA-Z0-9_-]+/[a-zA-Z0-9_.-]+/pull/[1-9][0-9]{0,15}$")
        .unwrap()
        .is_match(&link)
        || link.len() > 512
        || link.contains("/../")
        || link.contains("/./")
    {
        return Err(Error(StatusCode::BAD_REQUEST, "Provide a GitHub pull request URL"));
    }
    Ok(link)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Profile {
    role: String,
    specialties: String,
    preferences: String,
}

pub(crate) async fn register(State(store): State<Arc<Store>>, h: HeaderMap, Path(team): Path<String>, Json(p): Json<Profile>) -> Result<Json<Value>> {
    let v = Viewer::from(&store, &h)?;
    if !matches!(v, Viewer::Worker(_)) {
        return Err(DENIED);
    }
    if p.role.trim().is_empty() || p.role.len() > 80 || p.specialties.len() > 320 || p.preferences.len() > 320 {
        return Err(Error(StatusCode::BAD_REQUEST, "Check role and profile length"));
    }
    // Other people's agents read this.
    [&p.role, &p.specialties, &p.preferences].into_iter().try_for_each(|text| secrets::refuse(text))?;
    store.with_conn(|c| {
        if !v.access(c)?.sees_team(&team) {
            return Err(HIDDEN);
        }
        c.execute(
            "INSERT OR REPLACE INTO agent_work_profiles VALUES(?,?,?)",
            params![team, v.id(), json!(p).to_string()],
        )?;
        Ok(Json(json!(p)))
    })
}

pub(crate) async fn profiles(State(store): State<Arc<Store>>, h: HeaderMap, Path(team): Path<String>) -> Result<impl IntoResponse> {
    let v = Viewer::from(&store, &h)?;
    store.with_conn(|c| {
        if !v.access(c)?.sees_team(&team) {
            return Err(HIDDEN);
        }
        let mut q = c.prepare("SELECT worker,profile FROM agent_work_profiles WHERE team=?")?;
        let mut result = json!({});
        for row in q.query_map([&team], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (id, profile) = row?;
            if eligible(c, &id, &team).is_ok() {
                result[&id] = serde_json::from_str(&profile).map_err(|_| HIDDEN)?;
            }
        }
        Ok(([(axum::http::header::CACHE_CONTROL, "private, no-store")], Json(result)))
    })
}

pub(super) fn media(c: &Connection, task: &str, round: i64) -> Result<Value> {
    let mut q = c.prepare(
        "SELECT f.id,f.filename,m.actor,m.version FROM agent_work_media m JOIN files f ON f.id=m.file_id WHERE m.task=? AND m.version>? ORDER BY m.version",
    )?;
    let rows = q.query_map(params![task, round], |r| {
        Ok(json!({"id":r.get::<_,String>(0)?,"filename":r.get::<_,String>(1)?,"actor":r.get::<_,String>(2)?,"version":r.get::<_,i64>(3)?}))
    })?;
    Ok(Value::Array(rows.collect::<rusqlite::Result<Vec<_>>>()?))
}

#[derive(Deserialize)]
pub(crate) struct Upload {
    version: Option<i64>,
    round: Option<i64>,
    lease: Option<String>,
}

pub(crate) async fn proof(
    State(store): State<Arc<Store>>,
    h: HeaderMap,
    Path(id): Path<String>,
    Query(u): Query<Upload>,
    bytes: axum::body::Bytes,
) -> Result<Json<Value>> {
    let v = Viewer::from(&store, &h)?;
    if !matches!(v, Viewer::Worker(_)) {
        return Err(DENIED);
    }
    let w = store.with_conn(|c| read(c, &v, Some(&id)))?.pop().ok_or(HIDDEN)?;
    let active = if w.worker == v.id() {
        w.summary.is_none()
    } else {
        w.mates.iter().any(|m| m.id == v.id() && m.status == "working")
    };
    // Check before storing up to 25 MB for a process that has to stop. `apply` checks again.
    store.with_conn(|c| channel::hold(c, &w.id, v.id(), u.lease.as_deref(), store.now_ms()))?;
    let cmd = Command {
        version: u.version,
        round: u.round,
        lease: u.lease,
        action: Action::Attach { file: String::new() },
    };
    current(&w, &cmd)?;
    if !(w.status == "working" || w.status == "question" && w.worker != v.id()) || !active {
        return Err(STALE);
    }
    let (kind, name) = match crate::files::sniff_image(&bytes) {
        Some("image/png") => ("image/png", "Screenshot.png"),
        Some("image/jpeg") => ("image/jpeg", "Screenshot.jpg"),
        _ if bytes.len() >= 16 && &bytes[4..8] == b"ftyp" => match &bytes[8..12] {
            b"qt  " => ("video/quicktime", "Recording.mov"),
            b"mp41" | b"mp42" | b"isom" | b"iso2" | b"avc1" | b"M4V " => ("video/mp4", "Recording.mp4"),
            _ => return Err(Error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Use MP4 or MOV")),
        },
        _ => return Err(Error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Use PNG, JPEG, MP4 or MOV")),
    };
    let file = crate::files::save(&store, &bytes, kind, name, Some(v.id())).map_err(|(code, _)| Error(code, "Could not store proof"))?;
    let file = file["id"].as_str().ok_or(HIDDEN)?;
    let result = apply(
        &store,
        &v,
        &id,
        Command {
            action: Action::Attach { file: file.into() },
            ..cmd
        },
    );
    if result.is_err() {
        store.with_conn(|c| c.execute("DELETE FROM files WHERE id=?", [file]))?;
    }
    result.map(Json)
}

// A guessed file ID, a signed link or a Markdown reference cannot grant access to board media.
pub(crate) fn proof_access(store: &Store, h: &HeaderMap, id: &str) -> rusqlite::Result<Option<bool>> {
    let task = store.with_conn(|c| {
        c.query_row("SELECT task FROM agent_work_media WHERE file_id=?", [id], |r| r.get::<_, String>(0))
            .optional()
    })?;
    Ok(task.map(|task| Viewer::from(store, h).is_ok_and(|v| store.with_conn(|c| read(c, &v, Some(&task))).is_ok_and(|rows| !rows.is_empty()))))
}

pub(crate) fn worker(store: &Store, caller: &compat::Caller) -> bool {
    caller.has("app:assignable")
        && caller.has("read")
        && matches!(caller.credential, compat::Credential::OAuth(_))
        && store.with_conn(|c| Viewer::Worker(caller.clone()).access(c)).is_ok()
}

pub(crate) fn queue(store: &Store, caller: &compat::Caller) -> std::result::Result<Vec<Value>, String> {
    list_for(store, &Viewer::Worker(caller.clone())).map_err(|e| e.1.into())
}

pub(crate) fn command(store: &Store, caller: &compat::Caller, args: &serde_json::Map<String, Value>) -> std::result::Result<Value, String> {
    let mut fields = args.clone();
    let Some(Value::String(id)) = fields.remove("id") else {
        return Err("Task ID required".into());
    };
    let cmd = serde_json::from_value(Value::Object(fields)).map_err(|_| "Invalid task command")?;
    apply(store, &Viewer::Worker(caller.clone()), &id, cmd).map_err(|e| e.1.into())
}

// Subscribe before taking a snapshot. Wake-ups coalesce. Every reconnect starts with the current
// queue, and every signal rechecks the credential and visibility before notifying the client.
pub(crate) fn stream(store: Arc<Store>, headers: HeaderMap) -> Response {
    let rx = store.work_changed.subscribe();
    let state = (store, headers, rx, None::<Vec<(String, i64, i64)>>);
    let stream = futures_util::stream::unfold(state, |(store, headers, mut rx, previous)| async move {
        loop {
            if previous.is_some() && matches!(tokio::time::timeout(std::time::Duration::from_secs(30), rx.changed()).await, Ok(Err(_))) {
                return None;
            }
            let v = Viewer::from(&store, &headers).ok()?;
            if !matches!(v, Viewer::Worker(_)) {
                return None;
            }
            // A message wakes its reader without changing the task's version.
            let versions = store
                .with_conn(|c| {
                    read(c, &v, None)?
                        .into_iter()
                        .map(|w| channel::newest(c, &w.id, &v).map(|seq| (w.id, w.version, seq)))
                        .collect::<Result<Vec<_>>>()
                })
                .ok()?;
            if previous.as_ref() == Some(&versions) {
                continue;
            }
            let event = Event::default()
                .event("message")
                .data(r#"{"jsonrpc":"2.0","method":"notifications/resources/list_changed"}"#);
            return Some((Ok::<_, std::convert::Infallible>(event), (store, headers, rx, Some(versions))));
        }
    });
    (
        [
            (axum::http::header::CACHE_CONTROL, "private, no-store"),
            (axum::http::HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        Sse::new(stream).keep_alive(KeepAlive::default()),
    )
        .into_response()
}
