//! Root queries and Relay-style connections (`nodes`, `edges`, `pageInfo`, `first/after/last/before`).

use super::db::{op_times, plain_rows, rows};
use super::filter::{Cx, matches};
use super::model::{Kind, Obj, Out};
use super::{Env, forbidden, invalid, unsupported};
use async_graphql::Result;
use serde_json::{Map, Value as Json, json};

/// Which rows a connection starts from, before `filter:` applies.
pub enum Scope {
    All,
    /// Rows whose column equals the value, e.g. an issue's comments.
    Eq(&'static str, String),
    Ids(Vec<String>),
    /// Issues carrying a label.
    HasLabel(String),
    /// Rows matching a SQL clause over the entity's table, with `?1` bound to the value.
    Sql(&'static str, String),
}

/// Webhook management: the `admin` scope, and a role the workspace permission
/// `manage_integrations` allows (never guests).
pub fn require_admin(env: &Env) -> Result<()> {
    if !env.caller.has("admin") {
        return Err(forbidden("this requires the `admin` scope"));
    }
    if !env.db(|c| crate::members::allowed(c, "manage_integrations", &env.caller.user_id))? {
        return Err(forbidden("your role cannot manage integrations in this workspace"));
    }
    Ok(())
}

pub fn not_found(ty: &str) -> async_graphql::Error {
    invalid(format!("Entity not found: {ty}"))
}

fn load(env: &Env, kind: Kind, scope: &Scope, with_trash: bool) -> Result<Vec<Json>> {
    match scope {
        Scope::All => env.all_in(kind, with_trash),
        Scope::Eq(col, v) => {
            let found = match kind.entity() {
                Some(e) => env.db(|c| rows(c, e, &format!("WHERE {col} = ?1"), [v]))?,
                None => env.db(|c| plain_rows(c, &format!("SELECT * FROM webhooks WHERE {col} = ?1 AND app_client_id IS NULL"), [v]))?,
            };
            env.visible_in(kind, found, with_trash)
        }
        Scope::Ids(ids) => Ok(env.all_in(kind, with_trash)?.into_iter().filter(|r| r["id"].as_str().is_some_and(|i| ids.iter().any(|x| x == i))).collect()),
        Scope::HasLabel(id) => {
            let found = env.db(|c| rows(c, &crate::schema::ISSUES, "WHERE EXISTS (SELECT 1 FROM json_each(issues.label_ids) WHERE json_each.value = ?1)", [id]))?;
            env.visible_in(Kind::Issue, found, with_trash)
        }
        Scope::Sql(clause, v) => match kind.entity() {
            Some(e) => {
                let found = env.db(|c| rows(c, e, clause, [v]))?;
                env.visible_in(kind, found, with_trash)
            }
            None => Ok(vec![]),
        },
    }
}

fn sort_key(env: &Env, kind: Kind, row: &Json, order: &str) -> Result<String> {
    let col = if order == "updatedAt" { "updated_at" } else { "created_at" };
    if let Some(v) = row.get(col).and_then(Json::as_str) {
        return Ok(v.to_string());
    }
    let name = kind.entity().map(|e| e.name).unwrap_or("webhooks");
    let id = row["id"].as_str().unwrap_or_default();
    let (first, last) = env.db(|c| op_times(c, name, id))?;
    Ok((if order == "updatedAt" { last } else { first }).unwrap_or_default())
}

/// A filtered, ordered, paginated connection of `kind`.
pub fn list(env: &Env, kind: Kind, args: &Map<String, Json>, scope: Scope) -> Result<Obj> {
    if args.contains_key("sort") {
        return Err(unsupported("`sort` is not supported by Tangent yet; use `orderBy: createdAt | updatedAt`"));
    }
    let include_archived = args.get("includeArchived").and_then(Json::as_bool).unwrap_or(false);
    let order = args.get("orderBy").and_then(Json::as_str).unwrap_or("createdAt");
    // Trashed issues (and their comments and other rows) are archived too: only
    // `includeArchived: true` lists them.
    let mut rows = load(env, kind, &scope, include_archived)?;
    if !include_archived {
        rows.retain(|r| !kind.is_archived(r));
    }
    if kind == Kind::User {
        // Integration actors (the GitHub connector) are not workspace members.
        rows.retain(|r| r["kind"].as_str() != Some("system"));
    }
    if let Some(f) = args.get("filter") {
        let cx = Cx::load(env)?;
        let mut kept = Vec::with_capacity(rows.len());
        for r in rows {
            if matches(&cx, kind, &r, f)? {
                kept.push(r);
            }
        }
        rows = kept;
    }
    // Newest first. Ties (same millisecond) fall back to the issue number, then the id, so
    // the order and therefore the cursors are stable.
    let mut keyed = rows.into_iter().map(|r| Ok((sort_key(env, kind, &r, order)?, r))).collect::<Result<Vec<_>>>()?;
    keyed.sort_by(|(ka, a), (kb, b)| {
        kb.cmp(ka)
            .then_with(|| b["number"].as_i64().cmp(&a["number"].as_i64()))
            .then_with(|| b["id"].as_str().cmp(&a["id"].as_str()))
    });
    paginate(kind, keyed.into_iter().map(|(_, r)| r).collect(), args)
}

fn paginate(kind: Kind, rows: Vec<Json>, args: &Map<String, Json>) -> Result<Obj> {
    let num = |k: &str| args.get(k).and_then(Json::as_i64);
    let cursor = |k: &str| args.get(k).and_then(Json::as_str);
    let (first, last) = (num("first"), num("last"));
    if first.is_some() && last.is_some() {
        return Err(invalid("pass either `first` or `last`, not both"));
    }
    let size = first.or(last).unwrap_or(50);
    if !(0..=250).contains(&size) {
        return Err(invalid("`first` / `last` must be between 0 and 250"));
    }
    let size = size as usize;
    let ids: Vec<String> = rows.iter().map(|r| r["id"].as_str().unwrap_or_default().to_string()).collect();
    let position = |c: &str| ids.iter().position(|i| i == c).ok_or_else(|| invalid(format!("unknown cursor `{c}`")));
    let start = match cursor("after") {
        Some(c) => position(c)? + 1,
        None => 0,
    };
    let end = match cursor("before") {
        Some(c) => position(c)?,
        None => ids.len(),
    };
    let (s, e) = if start >= end {
        (start.min(ids.len()), start.min(ids.len()))
    } else if last.is_some() {
        (end.saturating_sub(size).max(start), end)
    } else {
        (start, (start + size).min(end))
    };
    let total = rows.len();
    let cursors = ids[s..e].to_vec();
    let page = json!({
        "hasNextPage": e < ids.len(),
        "hasPreviousPage": s > 0,
        "startCursor": cursors.first(),
        "endCursor": cursors.last(),
    });
    let nodes = rows.into_iter().skip(s).take(e - s).map(|r| kind.wrap(r)).collect();
    Ok(Obj::Connection { nodes, cursors, page, total })
}

pub fn by_id(env: &Env, kind: Kind, args: &Map<String, Json>) -> Result<Out> {
    let id = args.get("id").and_then(Json::as_str).ok_or_else(|| invalid("`id` is required"))?;
    let row = match kind {
        Kind::Issue => env.issue_ref(id)?,
        Kind::Team => match env.row(kind, id)? {
            Some(r) => Some(r),
            None => env.all(Kind::Team)?.into_iter().find(|t| t["key"].as_str().is_some_and(|k| k.eq_ignore_ascii_case(id))),
        },
        _ => env.row(kind, id)?,
    };
    row.map(|r| Out::One(kind.wrap(r))).ok_or_else(|| not_found(kind.linear_name()))
}

pub fn root(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    if !env.caller.has("read") {
        return Err(forbidden("this token lacks the `read` scope"));
    }
    Ok(Some(match field {
        "viewer" => match env.row(Kind::User, &env.caller.user_id)? {
            Some(u) => Out::One(Kind::User.wrap(u)),
            None => return Err(not_found("User")),
        },
        "organization" => Out::One(Obj::Organization),
        "teams" => Out::One(list(env, Kind::Team, args, Scope::All)?),
        "team" => by_id(env, Kind::Team, args)?,
        "users" => Out::One(list(env, Kind::User, args, Scope::All)?),
        "user" => by_id(env, Kind::User, args)?,
        "workflowStates" => Out::One(list(env, Kind::State, args, Scope::All)?),
        "workflowState" => by_id(env, Kind::State, args)?,
        "issueLabels" => Out::One(list(env, Kind::Label, args, Scope::All)?),
        "issueLabel" => by_id(env, Kind::Label, args)?,
        "issues" => Out::One(list(env, Kind::Issue, args, Scope::All)?),
        "issue" => by_id(env, Kind::Issue, args)?,
        "comments" => Out::One(list(env, Kind::Comment, args, Scope::All)?),
        "comment" => by_id(env, Kind::Comment, args)?,
        "webhooks" => {
            require_admin(env)?;
            Out::One(list(env, Kind::Webhook, args, Scope::All)?)
        }
        "webhook" => {
            require_admin(env)?;
            by_id(env, Kind::Webhook, args)?
        }
        "issueVcsBranchSearch" => {
            // The issue a git branch was made for: the first `key-number` in the branch name
            // (`ada/tng-12-fix-login`, `TNG-12`, `feature/tng-12`) that names an issue the
            // caller can see; `null` when none does.
            let branch = args.get("branchName").and_then(Json::as_str).unwrap_or_default();
            let mut found = Out::Null;
            for ident in branch_identifiers(branch) {
                let mut a = Map::new();
                a.insert("id".into(), json!(ident));
                if let Ok(out) = by_id(env, Kind::Issue, &a) {
                    found = out;
                    break;
                }
            }
            found
        }
        "searchIssues" => {
            // The term's words, quoted phrases and identifiers (`search.rs`), in titles and
            // descriptions, and comments with `includeComments`. An empty term matches all.
            let term = args.get("term").and_then(Json::as_str).unwrap_or_default().trim();
            let comments = args.get("includeComments").and_then(Json::as_bool) == Some(true);
            let scope = if term.is_empty() {
                Scope::All
            } else {
                let found = env.db(|c| crate::search::find(c, &env.access, term, "", &[], crate::search::Options { comments }))?;
                Scope::Ids(found.into_iter().filter_map(|(row, _)| row["id"].as_str().map(str::to_string)).collect())
            };
            let mut and = vec![];
            if let Some(f) = args.get("filter") {
                and.push(f.clone());
            }
            if let Some(team) = args.get("teamId").and_then(Json::as_str) {
                and.push(json!({ "team": { "id": { "eq": team } } }));
            }
            let mut a = args.clone();
            a.insert("filter".into(), json!({ "and": and }));
            for k in ["term", "teamId", "includeComments", "snippetSize"] {
                a.remove(k);
            }
            Out::One(list(env, Kind::Issue, &a, scope)?)
        }
        // Linear's other two search fields (DIR-220, DIR-237): the term's words in a page's
        // title and text or a project's name and description, as `searchIssues` matches
        // issues; the rest of the arguments (filter, first, after, orderBy) work as on the list.
        "searchDocuments" | "searchProjects" => {
            let (kind, text) = if field == "searchDocuments" { (Kind::Document, ["title", "body"]) } else { (Kind::Project, ["name", "description"]) };
            let term = args.get("term").and_then(Json::as_str).unwrap_or_default().trim().to_lowercase();
            let words: Vec<String> = term.split_whitespace().map(str::to_string).collect();
            let entity = kind.entity().ok_or_else(|| invalid("unknown kind"))?;
            let rows = env.db(|c| super::db::rows(c, entity, "", []))?;
            let ids: Vec<String> = rows
                .iter()
                .filter(|r| {
                    let hay = format!("{} {}", r[text[0]].as_str().unwrap_or(""), r[text[1]].as_str().unwrap_or("")).to_lowercase();
                    words.iter().all(|w| hay.contains(w.as_str()))
                })
                .filter_map(|r| r["id"].as_str().map(str::to_string))
                .collect();
            let mut a = args.clone();
            for k in ["term", "includeComments", "snippetSize", "teamId"] {
                a.remove(k);
            }
            Out::One(list(env, kind, &a, Scope::Ids(ids))?)
        }
        "auditEntries" => super::analytics::audit_entries(env, args)?,
        _ => return super::entities::query(env, args, field),
    }))
}

/// `key-number` pairs in a branch name, upper-cased (`ada/tng-12-fix` gives `TNG-12`).
pub fn branch_identifiers(branch: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in branch.split(['/', '_', '.', ' ']) {
        let pieces: Vec<&str> = part.split('-').collect();
        for w in pieces.windows(2) {
            let (key, num) = (w[0], w[1]);
            if !key.is_empty() && key.len() <= 7 && key.chars().all(|c| c.is_ascii_alphanumeric()) && key.starts_with(|c: char| c.is_ascii_alphabetic()) && !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
                let id = format!("{}-{num}", key.to_ascii_uppercase());
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
    }
    out
}
