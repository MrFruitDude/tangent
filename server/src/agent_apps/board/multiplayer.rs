use super::*;
use axum::response::sse::{Event, KeepAlive, Sse};

pub(super) fn record(c: &Connection, w: &Work, v: &Viewer, action: &str, now: i64) -> Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO agent_work_shared(task,state) VALUES(?,?)",
        params![w.id, json!(w.shared).to_string()],
    )?;
    let action = match v {
        Viewer::Owner(Person { via: Some(app), .. }) => format!("{action} through {app}"),
        _ => action.to_owned(),
    };
    c.execute("INSERT INTO agent_work_activity VALUES(?,?,?,?,?)", params![w.id, w.version, v.id(), action, now])?;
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
    #[serde(default)]
    specialties: String,
    #[serde(default)]
    preferences: String,
}

pub(crate) async fn register(State(store): State<Arc<Store>>, h: HeaderMap, Path(team): Path<String>, Json(p): Json<Profile>) -> Result<Json<Value>> {
    set_profile(&store, &Viewer::from(&store, &h)?, &team, p).map(Json)
}

pub(super) fn set_profile(store: &Store, v: &Viewer, team: &str, p: Profile) -> Result<Value> {
    if !matches!(v, Viewer::Worker(_)) {
        return Err(DENIED);
    }
    if p.role.trim().is_empty() || p.role.len() > 80 || p.specialties.len() > 320 || p.preferences.len() > 320 {
        return Err(Error(StatusCode::BAD_REQUEST, "Check role and profile length: at most 80 bytes for role, 320 for the others"));
    }
    // Other people's agents read this.
    [&p.role, &p.specialties, &p.preferences].into_iter().try_for_each(|text| secrets::refuse(text))?;
    store.with_conn(|c| {
        if !v.access(c)?.sees_team(team) {
            return Err(HIDDEN);
        }
        c.execute("INSERT OR REPLACE INTO agent_work_profiles VALUES(?,?,?)", params![team, v.id(), json!(p).to_string()])?;
        Ok(json!(p))
    })
}

pub(crate) async fn profiles(State(store): State<Arc<Store>>, h: HeaderMap, Path(team): Path<String>) -> Result<impl IntoResponse> {
    let v = Viewer::from(&store, &h)?;
    store.with_conn(|c| {
        if !v.access(c)?.sees_team(&team) {
            return Err(HIDDEN);
        }
        let by = asker(c, &v)?;
        let mut q = c.prepare("SELECT worker,profile FROM agent_work_profiles WHERE team=?")?;
        let mut result = json!({});
        for row in q.query_map([&team], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (id, profile) = row?;
            if eligible(c, &id, &team, &by).is_ok() {
                result[&id] = serde_json::from_str(&profile).map_err(|_| HIDDEN)?;
            }
        }
        Ok(([(axum::http::header::CACHE_CONTROL, "private, no-store")], Json(result)))
    })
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
    let (id, fields) = tools::split(args)?;
    let cmd: Command = tools::parse(fields)?;
    let started = matches!(cmd.action, Action::Claim { .. } | Action::Resume { .. });
    let v = Viewer::Worker(caller.clone());
    let done = apply(store, &v, &id, cmd).map_err(|e| e.1)?;
    if !started {
        return Ok(tools::saved(&done));
    }
    let mut item = store.with_conn(|c| tools::full(c, &v, &id, 0, store.now_ms())).map_err(|e| e.1)?;
    if !done["lease"].is_null() {
        item["lease"] = done["lease"].clone();
    }
    Ok(item)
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
                        .map(|w| channel::newest(c, &w, &v).map(|seq| (w.id, w.version, seq)))
                        .collect::<Result<Vec<_>>>()
                })
                .ok()?;
            // Shows people which agents are there. It never counts as someone who can be woken.
            let now = store.now_ms();
            let _ = store.with_conn(|c| events::here(c, v.id(), now));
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
