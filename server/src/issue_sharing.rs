//! Sharing single issues with people outside the team (TEAM-17, MEM-15).
//!
//! - `teams.issue_sharing` says who may share the team's issues: `off` (the default), `owners`
//!   (team owners and workspace admins) or `members` (every member of the team who is not a
//!   guest). Only owners and admins change it (teams.rs `OWNER_FIELDS`).
//! - An `issue_shares` row gives one person access to one issue and its whole sub-issue tree.
//!   The person must be someone who cannot see the team: an outsider of a private team, or a
//!   guest who is not in the team. Sharing a sub-issue on its own works too; an issue is shared
//!   with the people of its own shares and of every parent above it.
//! - People an issue is shared with see it, its sub-issues and what hangs off them (comments,
//!   attachments, reactions, subscriptions), and the team's statuses and labels so they can work
//!   on it. They never see the team itself, its project, cycle or milestone (`Access::redact`
//!   drops those from the issue), never create issues in the team and never share it again. They
//!   may change the issue's title, description, status, priority, assignee, estimate, due date
//!   and labels, and comment.
//! - A share is removed by whoever may share in that team, or by the person it was shared with.
//!   Adding or removing a share sends that person the rows they gained or lost
//!   (`resync_person`); the new person gets an inbox notification (`issue_shared`).
//!
//! The scopes live in access.rs: an issue row with shares in its tree is
//! `Scope::Users { base: Teams([team]), users: recipients }` (`Resolver::of_issue`).

use crate::access::{Access, Resolver};
use crate::schema::{self, Entity, Kind::*, ro};
use crate::store::{Ctx, Mutation, MutationError, fail, read_row};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};
use std::collections::{BTreeSet, HashMap};

pub static ISSUE_SHARES: Entity = Entity {
    name: "issue_shares",
    fields: &[schema::req("issue_id", Text), schema::req("user_id", Text), ro("creator_id", Text), ro("created_at", Text)],
};

/// Who may share a team's issues with people outside it.
pub const SHARING_MODES: &[&str] = &["off", "owners", "members"];

/// Issue fields that people an issue is shared with may change.
pub const SHARED_WRITABLE: &[&str] = &["title", "description", "state_id", "priority", "assignee_id", "estimate", "due_date", "label_ids", "sort_order", "priority_sort_order"];

/// Issue fields hidden from people an issue is shared with (they cannot see these places).
pub const SHARED_HIDDEN: &[&str] = &["project_id", "cycle_id", "milestone_id"];

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS issue_shares (
            id TEXT PRIMARY KEY,
            issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
            user_id TEXT NOT NULL REFERENCES users(id),
            creator_id TEXT,
            created_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS issue_shares_issue ON issue_shares(issue_id);
         CREATE UNIQUE INDEX IF NOT EXISTS issue_shares_person ON issue_shares(issue_id, user_id);",
    )
}

/// Whether any issue is shared at all (lets the resolver skip the lookups below). A database
/// opened before sharing existed has no table yet: nothing is shared.
pub fn any(conn: &Connection) -> rusqlite::Result<bool> {
    Ok(conn.query_row("SELECT EXISTS (SELECT 1 FROM issue_shares)", [], |r| r.get(0)).unwrap_or(false))
}

/// Every share, worked out once per lookup batch (`access::Resolver`): who each issue is
/// shared with directly, who reaches each issue through its tree, and who reaches some issue
/// of each team.
#[derive(Default)]
pub struct Shares {
    direct: HashMap<String, Vec<String>>,
    tree: HashMap<String, Vec<String>>,
    teams: HashMap<String, Vec<String>>,
}

impl Shares {
    pub fn load(conn: &Connection) -> rusqlite::Result<Self> {
        let mut s = Shares::default();
        if !any(conn)? {
            return Ok(s);
        }
        let mut stmt = conn.prepare_cached("SELECT issue_id, user_id FROM issue_shares ORDER BY user_id")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (issue, user) = row?;
            s.direct.entry(issue).or_default().push(user);
        }
        let mut stmt = conn.prepare_cached(
            "WITH RECURSIVE tree(id, user_id, depth) AS (SELECT issue_id, user_id, 0 FROM issue_shares \
               UNION SELECT i.id, tree.user_id, tree.depth + 1 FROM issues i JOIN tree ON i.parent_id = tree.id WHERE tree.depth < 64) \
             SELECT DISTINCT tree.id, tree.user_id, i.team_id FROM tree JOIN issues i ON i.id = tree.id ORDER BY tree.user_id",
        )?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))? {
            let (issue, user, team) = row?;
            let t = s.tree.entry(issue).or_default();
            if !t.contains(&user) {
                t.push(user.clone());
            }
            let t = s.teams.entry(team).or_default();
            if !t.contains(&user) {
                t.push(user);
            }
        }
        Ok(s)
    }

    /// The people an issue row (as written) is shared with: its own shares and its parent's tree.
    pub fn for_row(&self, id: &str, parent: Option<&str>) -> Vec<String> {
        let mut out: Vec<String> = self.direct.get(id).cloned().unwrap_or_default();
        for u in parent.and_then(|p| self.tree.get(p)).into_iter().flatten() {
            if !out.contains(u) {
                out.push(u.clone());
            }
        }
        out.sort();
        out
    }

    /// The people a stored issue is shared with (its tree).
    pub fn of_issue(&self, id: &str) -> Vec<String> {
        self.tree.get(id).cloned().unwrap_or_default()
    }

    /// The people some issue of `team` is shared with.
    pub fn of_team(&self, team: &str) -> Vec<String> {
        self.teams.get(team).cloned().unwrap_or_default()
    }
}

/// Team fields the people one of its issues is shared with may read: what names the team and
/// what they need to work on the issue (its estimate scale). The rest is the team's own.
const SHARED_TEAM_FIELDS: &[&str] = &[
    "id", "key", "name", "color", "icon", "description", "previous_keys", "private", "retired_at", "deleted_at", "issue_seq",
    "estimates_enabled", "estimate_scale", "estimate_extended", "estimate_allow_zero", "estimate_blank_as_one", "triage_enabled",
];

/// A row as someone who reaches it only through a share reads it: an issue without its
/// project, cycle and milestone; its team with only `SHARED_TEAM_FIELDS` and `shared_only`.
pub fn trim_shared(entity: &str, mut row: Json) -> Json {
    let Some(obj) = row.as_object_mut() else { return row };
    if entity == "issues" {
        for k in SHARED_HIDDEN {
            obj.insert((*k).into(), Json::Null);
        }
        obj.insert("shared_only".into(), Json::Bool(true));
    } else {
        obj.retain(|k, _| SHARED_TEAM_FIELDS.contains(&k.as_str()));
        obj.insert("shared_only".into(), Json::Bool(true));
    }
    row
}

/// The people `issue` is shared with: its own shares and those of every parent above it.
pub fn recipients(conn: &Connection, issue: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "WITH RECURSIVE up(id, depth) AS (SELECT ?1, 0 UNION SELECT i.parent_id, up.depth + 1 FROM issues i JOIN up ON i.id = up.id WHERE i.parent_id IS NOT NULL AND up.depth < 64) \
         SELECT DISTINCT s.user_id FROM issue_shares s WHERE s.issue_id IN (SELECT id FROM up) ORDER BY s.user_id",
    )?;
    stmt.query_map([issue], |r| r.get(0))?.collect()
}

/// `issue` and every issue below it.
pub fn subtree(conn: &Connection, issue: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "WITH RECURSIVE down(id, depth) AS (SELECT ?1, 0 UNION SELECT i.id, down.depth + 1 FROM issues i JOIN down ON i.parent_id = down.id WHERE down.depth < 64) \
         SELECT id FROM down",
    )?;
    stmt.query_map([issue], |r| r.get(0))?.collect()
}

/// A team's `issue_sharing` (`off` when the team is unknown).
pub fn mode(conn: &Connection, team: &str) -> rusqlite::Result<String> {
    Ok(conn.query_row("SELECT COALESCE(issue_sharing, 'off') FROM teams WHERE id = ?1", [team], |r| r.get(0)).optional()?.unwrap_or_else(|| "off".into()))
}

/// Why `actor` may not share issues of `team`, if they may not.
pub fn share_refusal(conn: &Connection, team: &str, actor: &str) -> rusqlite::Result<Option<&'static str>> {
    if actor.is_empty() {
        return Ok(None);
    }
    let role = crate::auth::role_of(conn, actor)?;
    if role.as_deref().is_none_or(|r| r == "guest") {
        return Ok(Some("guests cannot share issues"));
    }
    if !Access::for_user(conn, actor)?.sees_team(team) {
        return Ok(Some("only people who can see the team share its issues"));
    }
    Ok(match mode(conn, team)?.as_str() {
        "members" if crate::access::is_team_member(conn, team, actor)? || crate::teams::manages(conn, team, actor)? => None,
        "members" => Some("join the team to share its issues"),
        "owners" if crate::teams::manages(conn, team, actor)? => None,
        "owners" => Some("only team owners and admins can share this team's issues"),
        _ => Some("this team does not allow sharing issues with people outside it"),
    })
}

/// Whether `access` reaches `team`'s issue only through a share (they cannot see the team).
pub fn share_only(access: &Access, team: &str) -> bool {
    !access.sees_team(team)
}

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

/// Checks for shares and for issue writes by people an issue is shared with. Runs from
/// `store::apply` before the access check.
pub(crate) fn before_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let db = db(m);
    let actor = ctx.actor_id;
    match (entity.name, m.kind.as_str()) {
        ("teams", "create" | "update") => match data.get("issue_sharing") {
            None => {}
            Some(Json::String(v)) if SHARING_MODES.contains(&v.as_str()) => {}
            Some(_) => return fail(m, "issue_sharing must be off, owners or members"),
        },
        ("issue_shares", "update") => return fail(m, "a share cannot be changed; remove it and share again"),
        ("issue_shares", "create") => {
            let issue = data.get("issue_id").and_then(Json::as_str).unwrap_or_default().to_string();
            let user = data.get("user_id").and_then(Json::as_str).unwrap_or_default().to_string();
            let Some(row) = read_row(tx, &schema::ISSUES, &issue).map_err(&db)? else { return fail(m, format!("issue '{issue}' does not exist")) };
            let team = row["team_id"].as_str().unwrap_or_default().to_string();
            if let Some(why) = share_refusal(tx, &team, actor).map_err(&db)? {
                return fail(m, why);
            }
            if crate::auth::role_of(tx, &user).map_err(&db)?.is_none() {
                return fail(m, "issues are shared with active people of the workspace");
            }
            let person: bool = tx.query_row("SELECT kind = 'person' FROM users WHERE id = ?1", [&user], |r| r.get(0)).optional().map_err(&db)?.unwrap_or(false);
            if !person {
                return fail(m, "issues are shared with people");
            }
            if Access::for_user(tx, &user).map_err(&db)?.sees_team(&team) {
                return fail(m, "that person already sees this team's issues");
            }
            let dup: i64 = tx.query_row("SELECT COUNT(*) FROM issue_shares WHERE issue_id = ?1 AND user_id = ?2", params![issue, user], |r| r.get(0)).map_err(&db)?;
            if dup > 0 {
                return fail(m, "this issue is already shared with that person");
            }
            data.insert("creator_id".into(), if actor.is_empty() { Json::Null } else { json!(actor) });
            data.insert("created_at".into(), json!(ctx.ts));
        }
        ("issue_shares", "delete") => {
            let Some(row) = read_row(tx, &ISSUE_SHARES, &m.id).map_err(&db)? else { return Ok(()) };
            if actor.is_empty() || row["user_id"].as_str() == Some(actor) {
                return Ok(()); // the person it was shared with may hand it back
            }
            let team: Option<String> = tx.query_row("SELECT team_id FROM issues WHERE id = ?1", [row["issue_id"].as_str().unwrap_or_default()], |r| r.get(0)).optional().map_err(&db)?;
            if let Some(why) = share_refusal(tx, team.as_deref().unwrap_or_default(), actor).map_err(&db)? {
                return fail(m, why);
            }
        }
        ("issues", kind) if !actor.is_empty() => {
            // A parent in a team the writer can't see: people who reach it only through a share
            // may view and comment on it, never hang issues under it; anyone else is told it doesn't exist.
            if kind != "delete"
                && let Some(parent) = data.get("parent_id").and_then(Json::as_str)
                && let Some(parent_team) = tx.query_row("SELECT team_id FROM issues WHERE id = ?1", [parent], |r| r.get::<_, String>(0)).optional().map_err(&db)?
            {
                let access = Access::for_user(tx, actor).map_err(&db)?;
                if share_only(&access, &parent_team) {
                    if recipients(tx, parent).map_err(&db)?.iter().any(|u| u == actor) {
                        return fail(m, "people an issue is shared with cannot add sub-issues to it");
                    }
                    return fail(m, "parent issue does not exist");
                }
            }
            let before = read_row(tx, &schema::ISSUES, &m.id).map_err(&db)?;
            let team = before.as_ref().and_then(|b| b["team_id"].as_str()).or_else(|| data.get("team_id").and_then(Json::as_str)).unwrap_or_default().to_string();
            let access = Access::for_user(tx, actor).map_err(&db)?;
            if !share_only(&access, &team) {
                return Ok(());
            }
            // Only for issues they reach through a share; anything else the access check refuses.
            let shared = match &before {
                Some(_) => recipients(tx, &m.id).map_err(&db)?.iter().any(|u| u == actor),
                None => data.get("parent_id").and_then(Json::as_str).is_some_and(|p| recipients(tx, p).is_ok_and(|r| r.iter().any(|u| u == actor))),
            };
            if !shared {
                return Ok(());
            }
            match kind {
                "create" => return fail(m, "people an issue is shared with cannot create issues in its team"),
                "delete" => return fail(m, "people an issue is shared with cannot delete it"),
                _ => {}
            }
            if let Some(k) = data.keys().find(|k| !SHARED_WRITABLE.contains(&k.as_str())) {
                return fail(m, format!("people an issue is shared with cannot change its {}", k.trim_end_matches("_id").replace('_', " ")));
            }
        }
        _ => {}
    }
    Ok(())
}

/// After a write: a new or removed share (or an issue moved under or out of a shared parent)
/// sends the people concerned what they gained or lost, and tells a new person in their inbox.
pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> Result<(), MutationError> {
    let db = db(m);
    match entity.name {
        "issue_shares" => {
            let after = read_row(tx, &ISSUE_SHARES, &m.id).map_err(&db)?;
            let Some(row) = after.as_ref().or(before) else { return Ok(()) };
            let (issue, user) = (row["issue_id"].as_str().unwrap_or_default().to_string(), row["user_id"].as_str().unwrap_or_default().to_string());
            if tx.query_row("SELECT COUNT(*) FROM issues WHERE id = ?1", [&issue], |r| r.get::<_, i64>(0)).map_err(&db)? == 0 {
                return Ok(()); // the issue itself is being deleted
            }
            resync_person(tx, ctx, &user, &issue).map_err(&db)?;
            if after.is_some() && before.is_none() {
                crate::inbox::notify_about(tx, ctx, &user, "issue_shared", &[crate::targets::Target::Issue(issue.clone())], None, json!({}), m.mutation_id.as_deref()).map_err(&db)?;
            }
        }
        "issues" if m.kind == "update" => {
            let Some(b) = before else { return Ok(()) };
            let after = read_row(tx, &schema::ISSUES, &m.id).map_err(&db)?;
            let (old, new) = (b["parent_id"].as_str(), after.as_ref().and_then(|a| a["parent_id"].as_str()));
            if old == new || !any(tx).map_err(&db)? {
                return Ok(());
            }
            let mut people: BTreeSet<String> = BTreeSet::new();
            for p in [old, new].into_iter().flatten() {
                people.extend(recipients(tx, p).map_err(&db)?);
            }
            for u in people {
                resync_person(tx, ctx, &u, &m.id).map_err(&db)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The rows a share of `issue` concerns: the issue tree, what hangs off each issue, and the
/// statuses and labels of the teams it spans. Parents first.
fn concerned_rows(conn: &Connection, issue: &str) -> rusqlite::Result<Vec<(&'static Entity, String)>> {
    let tree = subtree(conn, issue)?;
    let mut teams: BTreeSet<String> = BTreeSet::new();
    let mut out: Vec<(&'static Entity, String)> = vec![];
    for id in &tree {
        if let Some(t) = conn.query_row("SELECT team_id FROM issues WHERE id = ?1", [id], |r| r.get::<_, String>(0)).optional()? {
            teams.insert(t);
        }
    }
    for t in &teams {
        for (e, sql) in [(&schema::WORKFLOW_STATES, "SELECT id FROM workflow_states WHERE team_id = ?1"), (&schema::LABELS, "SELECT id FROM labels WHERE team_id = ?1")] {
            let ids: Vec<String> = conn.prepare(sql)?.query_map([t], |r| r.get(0))?.collect::<Result<_, _>>()?;
            out.extend(ids.into_iter().map(|id| (e, id)));
        }
    }
    for id in &tree {
        out.push((&schema::ISSUES, id.clone()));
    }
    for id in &tree {
        for (e, sql) in [
            (&ISSUE_SHARES, "SELECT id FROM issue_shares WHERE issue_id = ?1"),
            (&schema::COMMENTS, "SELECT id FROM comments WHERE issue_id = ?1 ORDER BY created_at"),
            (&schema::ATTACHMENTS, "SELECT id FROM attachments WHERE issue_id = ?1"),
            (&schema::ISSUE_SUBSCRIPTIONS, "SELECT id FROM issue_subscriptions WHERE issue_id = ?1"),
            (&schema::REACTIONS, "SELECT id FROM reactions WHERE issue_id = ?1 OR comment_id IN (SELECT id FROM comments WHERE issue_id = ?1)"),
            (&crate::asks::ASKS, "SELECT id FROM asks WHERE issue_id = ?1"),
        ] {
            let ids: Vec<String> = conn.prepare(sql)?.query_map([id], |r| r.get(0))?.collect::<Result<_, _>>()?;
            out.extend(ids.into_iter().map(|id| (e, id)));
        }
    }
    Ok(out)
}

/// Send `user` the rows of `issue`'s tree they now see (upserts) and drop the ones they no
/// longer see (deletes), as ops for them alone.
pub(crate) fn resync_person(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, user: &str, issue: &str) -> rusqlite::Result<()> {
    let access = Access::for_user(tx, user)?;
    let rows = concerned_rows(tx, issue)?;
    let mut r = Resolver::new(tx);
    let mut gained = vec![];
    let mut lost = vec![];
    for (e, id) in rows {
        let Some(row) = read_row(tx, e, &id)? else { continue };
        if access.sees(&r.scope(e.name, &row)?) {
            gained.push((e, id, row));
        } else {
            // This was the last path to the issue. A remaining direct share, inherited
            // share or team membership takes the branch above and keeps the assignment.
            if e.name == "issues" && row["assignee_id"].as_str() == Some(user) {
                tx.execute("UPDATE issues SET assignee_id = NULL, updated_at = ?2 WHERE id = ?1", params![id, ctx.ts])?;
                crate::store::record(tx, ctx, &schema::ISSUES, &id, None)?;
            }
            lost.push((e, id));
        }
    }
    for (e, id, row) in gained {
        crate::store::push_access_op(tx, ctx, e, &id, Some(row), user)?;
    }
    for (e, id) in lost.into_iter().rev() {
        crate::store::push_access_op(tx, ctx, e, &id, None, user)?;
    }
    Ok(())
}
