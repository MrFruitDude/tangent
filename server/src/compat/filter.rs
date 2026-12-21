//! Linear's `filter:` argument evaluated over Tangent rows.
//!
//! Every filter key and comparator that Tangent does not understand is an error, never
//! ignored: a dropped condition would return (and let a script edit) the wrong records.

use super::db::{parse_date_or_duration_at, parse_ts};
use super::model::Kind;
use super::{Env, invalid, unsupported};
use async_graphql::Result;
use serde_json::{Map, Value as Json};
use std::collections::HashMap;

/// Small tables loaded once per list call, so relation filters need no extra queries.
pub struct Cx<'e> {
    pub env: &'e Env,
    pub teams: HashMap<String, Json>,
    pub states: HashMap<String, Json>,
    pub users: HashMap<String, Json>,
    pub labels: HashMap<String, Json>,
}

impl<'e> Cx<'e> {
    pub fn load(env: &'e Env) -> Result<Self> {
        let by_id = |kind: Kind| -> Result<HashMap<String, Json>> {
            Ok(env.all(kind)?.into_iter().filter_map(|r| Some((r.get("id")?.as_str()?.to_string(), r))).collect())
        };
        Ok(Self { env, teams: by_id(Kind::Team)?, states: by_id(Kind::State)?, users: by_id(Kind::User)?, labels: by_id(Kind::Label)? })
    }

    pub(crate) fn lookup(&self, kind: Kind, id: Option<&str>) -> Result<Option<Json>> {
        let Some(id) = id else { return Ok(None) };
        Ok(match kind {
            Kind::Team => self.teams.get(id).cloned(),
            Kind::State => self.states.get(id).cloned(),
            Kind::User => self.users.get(id).cloned(),
            Kind::Label => self.labels.get(id).cloned(),
            other => self.env.row(other, id)?,
        })
    }
}

/// A row's value for one filter key.
pub(crate) enum F {
    Scalar(Val),
    Rel(Kind, Option<Json>),
    Coll(Kind, Vec<Json>),
}

#[derive(Debug)]
pub enum Val {
    Str(Option<String>),
    Num(Option<f64>),
    Date(Option<i64>),
    Bool(Option<bool>),
}

pub(crate) fn s(row: &Json, k: &str) -> Val {
    Val::Str(row.get(k).and_then(Json::as_str).map(str::to_string))
}
pub(crate) fn n(row: &Json, k: &str) -> Val {
    Val::Num(row.get(k).and_then(Json::as_f64))
}
pub(crate) fn d(row: &Json, k: &str) -> Val {
    Val::Date(row.get(k).and_then(Json::as_str).and_then(parse_ts))
}
pub(crate) fn id_of<'a>(row: &'a Json, k: &str) -> Option<&'a str> {
    row.get(k).and_then(Json::as_str)
}

fn field(cx: &Cx, kind: Kind, row: &Json, key: &str) -> Result<Option<F>> {
    use F::*;
    let me = cx.env.caller.user_id.as_str();
    Ok(Some(match (kind, key) {
        (_, "id") => Scalar(s(row, "id")),
        (Kind::Issue, "number") => Scalar(n(row, "number")),
        (Kind::Issue, "priority") => Scalar(n(row, "priority")),
        (Kind::Issue, "estimate") => Scalar(n(row, "estimate")),
        (Kind::Issue, "title") => Scalar(s(row, "title")),
        (Kind::Issue, "description") => Scalar(s(row, "description")),
        (Kind::Issue, "searchableContent") => {
            let text = format!("{} {}", row["title"].as_str().unwrap_or(""), row["description"].as_str().unwrap_or(""));
            Scalar(Val::Str(Some(text)))
        }
        (Kind::Issue | Kind::Comment, "createdAt") => Scalar(d(row, "created_at")),
        (Kind::Issue | Kind::Comment, "updatedAt") => Scalar(d(row, "updated_at")),
        (Kind::Issue, "startedAt") => Scalar(d(row, "started_at")),
        (Kind::Issue, "completedAt") => Scalar(d(row, "completed_at")),
        (Kind::Issue, "canceledAt") => Scalar(d(row, "canceled_at")),
        (Kind::Issue, "archivedAt") => Scalar(d(row, "archived_at")),
        (Kind::Issue, "dueDate") => Scalar(d(row, "due_date")),
        (Kind::Issue, "team") => Rel(Kind::Team, cx.lookup(Kind::Team, id_of(row, "team_id"))?),
        (Kind::Issue, "state") => Rel(Kind::State, cx.lookup(Kind::State, id_of(row, "state_id"))?),
        (Kind::Issue, "assignee") => Rel(Kind::User, cx.lookup(Kind::User, id_of(row, "assignee_id"))?),
        (Kind::Issue, "delegate") => Rel(Kind::User, cx.lookup(Kind::User, id_of(row, "delegate_id"))?),
        (Kind::Issue, "creator") => Rel(Kind::User, cx.lookup(Kind::User, id_of(row, "creator_id"))?),
        (Kind::Issue, "parent") => Rel(Kind::Issue, cx.lookup(Kind::Issue, id_of(row, "parent_id"))?),
        (Kind::Issue, "labels") => {
            let ids = row.get("label_ids").and_then(Json::as_array).cloned().unwrap_or_default();
            Coll(Kind::Label, ids.iter().filter_map(|i| cx.labels.get(i.as_str()?).cloned()).collect())
        }
        (Kind::Team, "key") => Scalar(s(row, "key")),
        (Kind::Team | Kind::State | Kind::User | Kind::Label, "name") => Scalar(s(row, "name")),
        (Kind::Team | Kind::State, "description") => Scalar(Val::Str(None)),
        (Kind::Team | Kind::User, "createdAt") => Scalar(d(row, "created_at")),
        (Kind::State, "type") => Scalar(s(row, "type")),
        (Kind::State, "position") => Scalar(n(row, "position")),
        (Kind::State, "team") => Rel(Kind::Team, cx.lookup(Kind::Team, id_of(row, "team_id"))?),
        (Kind::User, "displayName") => Scalar(s(row, "name")),
        (Kind::User, "email") => Scalar(s(row, "email")),
        (Kind::User, "isMe") => Scalar(Val::Bool(Some(row["id"].as_str() == Some(me)))),
        (Kind::User, "active") => Scalar(Val::Bool(Some(row["active"].as_bool().unwrap_or(true)))),
        (Kind::User, "admin") => Scalar(Val::Bool(Some(row["role"].as_str().is_some_and(crate::access::is_admin_role)))),
        (Kind::User, "app") => Scalar(Val::Bool(Some(false))),
        (Kind::Label, "team") => Rel(Kind::Team, cx.lookup(Kind::Team, id_of(row, "team_id"))?),
        (Kind::Label, "isGroup") => Scalar(Val::Bool(Some(false))),
        (Kind::Label, "parent") => Rel(Kind::Label, None),
        (Kind::Comment, "body") => Scalar(s(row, "body")),
        (Kind::Comment, "issue") => Rel(Kind::Issue, cx.lookup(Kind::Issue, id_of(row, "issue_id"))?),
        (Kind::Comment, "user") => Rel(Kind::User, cx.lookup(Kind::User, id_of(row, "user_id"))?),
        (Kind::Comment, "parent") => Rel(Kind::Comment, cx.lookup(Kind::Comment, id_of(row, "parent_id"))?),
        (Kind::Issue, "project") => Rel(Kind::Project, cx.lookup(Kind::Project, id_of(row, "project_id"))?),
        (Kind::Issue, "cycle") => Rel(Kind::Cycle, cx.lookup(Kind::Cycle, id_of(row, "cycle_id"))?),
        (Kind::Issue, "projectMilestone") => Rel(Kind::Milestone, cx.lookup(Kind::Milestone, id_of(row, "milestone_id"))?),
        (Kind::Issue, "children") => Coll(Kind::Issue, children(cx, Kind::Issue, "parent_id", row)?),
        (Kind::Issue, "comments") => Coll(Kind::Comment, children(cx, Kind::Comment, "issue_id", row)?),
        (Kind::Issue, "attachments") => Coll(Kind::Attachment, children(cx, Kind::Attachment, "issue_id", row)?),
        _ => return super::entities::filter_field(cx, kind, row, key),
    }))
}

/// Rows of `kind` whose `column` points at `row` (an issue's comments, a project's issues, …),
/// as far as the caller may see them.
pub(crate) fn children(cx: &Cx, kind: Kind, column: &str, row: &Json) -> Result<Vec<Json>> {
    let (Some(e), Some(id)) = (kind.entity(), row.get("id").and_then(Json::as_str)) else { return Ok(vec![]) };
    let found = cx.env.db(|c| super::db::rows(c, e, &format!("WHERE {column} = ?1"), [id]))?;
    cx.env.visible(kind, found)
}

/// Does `row` (of `kind`) satisfy Linear filter object `filter`?
pub fn matches(cx: &Cx, kind: Kind, row: &Json, filter: &Json) -> Result<bool> {
    let Some(obj) = filter.as_object() else { return Err(invalid("a filter must be an object")) };
    for (key, value) in obj {
        if value.is_null() {
            continue;
        }
        let ok = match key.as_str() {
            "and" => each(value)?.iter().try_fold(true, |acc, f| Ok::<_, async_graphql::Error>(acc && matches(cx, kind, row, f)?))?,
            "or" => {
                let list = each(value)?;
                list.is_empty() || list.iter().try_fold(false, |acc, f| Ok::<_, async_graphql::Error>(acc || matches(cx, kind, row, f)?))?
            }
            _ => match field(cx, kind, row, key)? {
                Some(F::Scalar(v)) if kind == Kind::Issue && key == "id" => compare_at(&issue_ids(cx, value)?, &v, key, cx.env.store.now_ms())?,
                Some(F::Scalar(v)) => compare_at(value, &v, key, cx.env.store.now_ms())?,
                Some(F::Rel(k, rel)) => relation(cx, k, rel.as_ref(), value)?,
                Some(F::Coll(k, rows)) => collection(cx, k, &rows, value)?,
                None => return Err(unsupported(format!("Tangent cannot filter {} by `{key}` yet", kind.linear_name()))),
            },
        };
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}

fn each(v: &Json) -> Result<&Vec<Json>> {
    v.as_array().ok_or_else(|| invalid("`and` / `or` take a list of filters"))
}

/// Issue id comparators also accept identifiers such as `TNG-12`.
fn issue_ids(cx: &Cx, cmp: &Json) -> Result<Json> {
    let resolve = |v: &Json| -> Result<Json> {
        match v.as_str() {
            Some(r) if super::model::looks_like_identifier(r) => {
                Ok(cx.env.issue_ref(r)?.and_then(|row| row.get("id").cloned()).unwrap_or_else(|| Json::String(r.to_string())))
            }
            _ => Ok(v.clone()),
        }
    };
    let mut out = Map::new();
    for (k, v) in cmp.as_object().ok_or_else(|| invalid("an id comparator must be an object"))? {
        let v = match v {
            Json::Array(a) => Json::Array(a.iter().map(resolve).collect::<Result<_>>()?),
            other => resolve(other)?,
        };
        out.insert(k.clone(), v);
    }
    Ok(Json::Object(out))
}

fn relation(cx: &Cx, kind: Kind, rel: Option<&Json>, filter: &Json) -> Result<bool> {
    let Some(obj) = filter.as_object() else { return Err(invalid("a relation filter must be an object")) };
    let mut rest = Map::new();
    for (k, v) in obj {
        if k == "null" {
            if let Some(want) = v.as_bool()
                && want != rel.is_none()
            {
                return Ok(false);
            }
        } else {
            rest.insert(k.clone(), v.clone());
        }
    }
    if rest.is_empty() {
        return Ok(true);
    }
    match rel {
        Some(r) => matches(cx, kind, r, &Json::Object(rest)),
        None => Ok(false),
    }
}

fn collection(cx: &Cx, kind: Kind, rows: &[Json], filter: &Json) -> Result<bool> {
    let Some(obj) = filter.as_object() else { return Err(invalid("a collection filter must be an object")) };
    let mut element = Map::new();
    for (k, v) in obj {
        if v.is_null() {
            continue;
        }
        let ok = match k.as_str() {
            "some" => any(cx, kind, rows, v)?,
            "every" => rows.iter().try_fold(true, |acc, r| Ok::<_, async_graphql::Error>(acc && matches(cx, kind, r, v)?))?,
            "none" => !any(cx, kind, rows, v)?,
            "length" => compare(v, &Val::Num(Some(rows.len() as f64)), "length")?,
            "null" => v.as_bool() == Some(rows.is_empty()),
            _ => {
                element.insert(k.clone(), v.clone());
                true
            }
        };
        if !ok {
            return Ok(false);
        }
    }
    // Conditions given directly on a collection match when some element satisfies them all.
    Ok(element.is_empty() || any(cx, kind, rows, &Json::Object(element))?)
}

fn any(cx: &Cx, kind: Kind, rows: &[Json], f: &Json) -> Result<bool> {
    for r in rows {
        if matches(cx, kind, r, f)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn as_num(v: &Json) -> Result<f64> {
    v.as_f64().ok_or_else(|| invalid("expected a number in the comparator"))
}

fn as_date(v: &Json, now: i64) -> Result<i64> {
    v.as_str().and_then(|s| parse_date_or_duration_at(s, now)).ok_or_else(|| invalid(format!("expected an ISO 8601 date or duration, got {v}")))
}

fn list(v: &Json) -> Result<&Vec<Json>> {
    v.as_array().ok_or_else(|| invalid("`in` / `nin` take a list"))
}

/// Apply one comparator object (`{ eq: …, gt: … }`) to a value. All operators must hold.
/// Relative dates count from the system clock; filters over records use `compare_at` with the
/// store's clock.
pub fn compare(cmp: &Json, v: &Val, key: &str) -> Result<bool> {
    compare_at(cmp, v, key, super::db::now_ms())
}

/// `compare`, with relative dates (`-P1D`) counted from `now` (epoch milliseconds).
pub fn compare_at(cmp: &Json, v: &Val, key: &str, now: i64) -> Result<bool> {
    let Some(ops) = cmp.as_object() else { return Err(invalid(format!("`{key}` needs a comparator object such as {{ eq: … }}"))) };
    for (op, arg) in ops {
        if arg.is_null() && op != "null" {
            continue;
        }
        let ok = match (op.as_str(), v) {
            ("null", v) => {
                let is_null = matches!(v, Val::Str(None) | Val::Num(None) | Val::Date(None) | Val::Bool(None));
                arg.as_bool() == Some(is_null)
            }
            ("eq", Val::Bool(b)) => *b == arg.as_bool(),
            ("neq", Val::Bool(b)) => *b != arg.as_bool(),
            (_, Val::Bool(_)) => return Err(unsupported(format!("comparator `{op}` is not supported on `{key}`"))),
            ("eq", Val::Str(x)) => x.as_deref() == arg.as_str(),
            ("neq", Val::Str(x)) => x.as_deref() != arg.as_str(),
            ("in" | "nin", Val::Str(x)) => {
                let l = list(arg)?;
                let hit = x.as_deref().is_some_and(|x| l.iter().any(|a| a.as_str() == Some(x)));
                if op == "in" { hit } else { !hit }
            }
            (op, Val::Str(x)) => {
                let Some(needle) = arg.as_str() else { return Err(invalid(format!("`{key}.{op}` takes a string"))) };
                let (hay, nl) = match op {
                    "eqIgnoreCase" | "neqIgnoreCase" | "containsIgnoreCase" | "notContainsIgnoreCase" | "startsWithIgnoreCase" | "containsIgnoreCaseAndAccent" => {
                        (x.as_deref().map(str::to_lowercase), needle.to_lowercase())
                    }
                    _ => (x.clone(), needle.to_string()),
                };
                let Some(hay) = hay else { return Ok(op.starts_with("not") || op == "neqIgnoreCase") };
                match op {
                    "eqIgnoreCase" => hay == nl,
                    "neqIgnoreCase" => hay != nl,
                    "contains" | "containsIgnoreCase" | "containsIgnoreCaseAndAccent" => hay.contains(&nl),
                    "notContains" | "notContainsIgnoreCase" => !hay.contains(&nl),
                    "startsWith" | "startsWithIgnoreCase" => hay.starts_with(&nl),
                    "notStartsWith" => !hay.starts_with(&nl),
                    "endsWith" => hay.ends_with(&nl),
                    "notEndsWith" => !hay.ends_with(&nl),
                    "lt" => hay < nl,
                    "lte" => hay <= nl,
                    "gt" => hay > nl,
                    "gte" => hay >= nl,
                    _ => return Err(unsupported(format!("comparator `{op}` is not supported on `{key}`"))),
                }
            }
            (op, Val::Num(x)) => match op {
                "in" | "nin" => {
                    let l = list(arg)?;
                    let hit = x.is_some_and(|x| l.iter().any(|a| a.as_f64() == Some(x)));
                    if op == "in" { hit } else { !hit }
                }
                "eq" | "neq" | "lt" | "lte" | "gt" | "gte" => {
                    let a = as_num(arg)?;
                    match x {
                        None => op == "neq",
                        Some(x) => ord(op, x.partial_cmp(&a)),
                    }
                }
                _ => return Err(unsupported(format!("comparator `{op}` is not supported on `{key}`"))),
            },
            (op, Val::Date(x)) => match op {
                "in" | "nin" => {
                    let wanted = list(arg)?.iter().map(|a| as_date(a, now)).collect::<Result<Vec<_>>>()?;
                    let hit = x.is_some_and(|x| wanted.contains(&x));
                    if op == "in" { hit } else { !hit }
                }
                "eq" | "neq" | "lt" | "lte" | "gt" | "gte" => {
                    let a = as_date(arg, now)?;
                    match x {
                        None => op == "neq",
                        Some(x) => ord(op, Some(x.cmp(&a))),
                    }
                }
                _ => return Err(unsupported(format!("comparator `{op}` is not supported on `{key}`"))),
            },
        };
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}

fn ord(op: &str, o: Option<std::cmp::Ordering>) -> bool {
    use std::cmp::Ordering::*;
    matches!((op, o), ("eq", Some(Equal)) | ("lt", Some(Less)) | ("gt", Some(Greater)) | ("lte", Some(Less | Equal)) | ("gte", Some(Greater | Equal)))
        || (op == "neq" && o != Some(Equal))
}
