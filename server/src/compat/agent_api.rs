//! Linear's agent API on `/graphql` (API-28…31): `AgentSession`, `AgentActivity` and their
//! queries, `agentActivityCreate`, `agentSessionUpdate`, `agentSessionUpdateExternalUrl`,
//! `agentSessionCreateOnIssue` / `OnComment` and `issueRepositorySuggestions`. Sessions are
//! changed only by the agent app that owns them (`appUser`), acting with its install's reach.

use super::model::{Kind, Obj, Out, related};
use super::mutation::{apply, current_seq, id_arg, input, mutation, need_write};
use super::query::{Scope, by_id, list, not_found};
use super::{Env, forbidden, internal, invalid};
use crate::agent_apps::{self as aa, NewActivity};
use crate::store::record;
use async_graphql::Result;
use rusqlite::params;
use serde_json::{Map, Value as Json, json};

fn s<'a>(r: &'a Json, k: &str) -> Option<&'a str> {
    r.get(k).and_then(Json::as_str)
}

fn status_enum(v: Option<&str>) -> Out {
    match aa::STATUSES.iter().find(|x| Some(**x) == v) {
        Some(x) => Out::Enum(x),
        None => Out::Enum("pending"),
    }
}

fn type_enum(v: Option<&str>) -> &'static str {
    aa::ACTIVITY_TYPES.iter().find(|x| Some(**x) == v).copied().unwrap_or("thought")
}

/// The schema type of an activity's content.
fn content_type(kind: &str) -> &'static str {
    match kind {
        "action" => "AgentActivityActionContent",
        "elicitation" => "AgentActivityElicitationContent",
        "error" => "AgentActivityErrorContent",
        "prompt" => "AgentActivityPromptContent",
        "response" => "AgentActivityResponseContent",
        _ => "AgentActivityThoughtContent",
    }
}

fn links(r: &Json) -> Vec<Json> {
    r["external_links"].as_array().cloned().unwrap_or_default()
}

pub fn field(env: &Env, args: &Map<String, Json>, kind: Kind, r: &Json, field: &str) -> Result<Option<Out>> {
    let id = s(r, "id").unwrap_or_default().to_string();
    Ok(Some(match (kind, field) {
        (_, "id") => Out::Val(r["id"].clone()),
        (_, "createdAt") => Out::Val(r["created_at"].clone()),
        (_, "updatedAt") => Out::Val(r["updated_at"].clone()),
        (_, "archivedAt") => Out::Null,
        (Kind::AgentSession, "appUser") => related(env, Kind::User, s(r, "app_user_id"))?,
        (Kind::AgentSession, "creator") => related(env, Kind::User, s(r, "creator_id"))?,
        (Kind::AgentSession, "dismissedBy") => related(env, Kind::User, s(r, "dismissed_by"))?,
        (Kind::AgentSession, "issue") => related(env, Kind::Issue, s(r, "issue_id"))?,
        (Kind::AgentSession, "comment") => related(env, Kind::Comment, s(r, "comment_id"))?,
        (Kind::AgentSession, "sourceComment") => match (s(r, "source_comment_id"), s(r, "comment_id")) {
            (Some(src), Some(root)) if src != root => related(env, Kind::Comment, Some(src))?,
            _ => Out::Null,
        },
        (Kind::AgentSession, "status") => status_enum(s(r, "status")),
        (Kind::AgentSession, "summary") => Out::Val(r["summary"].clone()),
        (Kind::AgentSession, "plan") => Out::Val(r["plan"].clone()),
        (Kind::AgentSession, "context") => Out::Val(json!({})),
        (Kind::AgentSession, "sourceMetadata") => Out::Val(json!({ "type": r["source"], "agentSessionMetadata": { "sourceCommentId": r["source_comment_id"] } })),
        (Kind::AgentSession, "externalLinks") => Out::Many(links(r).into_iter().map(Obj::Plain).collect()),
        (Kind::AgentSession, "externalUrls") => Out::Val(json!(links(r))),
        (Kind::AgentSession, "externalLink") => Out::Val(links(r).first().map(|l| l["url"].clone()).unwrap_or(Json::Null)),
        (Kind::AgentSession, "startedAt") => Out::Val(r["started_at"].clone()),
        (Kind::AgentSession, "endedAt") => Out::Val(r["ended_at"].clone()),
        (Kind::AgentSession, "dismissedAt") => Out::Val(r["dismissed_at"].clone()),
        (Kind::AgentSession, "slugId") => Out::Val(json!(id.split('-').next().unwrap_or(&id))),
        (Kind::AgentSession, "type") => Out::Enum("commentThread"),
        (Kind::AgentSession, "url") => match env.row(Kind::Issue, s(r, "issue_id").unwrap_or_default())? {
            Some(i) => Out::Val(json!(format!("{}#agent-session-{id}", env.issue_url(&i)?))),
            None => Out::Null,
        },
        (Kind::AgentSession, "activities") => {
            let mut a = args.clone();
            let f = a.remove("filter");
            let mut out = list(env, Kind::AgentActivity, &a, Scope::Eq("session_id", id))?;
            if let (Some(f), Obj::Connection { nodes, .. }) = (f, &mut out) {
                nodes.retain(|n| matches!(n, Obj::Row(_, row) if activity_matches(row, &f)));
            }
            Out::One(out)
        }
        (Kind::AgentActivity, "agentSession") => related(env, Kind::AgentSession, s(r, "session_id"))?,
        (Kind::AgentActivity, "user") => related(env, Kind::User, s(r, "user_id"))?,
        (Kind::AgentActivity, "promptAuthor") => if s(r, "type") == Some("prompt") { related(env, Kind::User, s(r, "user_id"))? } else { Out::Null },
        (Kind::AgentActivity, "ephemeral") => Out::Val(json!(r["ephemeral"].as_bool().unwrap_or(false))),
        (Kind::AgentActivity, "signal") => match s(r, "signal") {
            Some("stop") => Out::Enum("stop"),
            Some("auth") => Out::Enum("auth"),
            Some("select") => Out::Enum("select"),
            Some("continue") => Out::Enum("continue"),
            _ => Out::Null,
        },
        (Kind::AgentActivity, "signalMetadata") => Out::Val(r["signal_metadata"].clone()),
        (Kind::AgentActivity, "sourceComment") => related(env, Kind::Comment, s(r, "source_comment_id"))?,
        (Kind::AgentActivity, "sourceMetadata") => Out::Null,
        (Kind::AgentActivity, "content") => {
            let ty = s(r, "type").unwrap_or("thought");
            let mut c = json!({ "type": ty });
            for (k, col) in [("body", "body"), ("action", "action"), ("parameter", "parameter"), ("result", "result"), ("reasonCode", "reason_code")] {
                c[k] = r[col].clone();
            }
            if ty == "action" {
                c["parameter"] = json!(s(r, "parameter").unwrap_or(""));
                c["action"] = json!(s(r, "action").unwrap_or(""));
            } else {
                c["body"] = json!(s(r, "body").unwrap_or(""));
            }
            Out::One(Obj::Typed(content_type(ty), c))
        }
        _ => return Ok(None),
    }))
}

/// Fields of an activity's content object.
pub fn typed_field(v: &Json, field: &str) -> Option<Out> {
    match field {
        "type" => Some(Out::Enum(type_enum(v["type"].as_str()))),
        "title" => Some(Out::Null),
        other => v.get(other).map(|x| if x.is_null() { Out::Null } else { Out::Val(x.clone()) }),
    }
}

/// The parts of `AgentActivityFilter` agents use: session, type, source comment.
fn activity_matches(row: &Json, f: &Json) -> bool {
    let cmp = |col: &str, c: &Json| -> bool {
        let v = row[col].as_str();
        if let Some(eq) = c.get("eq").and_then(Json::as_str) {
            return v == Some(eq);
        }
        if let Some(neq) = c.get("neq").and_then(Json::as_str) {
            return v != Some(neq);
        }
        if let Some(list) = c.get("in").and_then(Json::as_array) {
            return list.iter().any(|x| x.as_str() == v);
        }
        if let Some(null) = c.get("null").and_then(Json::as_bool) {
            return v.is_none() == null;
        }
        true
    };
    if let Some(and) = f.get("and").and_then(Json::as_array)
        && !and.iter().all(|g| activity_matches(row, g))
    {
        return false;
    }
    if let Some(or) = f.get("or").and_then(Json::as_array)
        && !or.is_empty()
        && !or.iter().any(|g| activity_matches(row, g))
    {
        return false;
    }
    for (key, col) in [("agentSessionId", "session_id"), ("type", "type"), ("id", "id")] {
        if let Some(c) = f.get(key)
            && !cmp(col, c)
        {
            return false;
        }
    }
    if let Some(c) = f.get("sourceComment") {
        if let Some(null) = c.get("null").and_then(Json::as_bool) {
            return row["source_comment_id"].is_null() == null;
        }
        if let Some(idc) = c.get("id") {
            return cmp("source_comment_id", idc);
        }
    }
    true
}

pub fn query(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    Ok(Some(match field {
        "agentSession" => by_id(env, Kind::AgentSession, args)?,
        "agentActivity" => by_id(env, Kind::AgentActivity, args)?,
        "agentSessions" => Out::One(list(env, Kind::AgentSession, args, Scope::All)?),
        "agentActivities" => {
            let mut a = args.clone();
            let f = a.remove("filter");
            let mut out = list(env, Kind::AgentActivity, &a, Scope::All)?;
            if let (Some(f), Obj::Connection { nodes, .. }) = (f, &mut out) {
                nodes.retain(|n| matches!(n, Obj::Row(_, row) if activity_matches(row, &f)));
            }
            Out::One(out)
        }
        "issueRepositorySuggestions" => repository_suggestions(env, args)?,
        _ => return Ok(None),
    }))
}

/// Rank the candidate repositories for an issue: words of the repository name found in the
/// issue's title, description and team, and repositories its pull requests came from.
fn repository_suggestions(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    let issue = env.issue_ref(args.get("issueId").and_then(Json::as_str).unwrap_or_default())?.ok_or_else(|| not_found("Issue"))?;
    let team_key = env.team_key(s(&issue, "team_id").unwrap_or_default()).unwrap_or_default().to_lowercase();
    let text = format!("{} {}", s(&issue, "title").unwrap_or(""), s(&issue, "description").unwrap_or("")).to_lowercase();
    let linked: Vec<String> = env.db(|c| {
        c.prepare("SELECT url FROM attachments WHERE issue_id = ?1 AND kind IN ('pull_request', 'commit')")?
            .query_map([s(&issue, "id").unwrap_or_default()], |r| r.get::<_, String>(0))?
            .collect()
    })?;
    let mut out: Vec<(f64, Json)> = vec![];
    for cand in args.get("candidateRepositories").and_then(Json::as_array).into_iter().flatten() {
        let full = cand["repositoryFullName"].as_str().unwrap_or_default();
        let host = cand["hostname"].as_str().unwrap_or("github.com");
        let lower = full.to_lowercase();
        let name = lower.rsplit('/').next().unwrap_or(&lower).to_string();
        let mut score: f64 = 0.0;
        if linked.iter().any(|u| u.to_lowercase().contains(&lower)) {
            score = 0.95;
        } else {
            let words: Vec<&str> = name.split(['-', '_', '.']).filter(|w| w.len() > 2).collect();
            let hits = words.iter().filter(|w| text.contains(*w)).count();
            if !words.is_empty() {
                score = 0.8 * hits as f64 / words.len() as f64;
            }
            if text.contains(&name) {
                score = score.max(0.85);
            }
            if !team_key.is_empty() && name.contains(&team_key) {
                score = score.max(0.4);
            }
        }
        out.push((score, json!({ "repositoryFullName": full, "hostname": host, "confidence": (score * 100.0).round() / 100.0 })));
    }
    out.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    Ok(Out::One(Obj::Plain(json!({ "suggestions": out.into_iter().filter(|(sc, _)| *sc > 0.0).map(|(_, v)| v).collect::<Vec<_>>() }))))
}

// ---- mutations ----------------------------------------------------------------------------

/// The calling agent: the app user behind this token, installed as an agent.
fn me_agent(env: &Env) -> Result<aa::Agent> {
    env.db(|c| aa::agent(c, &env.caller.user_id))?.ok_or_else(|| forbidden("only an installed agent app (actor=app with app:mentionable or app:assignable) can do this"))
}

/// A session this agent owns.
fn owned_session(env: &Env, id: &str) -> Result<Json> {
    let me = me_agent(env)?;
    let row = env.row(Kind::AgentSession, id)?.ok_or_else(|| not_found("AgentSession"))?;
    if s(&row, "app_user_id") != Some(me.user_id.as_str()) {
        return Err(forbidden("an app can change only its own agent sessions"));
    }
    Ok(row)
}

fn payload(env: &Env, kind: Kind, id: &str) -> Result<Out> {
    let seq = current_seq(env)?;
    let node = env.row(kind, id)?.map(|r| Box::new(kind.wrap(r)));
    Ok(Out::One(Obj::Payload { sync_id: seq, node, entity_id: Some(id.to_string()) }))
}

fn url_list(v: &Json) -> Result<Vec<Json>> {
    let mut out: Vec<Json> = vec![];
    for e in v.as_array().ok_or_else(|| invalid("external URLs must be a list of {label, url}"))? {
        let url = e["url"].as_str().unwrap_or("").trim().to_string();
        let label = e["label"].as_str().unwrap_or("").trim().to_string();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(invalid("external URLs must use http or https"));
        }
        if label.is_empty() {
            return Err(invalid("each external URL needs a label"));
        }
        if out.iter().any(|x| x["url"] == json!(url)) {
            return Err(invalid("external URLs must be unique"));
        }
        out.push(json!({ "label": label, "url": url }));
    }
    Ok(out)
}

/// Apply the external-URL fields of an update input to `current`.
fn apply_urls(input: &Map<String, Json>, current: Vec<Json>, agent_name: &str) -> Result<Option<Vec<Json>>> {
    let replace = input.get("externalUrls").filter(|v| !v.is_null());
    let added = input.get("addedExternalUrls").filter(|v| !v.is_null());
    let removed = input.get("removedExternalUrls").filter(|v| !v.is_null());
    let link = input.get("externalLink");
    if replace.is_some() && (added.is_some() || removed.is_some()) {
        return Err(invalid("externalUrls replaces the list; don't combine it with addedExternalUrls or removedExternalUrls"));
    }
    if replace.is_none() && added.is_none() && removed.is_none() && link.is_none() {
        return Ok(None);
    }
    let mut list = match replace {
        Some(v) => url_list(v)?,
        None => current,
    };
    if let Some(r) = removed {
        let gone: Vec<&str> = r.as_array().into_iter().flatten().filter_map(Json::as_str).collect();
        if added.is_some_and(|a| a.as_array().into_iter().flatten().any(|x| gone.contains(&x["url"].as_str().unwrap_or("")))) {
            return Err(invalid("a URL cannot be added and removed in the same request"));
        }
        list.retain(|l| !gone.contains(&l["url"].as_str().unwrap_or("")));
    }
    if let Some(a) = added {
        for l in url_list(a)? {
            match list.iter_mut().find(|x| x["url"] == l["url"]) {
                Some(x) => x["label"] = l["label"].clone(),
                None => list.push(l),
            }
        }
    }
    if let Some(Json::String(u)) = link
        && !list.iter().any(|x| x["url"] == json!(u))
    {
        list.extend(url_list(&json!([{ "label": agent_name, "url": u }]))?);
    }
    Ok(Some(list))
}

fn session_update(env: &Env, args: &Map<String, Json>, urls_only: bool) -> Result<Out> {
    need_write(env, None)?;
    let id = id_arg(args)?.to_string();
    let row = owned_session(env, &id)?;
    let me = me_agent(env)?;
    let input = input(args)?;
    let now = crate::time::format_ts(env.store.now_ms());
    let mut sets: Vec<(&str, Json)> = vec![];
    if !urls_only {
        if let Some(v) = input.get("summary") {
            match v {
                Json::Null => sets.push(("summary", Json::Null)),
                Json::String(t) => {
                    let t = t.trim();
                    if t.is_empty() || t.chars().count() > 255 || t.contains('\n') || t.contains('\0') {
                        return Err(invalid("summary must be 1 to 255 characters on one line"));
                    }
                    sets.push(("summary", json!(t)));
                }
                _ => return Err(invalid("summary must be a string")),
            }
        }
        if let Some(v) = input.get("plan") {
            sets.push(("plan", aa::normalize_plan(v, &now).map_err(invalid)?.unwrap_or(Json::Null)));
        }
    }
    if let Some(list) = apply_urls(input, links(&row), &me.name)? {
        sets.push(("external_links", json!(list)));
    }
    if sets.is_empty() {
        return payload(env, Kind::AgentSession, &id);
    }
    env.store
        .write_internal(&env.caller.user_id, |tx, ctx| {
            for (col, v) in &sets {
                let val = if v.is_null() { None } else { Some(match v { Json::String(s) if *col == "summary" => s.clone(), other => other.to_string() }) };
                tx.execute(&format!("UPDATE agent_sessions SET {col} = ?2, updated_at = ?3 WHERE id = ?1"), params![id, val, ctx.ts])?;
            }
            record(tx, ctx, &aa::AGENT_SESSIONS, &id, None)
        })
        .map_err(internal)?;
    payload(env, Kind::AgentSession, &id)
}

fn activity_create(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, Some("comments:create"))?;
    let input = input(args)?;
    let sid = input.get("agentSessionId").and_then(Json::as_str).ok_or_else(|| invalid("`agentSessionId` is required"))?.to_string();
    let session = owned_session(env, &sid)?;
    if session["dismissed_at"].is_string() {
        return Err(invalid("this session was dismissed"));
    }
    // A session that went stale from silence revives with the agent's next activity; one
    // ended because the agent can no longer work on it does not.
    if session["status"] == "stale" && session["ended_at"].is_string() {
        return Err(invalid("this session ended: the agent can no longer work on its issue"));
    }
    let content = input.get("content").and_then(Json::as_object).ok_or_else(|| invalid("`content` is required"))?;
    let kind = content.get("type").and_then(Json::as_str).unwrap_or_default().to_string();
    if kind == "prompt" {
        return Err(invalid("prompts come from people; publish thought, action, elicitation, response or error"));
    }
    if !aa::ACTIVITY_TYPES.contains(&kind.as_str()) {
        return Err(invalid("content.type must be thought, action, elicitation, response or error"));
    }
    let text = |k: &str| content.get(k).and_then(Json::as_str).map(str::to_string);
    let body = text("body");
    if kind != "action" && body.as_deref().is_none_or(|b| b.trim().is_empty()) {
        return Err(invalid(format!("a {kind} needs a Markdown body")));
    }
    if kind == "action" && (text("action").is_none_or(|a| a.trim().is_empty()) || text("parameter").is_none()) {
        return Err(invalid("an action needs action and parameter"));
    }
    let ephemeral = input.get("ephemeral").and_then(Json::as_bool).unwrap_or(false);
    if ephemeral && !matches!(kind.as_str(), "thought" | "action") {
        return Err(invalid("only thought and action activities can be ephemeral"));
    }
    let signal = input.get("signal").and_then(Json::as_str).map(str::to_string);
    let meta = input.get("signalMetadata").filter(|v| !v.is_null()).cloned();
    match signal.as_deref() {
        None => {}
        Some("stop") => return Err(invalid("stop is reserved for people's prompts")),
        Some("continue") if kind != "response" => return Err(invalid("continue goes only with a response")),
        Some("auth") if kind != "elicitation" => return Err(invalid("auth goes only with an elicitation")),
        Some("select") if kind != "elicitation" => return Err(invalid("select goes only with an elicitation")),
        Some("auth") => {
            let url = meta.as_ref().and_then(|m| m["url"].as_str()).unwrap_or("");
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return Err(invalid("an auth signal needs signalMetadata.url (http or https)"));
            }
        }
        Some("select") => {
            let options = meta.as_ref().and_then(|m| m["options"].as_array()).cloned().unwrap_or_default();
            if options.is_empty() || options.iter().any(|o| o["value"].as_str().is_none_or(|v| v.trim().is_empty())) {
                return Err(invalid("a select signal needs signalMetadata.options, each with a value"));
            }
        }
        Some("continue") => {}
        Some(other) => return Err(invalid(format!("unknown signal `{other}`"))),
    }
    // A client-chosen id (Linear's `id`, a UUID) makes retrying safe: the same id again is
    // refused before anything is written, so an agent that lost the first answer (Doop's
    // result outbox) neither posts a second thread comment nor a second activity; it reads the
    // activity back with `agentActivity(id)`.
    let chosen = match input.get("id").filter(|v| !v.is_null()) {
        None => None,
        Some(Json::String(raw)) => match uuid::Uuid::parse_str(raw) {
            Ok(u) => Some(u.hyphenated().to_string()),
            Err(_) => return Err(invalid("`id` must be a UUID")),
        },
        Some(_) => return Err(invalid("`id` must be a UUID string")),
    };
    if let Some(id) = &chosen {
        let taken: i64 = env.db(|c| c.query_row("SELECT COUNT(*) FROM agent_activities WHERE id = ?1", [id], |r| r.get(0)))?;
        if taken > 0 {
            return Err(invalid("an agent activity with this id already exists"));
        }
    }
    let me = env.caller.user_id.clone();
    // Answers, questions and failures also go in the session's thread as the app's comment.
    let mut comment_id: Option<String> = None;
    if matches!(kind.as_str(), "response" | "elicitation" | "error")
        && let Some(issue) = s(&session, "issue_id")
    {
        let cid = uuid::Uuid::new_v4().to_string();
        let mut data = Map::new();
        data.insert("issue_id".into(), json!(issue));
        data.insert("body".into(), json!(body.clone().unwrap_or_default()));
        if let Some(root) = s(&session, "comment_id") {
            data.insert("parent_id".into(), json!(root));
        }
        apply(env, &[mutation("comments", &cid, "create", data)])?;
        comment_id = Some(cid);
    }
    let a = NewActivity {
        id: chosen,
        kind: kind.clone(),
        user_id: me.clone(),
        body,
        action: text("action"),
        parameter: text("parameter"),
        result: text("result"),
        reason_code: text("reasonCode"),
        ephemeral,
        signal,
        signal_metadata: meta,
        source_comment_id: None,
        comment_id: comment_id.clone(),
    };
    let first_thread = s(&session, "comment_id").is_none();
    let aid = env
        .store
        .write_internal(&me, |tx, ctx| {
            if first_thread && let Some(c) = &comment_id {
                tx.execute("UPDATE agent_sessions SET comment_id = ?2 WHERE id = ?1", params![sid, c])?;
            }
            aa::add_activity(tx, ctx, &sid, &a)
        })
        .map_err(internal)?;
    payload(env, Kind::AgentActivity, &aid)
}

fn create_on_issue(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let me = me_agent(env)?;
    let input = input(args)?;
    let issue = env.issue_ref(input.get("issueId").and_then(Json::as_str).unwrap_or_default())?.ok_or_else(|| not_found("Issue"))?;
    let team = s(&issue, "team_id").unwrap_or_default().to_string();
    if !env.db(|c| aa::reaches(c, &me, &team))? {
        return Err(forbidden("this agent can't work in the issue's team"));
    }
    let urls = apply_urls(input, vec![], &me.name)?.unwrap_or_default();
    let issue_id = s(&issue, "id").unwrap_or_default().to_string();
    let sid = env
        .store
        .write_internal(&me.user_id, |tx, ctx| aa::start_session(tx, ctx, &me.user_id, &issue_id, None, None, None, "api", "active", &json!(urls)))
        .map_err(internal)?;
    payload(env, Kind::AgentSession, &sid)
}

fn create_on_comment(env: &Env, args: &Map<String, Json>) -> Result<Out> {
    need_write(env, None)?;
    let me = me_agent(env)?;
    let input = input(args)?;
    let cid = input.get("commentId").and_then(Json::as_str).ok_or_else(|| invalid("`commentId` is required"))?.to_string();
    let comment = env.row(Kind::Comment, &cid)?.ok_or_else(|| not_found("Comment"))?;
    if comment["parent_id"].is_string() {
        return Err(invalid("start a session on a root comment, not a reply"));
    }
    let issue_id = s(&comment, "issue_id").ok_or_else(|| invalid("the comment must be on an issue"))?.to_string();
    let team: String = env.db(|c| c.query_row("SELECT team_id FROM issues WHERE id = ?1", [&issue_id], |r| r.get(0)))?;
    if !env.db(|c| aa::reaches(c, &me, &team))? {
        return Err(forbidden("this agent can't work in the issue's team"));
    }
    let taken: i64 = env.db(|c| c.query_row("SELECT COUNT(*) FROM agent_sessions WHERE comment_id = ?1", [&cid], |r| r.get(0)))?;
    if taken > 0 {
        return Err(invalid("that comment already has an agent session"));
    }
    let urls = apply_urls(input, vec![], &me.name)?.unwrap_or_default();
    let creator = s(&comment, "user_id").map(str::to_string);
    let sid = env
        .store
        .write_internal(&me.user_id, |tx, ctx| aa::start_session(tx, ctx, &me.user_id, &issue_id, Some(&cid), Some(&cid), creator.as_deref(), "api", "active", &json!(urls)))
        .map_err(internal)?;
    payload(env, Kind::AgentSession, &sid)
}

pub fn mutation_root(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    Ok(Some(match field {
        "agentActivityCreate" => activity_create(env, args)?,
        "agentSessionUpdate" => session_update(env, args, false)?,
        "agentSessionUpdateExternalUrl" => session_update(env, args, true)?,
        "agentSessionCreateOnIssue" => create_on_issue(env, args)?,
        "agentSessionCreateOnComment" => create_on_comment(env, args)?,
        _ => return Ok(None),
    }))
}
