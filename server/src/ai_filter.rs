//! AI filter (VIEW-38): a plain-language request ("my urgent bugs due next week") turned into a
//! view filter by the workspace's own AI connection (`ai::gateway`, feature `ai_filter`, metered
//! like any call).
//!
//! `POST /api/views/ai-filter {text, team_id?, time_zone?}` → `{filter, dropped, model}`.
//!
//! The model is shown the filter's shape (docs/sync-protocol.md, `views.filters`) and the values
//! the caller may use: statuses, people, labels, projects, cycles and teams they see, with ids.
//! Its answer is never trusted: it must parse as a `ViewFilter` (unknown fields, operators or
//! keys are refused), and every condition is checked against what was offered. A condition
//! naming an id the caller can't see, an operator that doesn't fit the field or a date Tangent
//! can't read is dropped and listed in `dropped`, so the filter applied is always one the person
//! could have built by hand. Nothing is saved: the app applies the filter to the view it is on.

use crate::Store;
use crate::access::Access;
use crate::auth::{error, internal, reply};
use crate::schema;
use crate::viewfilter::{Condition, Field, Op, ViewFilter};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use rusqlite::Connection;
use serde_json::{Map, Value as Json, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Longest request accepted.
pub const MAX_TEXT: usize = 500;
/// Most values of one kind shown to the model.
const MAX_OPTIONS: usize = 200;
const STATUS_TYPES: &[&str] = &["triage", "backlog", "unstarted", "started", "completed", "canceled"];
/// Priority values: 0 none, 1 urgent, 2 high, 3 medium, 4 low.
const PRIORITIES: &[&str] = &["0", "1", "2", "3", "4"];

pub fn router(store: Arc<Store>) -> Router {
    Router::new().route("/api/views/ai-filter", post(ai_filter)).with_state(store)
}

/// The values a filter may name, as the caller sees them.
#[derive(Default)]
struct Options {
    me: String,
    statuses: Vec<(String, String, String, String)>, // id, name, type, team key
    users: Vec<(String, String)>,
    /// Agents that can be named as the delegate (it is always an agent): installed ones, and
    /// people's own that have an issue now.
    agents: Vec<(String, String)>,
    labels: Vec<(String, String)>,
    projects: Vec<(String, String)>,
    cycles: Vec<(String, String)>,
    teams: Vec<(String, String, String)>, // id, key, name
}

impl Options {
    fn ids(&self, field: Field) -> Option<HashSet<&str>> {
        let ids: HashSet<&str> = match field {
            Field::Status => self.statuses.iter().map(|s| s.0.as_str()).collect(),
            Field::Assignee | Field::Creator | Field::Subscriber => self.users.iter().map(|u| u.0.as_str()).collect(),
            Field::Delegate => self.agents.iter().map(|a| a.0.as_str()).collect(),
            Field::Label => self.labels.iter().map(|l| l.0.as_str()).collect(),
            Field::Project => self.projects.iter().map(|p| p.0.as_str()).collect(),
            Field::Cycle => self.cycles.iter().map(|c| c.0.as_str()).collect(),
            Field::Team => self.teams.iter().map(|t| t.0.as_str()).chain([crate::viewfilter::MY_TEAMS]).collect(),
            _ => return None,
        };
        Some(ids)
    }
}

fn options(c: &Connection, user: &str, team: Option<&str>) -> rusqlite::Result<Options> {
    let access = Access::for_user(c, user)?;
    let rows = |entity: &schema::Entity, clause: &str| crate::access::rows_for(c, &access, entity, clause, []);
    let s = |r: &Json, k: &str| r.get(k).and_then(Json::as_str).unwrap_or_default().to_string();
    let mut o = Options { me: user.to_string(), ..Default::default() };
    let teams = rows(&schema::TEAMS, "WHERE deleted_at IS NULL ORDER BY name")?;
    let team_keys: HashMap<String, String> = teams.iter().map(|t| (s(t, "id"), s(t, "key"))).collect();
    o.teams = teams.iter().filter(|t| access.sees_team(&s(t, "id"))).map(|t| (s(t, "id"), s(t, "key"), s(t, "name"))).take(MAX_OPTIONS).collect();
    let seen: HashSet<String> = o.teams.iter().map(|t| t.0.clone()).collect();
    let in_scope = |t: &str| team.map_or(seen.contains(t), |want| want == t);
    for st in rows(&schema::WORKFLOW_STATES, "ORDER BY position")? {
        let t = s(&st, "team_id");
        if in_scope(&t) {
            o.statuses.push((s(&st, "id"), s(&st, "name"), s(&st, "type"), team_keys.get(&t).cloned().unwrap_or_default()));
        }
    }
    o.statuses.truncate(MAX_OPTIONS);
    o.users = rows(&schema::USERS, "WHERE COALESCE(kind, 'person') = 'person' ORDER BY name")?
        .iter()
        .filter(|u| crate::auth::role_of(c, &s(u, "id")).ok().flatten().is_some())
        .map(|u| (s(u, "id"), s(u, "name")))
        .take(MAX_OPTIONS)
        .collect();
    // Agents an issue can be delegated to: installed, active and assignable.
    let mut agents: Vec<(String, String)> = c
        .prepare("SELECT a.actor_user_id, u.name FROM oauth_apps a JOIN app_installs i ON i.client_id = a.client_id JOIN users u ON u.id = a.actor_user_id WHERE u.active = 1 ORDER BY u.name")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    agents.retain(|(id, _)| crate::agent_apps::agent(c, id).ok().flatten().is_some_and(|a| a.assignable));
    agents.dedup();
    if !access.guest {
        let own = "SELECT id, name FROM agent_identities WHERE id IN (SELECT delegate_agent_id FROM issues WHERE delegate_agent_id IS NOT NULL AND trashed_at IS NULL) ORDER BY updated_at DESC";
        agents.extend(c.prepare(own)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<(String, String)>>>()?);
    }
    o.agents = agents.into_iter().take(MAX_OPTIONS).collect();
    o.labels = rows(&schema::LABELS, "ORDER BY name")?
        .iter()
        .filter(|l| l.get("archived_at").is_none_or(Json::is_null))
        .filter(|l| l.get("team_id").and_then(Json::as_str).is_none_or(|t| in_scope(t) || team.is_none()))
        .map(|l| (s(l, "id"), s(l, "name")))
        .take(MAX_OPTIONS)
        .collect();
    o.projects = rows(&schema::PROJECTS, "WHERE deleted_at IS NULL ORDER BY name")?.iter().map(|p| (s(p, "id"), s(p, "name"))).take(MAX_OPTIONS).collect();
    o.cycles = rows(&schema::CYCLES, "ORDER BY starts_at DESC")?
        .iter()
        .filter(|cy| in_scope(&s(cy, "team_id")))
        .map(|cy| {
            let name = cy.get("name").and_then(Json::as_str).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| format!("Cycle {}", cy.get("number").and_then(Json::as_i64).unwrap_or(0)));
            (s(cy, "id"), format!("{name} ({} to {}, {})", s(cy, "starts_at").get(..10).unwrap_or(""), s(cy, "ends_at").get(..10).unwrap_or(""), team_keys.get(&s(cy, "team_id")).cloned().unwrap_or_default()))
        })
        .take(30)
        .collect();
    Ok(o)
}

/// What the model is told: the shape to answer in and the values it may use.
fn system_prompt(o: &Options, today: &str, zone: &str) -> String {
    let clean = |t: &str| crate::agent::neutralize(t).replace('\n', " ");
    let list = |rows: Vec<String>| if rows.is_empty() { "  (none)".to_string() } else { rows.join("\n") };
    let me = o.users.iter().find(|u| u.0 == o.me).map(|u| clean(&u.1)).unwrap_or_default();
    format!(
        "You turn a request for issues into a Tangent view filter. Answer with one JSON object and nothing else:\n\
         {{\"match\": \"all\"|\"any\", \"conditions\": [{{\"field\": …, \"op\": …, \"values\": [...]}}], \"groups\": [nested filters of the same shape]}}\n\
         Fields and operators:\n\
         - status (status ids below), op in | notIn\n\
         - statusType, values triage backlog unstarted started completed canceled, op in | notIn\n\
         - priority, values \"0\" none, \"1\" urgent, \"2\" high, \"3\" medium, \"4\" low, op in | notIn\n\
         - assignee, creator, subscriber (person ids below; null means nobody), op in | notIn | empty | notEmpty\n\
         - delegate (agent ids below: issues are delegated to agents, never to people; null means no delegate), op in | notIn | empty | notEmpty\n\
         - label (label ids), op in | notIn | includesAll | empty | notEmpty\n\
         - project, cycle, team (ids; team may also be \"@myTeams\"), op in | notIn | empty | notEmpty\n\
         - dueDate, createdAt, updatedAt, startedAt, completedAt, canceledAt, op before | after | on | empty | notEmpty, one value: \"today\", \"yesterday\", a day offset such as \"P7D\" (7 days from today), \"-P2W\" (2 weeks ago), or \"YYYY-MM-DD\". \"after\" includes that day.\n\
         - title, op contains, one value\n\
         Today is {today} ({zone}). The person asking is {me} (id {my_id}): use that id for \"me\", \"mine\" or \"my\".\n\
         Use only ids listed here; leave out a condition you can't express with them. Never invent ids.\n\
         Statuses (id, name, type, team):\n{statuses}\n\
         People (id, name):\n{users}\n\
         Agents (id, name):\n{agents}\n\
         Labels (id, name):\n{labels}\n\
         Projects (id, name):\n{projects}\n\
         Cycles (id, name):\n{cycles}\n\
         Teams (id, key, name):\n{teams}",
        my_id = o.me,
        statuses = list(o.statuses.iter().map(|s| format!("  {} | {} | {} | {}", s.0, clean(&s.1), s.2, s.3)).collect()),
        users = list(o.users.iter().map(|u| format!("  {} | {}", u.0, clean(&u.1))).collect()),
        agents = list(o.agents.iter().map(|a| format!("  {} | {}", a.0, clean(&a.1))).collect()),
        labels = list(o.labels.iter().map(|l| format!("  {} | {}", l.0, clean(&l.1))).collect()),
        projects = list(o.projects.iter().map(|p| format!("  {} | {}", p.0, clean(&p.1))).collect()),
        cycles = list(o.cycles.iter().map(|c| format!("  {} | {}", c.0, clean(&c.1))).collect()),
        teams = list(o.teams.iter().map(|t| format!("  {} | {} | {}", t.0, t.1, clean(&t.2))).collect()),
    )
}

/// A date value Tangent's filter reads: `today`, `yesterday`, `[-]P<n>D|W`, `YYYY-MM-DD` or an
/// RFC 3339 instant.
pub fn date_value_ok(v: &str) -> bool {
    if v == "today" || v == "yesterday" {
        return true;
    }
    let body = v.strip_prefix('-').unwrap_or(v);
    if let Some(rest) = body.strip_prefix('P') {
        let (n, unit) = rest.split_at(rest.len().saturating_sub(1));
        return !n.is_empty() && n.len() <= 4 && n.chars().all(|c| c.is_ascii_digit()) && (unit == "D" || unit == "W");
    }
    if v.len() == 10 {
        let p: Vec<&str> = v.split('-').collect();
        return p.len() == 3
            && p.iter().all(|x| x.chars().all(|c| c.is_ascii_digit()))
            && jiff::civil::Date::new(p[0].parse().unwrap_or(0), p[1].parse().unwrap_or(0), p[2].parse().unwrap_or(0)).is_ok();
    }
    v.parse::<jiff::Timestamp>().is_ok()
}

/// What a field's values are, in words: "a project", "a person".
fn noun(f: Field) -> &'static str {
    use Field::*;
    match f {
        Status => "a status",
        Assignee | Creator | Subscriber => "a person",
        Delegate => "an agent",
        Label => "a label",
        Project => "a project",
        Cycle => "a cycle",
        Team => "a team",
        _ => "a value",
    }
}

/// The field's name in words, for reasons.
fn field_words(f: Field) -> String {
    let raw = serde_json::to_value(f).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_uppercase() {
            out.push(' ');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    // "created at" reads as "created date".
    match out.strip_suffix(" at") {
        Some(stem) => format!("{stem} date"),
        None => out,
    }
}

/// Why a condition can't be used, or `None`. Reasons are plain words for the person: they
/// never repeat what the model wrote (raw values or ids).
fn condition_problem(c: &Condition, o: &Options) -> Option<String> {
    use Field::*;
    use Op::*;
    let field = field_words(c.field);
    let one = |ok: &dyn Fn(&str) -> bool| match c.values.as_slice() {
        [Some(v)] if ok(v) => None,
        _ => Some(match c.field {
            Title => "a title search needs one piece of text".to_string(),
            _ => format!("a {field} Tangent can't read"),
        }),
    };
    let op_ok = match c.field {
        Status | StatusType | Priority | Project | Cycle | Team => matches!(c.op, In | NotIn | Empty | NotEmpty),
        Assignee | Creator | Delegate | Subscriber => matches!(c.op, In | NotIn | Empty | NotEmpty),
        Label => matches!(c.op, In | NotIn | IncludesAll | Empty | NotEmpty),
        DueDate | CreatedAt | UpdatedAt | StartedAt | CompletedAt | CanceledAt => matches!(c.op, Before | After | On | Empty | NotEmpty),
        Title => c.op == Contains,
        _ => return Some(format!("filtering by {field} isn't offered here")),
    };
    if !op_ok {
        return Some(format!("{field} can't be filtered that way"));
    }
    if matches!(c.op, Empty | NotEmpty) {
        return (!c.values.is_empty()).then(|| format!("a {field} condition that mixed \"is empty\" with values"));
    }
    if c.values.is_empty() {
        return Some(format!("a {field} condition without a value"));
    }
    match c.field {
        StatusType => c.values.iter().all(|v| v.as_deref().is_some_and(|v| STATUS_TYPES.contains(&v))).then_some(()).map_or(Some("a kind of status that doesn't exist".into()), |_| None),
        Priority => c.values.iter().all(|v| v.as_deref().is_some_and(|v| PRIORITIES.contains(&v))).then_some(()).map_or(Some("a priority that doesn't exist".into()), |_| None),
        DueDate | CreatedAt | UpdatedAt | StartedAt | CompletedAt | CanceledAt => one(&|v| date_value_ok(v)),
        Title => one(&|v| !v.trim().is_empty() && v.chars().count() <= 200),
        f => {
            let ids = o.ids(f).unwrap_or_default();
            // null is "no value" (nobody, no project) for fields an issue may leave empty.
            let nullable = !matches!(f, Status | Team);
            match c.values.iter().find(|v| match v {
                Some(id) => !ids.contains(id.as_str()),
                None => !nullable,
            }) {
                Some(None) => Some(format!("\"no {field}\", which every issue has")),
                Some(Some(_)) => {
                    let n = noun(f);
                    let who = if n == "a person" { "who" } else { "that" };
                    // Agents are their own list: a person named as delegate, or an agent as assignee.
                    let hint = match f {
                        Delegate if o.users.iter().any(|u| c.values.iter().flatten().any(|v| *v == u.0)) => " (issues are delegated to agents, not people)",
                        Assignee | Creator | Subscriber if o.agents.iter().any(|a| c.values.iter().flatten().any(|v| *v == a.0)) => " (agents are delegates, not assignees)",
                        _ => "",
                    };
                    Some(format!("{n} {who} doesn't exist or you can't see{hint}"))
                }
                None => None,
            }
        }
    }
}

/// Keep the conditions that check out (recursively); the rest go to `dropped`.
fn sanitize(f: ViewFilter, o: &Options, dropped: &mut Vec<Json>, depth: usize) -> ViewFilter {
    let mut out = ViewFilter { match_: f.match_, conditions: vec![], groups: vec![], time_zone: None };
    for c in f.conditions {
        match condition_problem(&c, o) {
            None => out.conditions.push(c),
            // Only the field and the reason: what the model wrote (values, ids) isn't shown.
            Some(why) => dropped.push(json!({ "field": field_words(c.field), "reason": why })),
        }
    }
    if depth < 3 {
        for g in f.groups {
            let g = sanitize(g, o, dropped, depth + 1);
            if !g.is_empty() {
                out.groups.push(g);
            }
        }
    } else if !f.groups.is_empty() {
        dropped.push(json!({ "reason": "groups nested more than three deep" }));
    }
    out
}

/// The model's answer as a filter: `{"filter": {...}}` or the filter itself.
fn filter_in(text: &str) -> Result<ViewFilter, String> {
    let v = crate::automations::authoring::json_in(text).ok_or("the model didn't answer with a filter")?;
    let v = match v.get("filter") {
        Some(f) if f.is_object() => f.clone(),
        _ => v,
    };
    ViewFilter::parse(&v)
}

async fn ai_filter(State(store): State<Arc<Store>>, headers: HeaderMap, bytes: Bytes) -> Response {
    let user = match crate::auth::signed_in(&store, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let b: Json = match serde_json::from_slice(&bytes) {
        Ok(v @ Json::Object(_)) => v,
        _ => return error(StatusCode::BAD_REQUEST, "body must be a JSON object"),
    };
    let text = b["text"].as_str().map(str::trim).unwrap_or_default().to_string();
    if text.is_empty() {
        return error(StatusCode::BAD_REQUEST, "describe the issues you want to see");
    }
    if text.chars().count() > MAX_TEXT {
        return error(StatusCode::BAD_REQUEST, format!("keep the request under {MAX_TEXT} characters"));
    }
    let team = b["team_id"].as_str().map(str::to_string);
    let zone = b["time_zone"].as_str().filter(|z| jiff::tz::TimeZone::get(z).is_ok()).unwrap_or("UTC").to_string();
    let opts = match store.with_conn(|c| -> rusqlite::Result<Result<Options, Response>> {
        if let Some(t) = &team {
            let live: bool = c.query_row("SELECT COUNT(*) > 0 FROM teams WHERE id = ?1 AND deleted_at IS NULL", [t], |r| r.get(0))?;
            if !live || !Access::for_user(c, &user)?.sees_team(t) {
                return Ok(Err(error(StatusCode::NOT_FOUND, "no such team")));
            }
        }
        Ok(Ok(options(c, &user, team.as_deref())?))
    }) {
        Ok(Ok(o)) => o,
        Ok(Err(r)) => return r,
        Err(e) => return internal(e),
    };
    let now = store.now_ms();
    let today = jiff::Timestamp::from_millisecond(now)
        .ok()
        .and_then(|t| jiff::tz::TimeZone::get(&zone).ok().map(|tz| t.to_zoned(tz).date().to_string()))
        .unwrap_or_default();
    let run = crate::ai::gateway::Run {
        user_id: user.clone(),
        team_id: team.clone(),
        feature: "ai_filter".into(),
        system: Some(system_prompt(&opts, &today, &zone)),
        prompt: format!("Filter request: {}", crate::agent::neutralize(&text)),
        ..Default::default()
    };
    let outcome = match crate::ai::gateway::start(&store, run).await {
        Ok(o) => o,
        Err(crate::ai::gateway::RunError::Blocked { blocked, .. }) => return error(StatusCode::PAYMENT_REQUIRED, blocked.message_for(Some(&user))),
        Err(crate::ai::gateway::RunError::Unavailable(m)) => return error(StatusCode::SERVICE_UNAVAILABLE, m),
        Err(crate::ai::gateway::RunError::Provider { message, .. }) => return error(StatusCode::BAD_GATEWAY, message),
        Err(e) => return internal(format!("{e:?}")),
    };
    let parsed = match filter_in(&outcome.text) {
        Ok(f) => f,
        Err(why) => return error(StatusCode::UNPROCESSABLE_ENTITY, format!("Couldn't turn that into a filter ({why}). Try saying it differently.")),
    };
    let mut dropped = vec![];
    let mut filter = sanitize(parsed, &opts, &mut dropped, 0);
    if filter.is_empty() {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "Couldn't turn that into a filter with what's in this workspace. Try saying it differently.");
    }
    filter.time_zone = Some(zone);
    let mut body = Map::new();
    body.insert("filter".into(), serde_json::to_value(&filter).unwrap_or(Json::Null));
    body.insert("dropped".into(), Json::Array(dropped));
    body.insert("model".into(), json!(outcome.model));
    body.insert("text".into(), json!(text));
    reply(StatusCode::OK, Json::Object(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_values_follow_the_filter_format() {
        for ok in ["today", "yesterday", "P7D", "-P2W", "2026-12-31", "2026-12-11T10:00:00Z"] {
            assert!(date_value_ok(ok), "{ok}");
        }
        for bad in ["next week", "P", "P7M", "2026-13-01", "", "-Pxd"] {
            assert!(!date_value_ok(bad), "{bad}");
        }
    }
}
