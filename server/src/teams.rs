//! Team owners and team policy: who may join, add and remove people, who may change the team's
//! configuration, and retiring or deleting a team (MEM-09, MEM-10, MEM-11, TEAM-24, TEAM-25).
//!
//! - `team_members.role` is `member` or `owner`. Owners are the team's delegated admins: with
//!   workspace admins, only they change the team's access settings, make it private, retire it,
//!   delete it and promote or demote owners. Whoever creates a team becomes its first owner.
//!   Guests are never owners.
//! - `teams.join_policy`: `open` (anyone who sees the team may join it) or `invite` (only people
//!   who manage the team, or members when `members_manage` is on, add people).
//! - `teams.members_manage`: ordinary members may add and remove people (never owners).
//! - `teams.owner_only_config` ("Settings"): only owners and admins change the team's settings,
//!   workflow statuses, project statuses, recurring issues, triage rules and shifts.
//! - `teams.label_management`, `template_management`, `view_management` (`members` or
//!   `owners`): who creates, edits and removes the team's labels, its templates, and the views
//!   shared with or pinned to the team (MEM-11). Databases from before these existed carry
//!   `owner_only_config` over to all three once (`migrate`).
//! - `teams.issue_sharing` (issue_sharing.rs): who may share single issues with people outside
//!   the team (TEAM-17, MEM-15).
//! - Deleting a team, making it private and (once teams nest) changing its parent are for its
//!   owners; workspace admins count as owners of every team (MEM-09).
//! - `teams.retired_at`: the team is read-only (no writes into its issues, statuses, labels,
//!   cycles or views) and clients hide it from the sidebar. Retiring needs no open issues.
//!   Clearing it restores the team.
//! - `teams.deleted_at`: the team sits in "Recently deleted": nobody sees its issues, admins and
//!   its owners still see the team row and may restore it (clear `deleted_at`) for
//!   [`TEAM_PURGE_DAYS`] days, after which [`purge`] removes it with its issues. A hard delete of
//!   a team that still has issues is refused until it is in Recently deleted.
//!
//! The server itself (an empty actor) is never limited.

use crate::access::{Access, Resolver, Scope, is_admin_role};
use crate::schema::{self, Entity};
use crate::store::{Ctx, Mutation, MutationError, delete_cascading, fail, read_row};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json, json};

/// Days a deleted team waits in "Recently deleted" before the server removes it for good.
pub const TEAM_PURGE_DAYS: i64 = 30;
pub const MEMBER_ROLES: &[&str] = &["member", "owner"];
pub const JOIN_POLICIES: &[&str] = &["open", "invite"];

/// Team fields only owners and admins change, whatever `owner_only_config` says.
const OWNER_FIELDS: &[&str] = &[
    "private", "join_policy", "members_manage", "owner_only_config", "retired_at", "deleted_at", "automation_management", "skill_management",
    "label_management", "template_management", "view_management", "issue_sharing",
    // Sub-teams (subteams.rs): re-parenting and who finds a sub-team (MEM-09, TEAM-22).
    "parent_team_id", "subteam_access",
];

/// The per-area permissions (MEM-11) and what each refusal names.
pub const AREA_SETTINGS: &[(&str, &str)] = &[("label_management", "labels"), ("template_management", "templates"), ("view_management", "pinned and shared views")];

/// Creates the tables of team-related features and carries older settings over, once.
pub(crate) fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    crate::issue_sharing::migrate(conn)?;
    // Before per-area permissions, owner-only configuration also covered labels, templates and
    // shared views: keep those with owners.
    if crate::store::first_run_of(conn, "team_area_permissions_from_owner_only")? {
        conn.execute(
            "UPDATE teams SET label_management = 'owners', template_management = 'owners', view_management = 'owners' WHERE owner_only_config = 1",
            [],
        )?;
    }
    Ok(())
}

/// `teams.member_count` follows every membership write, whichever path made it (run once the
/// `team_members` table exists, `auth::migrate`).
pub(crate) fn migrate_member_count(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS team_members_count_in AFTER INSERT ON team_members \
           BEGIN UPDATE teams SET member_count = (SELECT COUNT(*) FROM team_members WHERE team_id = NEW.team_id) WHERE id = NEW.team_id; END;
         CREATE TRIGGER IF NOT EXISTS team_members_count_out AFTER DELETE ON team_members \
           BEGIN UPDATE teams SET member_count = (SELECT COUNT(*) FROM team_members WHERE team_id = OLD.team_id) WHERE id = OLD.team_id; END;
         UPDATE teams SET member_count = (SELECT COUNT(*) FROM team_members m WHERE m.team_id = teams.id) \
           WHERE member_count != (SELECT COUNT(*) FROM team_members m WHERE m.team_id = teams.id);",
    )?;
    Ok(())
}

/// Which owner-only setting governs a write to `entity` (`None`: not team configuration).
fn config_area(entity: &str, shared_view: bool) -> Option<&'static str> {
    match entity {
        "workflow_states" | "project_statuses" | "recurring_issues" | "rules" | "triage_shifts" | "release_status_rules" => Some("owner_only_config"),
        "labels" | "project_labels" => Some("label_management"),
        "templates" | "project_templates" | "document_templates" => Some("template_management"),
        "views" if shared_view => Some("view_management"),
        _ => None,
    }
}

/// Whether `area` of `team` is kept with owners.
fn area_owner_only(conn: &Connection, team: &str, area: &str) -> rusqlite::Result<bool> {
    let sql = match area {
        "owner_only_config" => "SELECT owner_only_config = 1 FROM teams WHERE id = ?1",
        "label_management" => "SELECT COALESCE(label_management, 'members') = 'owners' FROM teams WHERE id = ?1",
        "template_management" => "SELECT COALESCE(template_management, 'members') = 'owners' FROM teams WHERE id = ?1",
        _ => "SELECT COALESCE(view_management, 'members') = 'owners' FROM teams WHERE id = ?1",
    };
    Ok(conn.query_row(sql, [team], |r| r.get(0)).optional()?.unwrap_or(false))
}

/// Entities whose rows belong to a team's work and freeze while the team is retired or deleted.
const TEAM_WORK: &[&str] = &["issues", "comments", "attachments", "issue_relations", "workflow_states", "labels", "cycles", "views", "templates", "recurring_issues", "project_templates", "document_templates", "rules", "triage_shifts", "project_statuses", "project_labels", "release_status_rules"];

fn db(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

pub fn is_team_owner(conn: &Connection, team: &str, user: &str) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM team_members WHERE team_id = ?1 AND user_id = ?2 AND role = 'owner'", [team, user], |r| r.get(0))?;
    Ok(n > 0)
}

/// The teams `user` owns.
pub fn owned_teams(conn: &Connection, user: &str) -> rusqlite::Result<std::collections::HashSet<String>> {
    conn.prepare_cached("SELECT team_id FROM team_members WHERE user_id = ?1 AND role = 'owner'")?.query_map([user], |r| r.get(0))?.collect()
}

/// Whether `actor` manages `team`: the server, a workspace admin or a team owner.
pub fn manages(conn: &Connection, team: &str, actor: &str) -> rusqlite::Result<bool> {
    if actor.is_empty() {
        return Ok(true);
    }
    let role = crate::auth::role_of(conn, actor)?;
    if role.as_deref().is_some_and(is_admin_role) {
        return Ok(true);
    }
    Ok(role.is_some() && is_team_owner(conn, team, actor)?)
}

struct TeamState {
    join_policy: String,
    members_manage: bool,
    retired: bool,
    deleted: bool,
}

fn team_state(conn: &Connection, team: &str) -> rusqlite::Result<Option<TeamState>> {
    conn.query_row(
        "SELECT join_policy, members_manage, retired_at IS NOT NULL, deleted_at IS NOT NULL FROM teams WHERE id = ?1",
        [team],
        |r| Ok(TeamState { join_policy: r.get(0)?, members_manage: r.get(1)?, retired: r.get(2)?, deleted: r.get(3)? }),
    )
    .optional()
}

/// Membership rules (`team_members` create, update, delete), run from `auth::before_write`.
/// `role` is the actor's workspace role (`admin` for the server).
pub(crate) fn check_membership(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, role: Option<&str>) -> Result<(), MutationError> {
    let db = db(m);
    let actor = ctx.actor_id;
    let is_admin = role.is_some_and(is_admin_role);
    match m.kind.as_str() {
        "create" => {
            if data.get("user_id").is_none_or(Json::is_null) {
                data.insert("user_id".into(), Json::String(actor.to_string()));
            }
            let user = data.get("user_id").and_then(Json::as_str).unwrap_or_default().to_string();
            let team = data.get("team_id").and_then(Json::as_str).unwrap_or_default().to_string();
            let Some(state) = team_state(tx, &team).map_err(&db)? else { return fail(m, "team does not exist") };
            let target_role = crate::auth::role_of(tx, &user).map_err(&db)?;
            let member_role = match data.get("role") {
                None | Some(Json::Null) => "member".to_string(),
                Some(Json::String(r)) if MEMBER_ROLES.contains(&r.as_str()) => r.clone(),
                Some(_) => return fail(m, "role must be member or owner"),
            };
            data.insert("role".into(), json!(member_role));
            if !actor.is_empty() {
                if state.deleted {
                    return fail(m, "that team was deleted; restore it first");
                }
                if state.retired {
                    return fail(m, "that team is retired; restore it first");
                }
                let owner = is_admin || is_team_owner(tx, &team, actor).map_err(&db)?;
                if user != actor {
                    let member = crate::access::is_team_member(tx, &team, actor).map_err(&db)?;
                    let may = owner || (state.members_manage && member && role.is_some_and(|r| r != "guest"));
                    if !may {
                        return fail(m, "only admins and team owners can add other people to this team");
                    }
                    if target_role.as_deref() == Some("guest") && !owner {
                        return fail(m, "guests are added to teams by an admin or a team owner");
                    }
                } else {
                    if role == Some("guest") {
                        return fail(m, "guests are added to teams by an admin");
                    }
                    if state.join_policy == "invite" && !owner {
                        return fail(m, "this team is invite-only: ask a team owner to add you");
                    }
                }
                if member_role == "owner" && !owner {
                    return fail(m, "only admins and team owners can make someone a team owner");
                }
            }
            if target_role.is_none() {
                return fail(m, "only active workspace members can join a team");
            }
            if member_role == "owner" && target_role.as_deref() == Some("guest") {
                return fail(m, "guests cannot be team owners");
            }
            let dup: i64 = tx.query_row("SELECT COUNT(*) FROM team_members WHERE team_id = ?1 AND user_id = ?2", [&team, &user], |r| r.get(0)).map_err(&db)?;
            if dup > 0 {
                return fail(m, "already a member of this team");
            }
            data.insert("created_at".into(), Json::String(ctx.ts.clone()));
        }
        "update" => {
            // Only the role changes; a membership never moves to another team or person.
            if data.keys().any(|k| k != "role") {
                return fail(m, "memberships cannot be changed; remove one and add another");
            }
            let Some(row) = read_row(tx, &schema::TEAM_MEMBERS, &m.id).map_err(&db)? else { return Ok(()) };
            let team = row["team_id"].as_str().unwrap_or_default().to_string();
            let user = row["user_id"].as_str().unwrap_or_default().to_string();
            let new_role = match data.get("role") {
                Some(Json::String(r)) if MEMBER_ROLES.contains(&r.as_str()) => r.clone(),
                _ => return fail(m, "role must be member or owner"),
            };
            if !manages(tx, &team, actor).map_err(&db)? {
                return fail(m, "only admins and team owners can change who owns a team");
            }
            if new_role == "owner" && crate::auth::role_of(tx, &user).map_err(&db)?.as_deref() == Some("guest") {
                return fail(m, "guests cannot be team owners");
            }
            if !actor.is_empty() && let Some(state) = team_state(tx, &team).map_err(&db)? && state.deleted {
                return fail(m, "that team was deleted; restore it first");
            }
        }
        "delete" => {
            let Some(row) = read_row(tx, &schema::TEAM_MEMBERS, &m.id).map_err(&db)? else { return Ok(()) };
            let team = row["team_id"].as_str().unwrap_or_default().to_string();
            if row["user_id"].as_str() == Some(actor) || actor.is_empty() {
                return Ok(()); // anyone may leave
            }
            if manages(tx, &team, actor).map_err(&db)? {
                return Ok(());
            }
            let state = team_state(tx, &team).map_err(&db)?;
            let member = crate::access::is_team_member(tx, &team, actor).map_err(&db)?;
            let may = state.is_some_and(|s| s.members_manage) && member && role.is_some_and(|r| r != "guest") && row["role"].as_str() != Some("owner");
            if !may {
                return fail(m, "only admins can remove other people from a team; team owners can too");
            }
        }
        _ => {}
    }
    Ok(())
}

/// Team policy for every other write, run from `store::apply` after `auth::before_write`.
pub(crate) fn before_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let db = db(m);
    let actor = ctx.actor_id;
    match (entity.name, m.kind.as_str()) {
        ("teams", "create") => {
            for k in ["retired_at", "deleted_at"] {
                data.remove(k);
            }
            check_policy_values(m, data)?;
        }
        ("teams", "update") => {
            let Some(before) = read_row(tx, &schema::TEAMS, &m.id).map_err(&db)? else { return Ok(()) };
            check_policy_values(m, data)?;
            if actor.is_empty() {
                return stamp(ctx, m, data, &before);
            }
            let manager = manages(tx, &m.id, actor).map_err(&db)?;
            let deleted = before["deleted_at"].is_string();
            let retired = before["retired_at"].is_string();
            if deleted && data.keys().any(|k| k != "deleted_at") {
                return fail(m, "that team was deleted; restore it first");
            }
            if retired && data.keys().any(|k| k != "retired_at" && k != "deleted_at") {
                return fail(m, "a retired team is read-only; restore it first");
            }
            if let Some(k) = data.keys().find(|k| OWNER_FIELDS.contains(&k.as_str()) && *k != "private")
                && !manager
            {
                return fail(m, format!("only admins and team owners can change {}", describe(k)));
            }
            if before["owner_only_config"].as_bool() == Some(true) && !manager {
                return fail(m, "only admins and team owners can change this team's settings");
            }
            if matches!(data.get("retired_at"), Some(Json::String(_))) && !retired {
                let open = open_issues(tx, &m.id).map_err(&db)?;
                if open > 0 {
                    return fail(m, format!("{open} open issue{} left: close, cancel or move them before retiring the team", if open == 1 { " is" } else { "s are" }));
                }
            }
            stamp(ctx, m, data, &before)?;
        }
        ("teams", "delete") => {
            if actor.is_empty() {
                return Ok(());
            }
            if !manages(tx, &m.id, actor).map_err(&db)? {
                return fail(m, "only admins and team owners can delete a team");
            }
            let deleted: Option<bool> = tx.query_row("SELECT deleted_at IS NOT NULL FROM teams WHERE id = ?1", [&m.id], |r| r.get(0)).optional().map_err(&db)?;
            let issues: i64 = tx.query_row("SELECT COUNT(*) FROM issues WHERE team_id = ?1", [&m.id], |r| r.get(0)).map_err(&db)?;
            if deleted == Some(false) && issues > 0 {
                return fail(m, "a team with issues goes to Recently deleted first (set deleted_at); it can be removed for good from there");
            }
        }
        ("projects", "create" | "update") if !actor.is_empty() => keep_hidden_project_teams(tx, m, actor, data)?,
        (name, _) if !actor.is_empty() && TEAM_WORK.contains(&name) => {
            let teams = touched_teams(tx, m, entity, data).map_err(&db)?;
            for team in &teams {
                let Some(state) = team_state(tx, team).map_err(&db)? else { continue };
                if state.deleted {
                    return fail(m, "that team was deleted; restore it first");
                }
                if state.retired {
                    return fail(m, "that team is retired and read-only; restore it first");
                }
                // Team configuration (MEM-11): settings (statuses, recurring issues, triage
                // rules), labels, templates and shared or pinned views, each its own setting.
                let shared = name == "views" && shared_view(tx, m, data).map_err(&db)?;
                let Some(area) = config_area(name, shared) else { continue };
                if area_owner_only(tx, team, area).map_err(&db)? && !manages(tx, team, actor).map_err(&db)? {
                    let what = match area {
                        "owner_only_config" => "settings, statuses, recurring issues and triage rules",
                        "label_management" => "labels",
                        "template_management" => "templates",
                        _ => "pinned and shared views",
                    };
                    return fail(m, format!("only admins and team owners can change this team's {what}"));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// A project's links to teams the actor cannot see (TEAM-16): clients only ever saw the project
/// without them (`Access::redact`), so a write keeps them as they are. Nobody links a project
/// to a team they cannot see, or moves the lead off a team they cannot see.
pub(crate) fn keep_hidden_project_teams(tx: &Transaction<'_>, m: &Mutation, actor: &str, data: &mut Map<String, Json>) -> Result<(), MutationError> {
    let db = db(m);
    let access = Access::for_user(tx, actor).map_err(&db)?;
    if access.sees_all() {
        return Ok(());
    }
    let before = read_row(tx, &schema::PROJECTS, &m.id).map_err(&db)?;
    let ids = |v: Option<&Json>| -> Vec<String> { v.and_then(Json::as_array).into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect() };
    let old = ids(before.as_ref().map(|b| &b["team_ids"]));
    let hidden: Vec<String> = old.iter().filter(|t| !access.sees_team(t)).cloned().collect();
    if let Some(lead) = before.as_ref().and_then(|b| b["lead_team_id"].as_str())
        && !access.sees_team(lead)
        && data.contains_key("lead_team_id")
    {
        return fail(m, "the project's lead team is one you cannot see, so you cannot change it");
    }
    // Admins see every team's row (TEAM-15), so they may link any team.
    if let Some(Json::String(lead)) = data.get("lead_team_id")
        && !access.sees_team(lead)
        && !access.admin
    {
        return fail(m, "you can only link projects to teams you can see");
    }
    if data.contains_key("team_ids") {
        let mut new = ids(data.get("team_ids"));
        if new.iter().any(|t| !access.sees_team(t) && !access.admin && !old.contains(t)) {
            return fail(m, "you can only link projects to teams you can see");
        }
        for t in hidden {
            if !new.contains(&t) {
                new.push(t);
            }
        }
        data.insert("team_ids".into(), json!(new));
    }
    Ok(())
}

fn describe(field: &str) -> &'static str {
    match field {
        "join_policy" => "who can join the team",
        "members_manage" => "whether members manage membership",
        "owner_only_config" => "who edits the team's settings",
        "automation_management" => "who manages the team's automations",
        "skill_management" => "who manages the team's shared agent skills",
        "label_management" => "who edits the team's labels",
        "template_management" => "who edits the team's templates",
        "view_management" => "who pins and edits the team's views",
        "issue_sharing" => "who shares the team's issues",
        "parent_team_id" => "the team's parent team",
        "subteam_access" => "who finds this sub-team",
        "retired_at" => "whether the team is retired",
        "deleted_at" => "whether the team is deleted",
        _ => "the team's access",
    }
}

fn check_policy_values(m: &Mutation, data: &Map<String, Json>) -> Result<(), MutationError> {
    crate::automations::check_team_rules(m, data)?;
    match data.get("join_policy") {
        None => Ok(()),
        Some(Json::String(p)) if JOIN_POLICIES.contains(&p.as_str()) => Ok(()),
        Some(_) => fail(m, "join_policy must be open or invite"),
    }?;
    for k in ["label_management", "template_management", "view_management"] {
        match data.get(k) {
            None => {}
            Some(Json::String(v)) if v == "members" || v == "owners" => {}
            Some(_) => return fail(m, format!("{k} must be members or owners")),
        }
    }
    for k in ["members_manage", "owner_only_config"] {
        if data.get(k).is_some_and(Json::is_null) {
            return fail(m, format!("field '{k}' cannot be cleared"));
        }
    }
    Ok(())
}

/// Retiring and deleting stamp the server's time; doing it again keeps the first stamp.
fn stamp(ctx: &Ctx<'_>, m: &Mutation, data: &mut Map<String, Json>, before: &Json) -> Result<(), MutationError> {
    for k in ["retired_at", "deleted_at"] {
        match data.get(k) {
            None | Some(Json::Null) => {}
            Some(Json::String(_)) => {
                let at = before[k].as_str().map_or_else(|| ctx.ts.clone(), str::to_string);
                data.insert(k.into(), json!(at));
            }
            Some(_) => return fail(m, format!("{k} must be a timestamp or null")),
        }
    }
    Ok(())
}

/// Whether a view write touches a view shared with its team (before or after the change): the
/// team's pinned views, which owner-only configuration keeps with owners (MEM-11). Personal
/// views stay their owner's.
fn shared_view(tx: &Transaction<'_>, m: &Mutation, data: &Map<String, Json>) -> rusqlite::Result<bool> {
    let before = read_row(tx, &schema::VIEWS, &m.id)?.is_some_and(|v| v["shared"].as_bool() == Some(true));
    let after = m.kind != "delete" && (data.get("shared").and_then(Json::as_bool) == Some(true) || data.get("pinned").and_then(Json::as_bool) == Some(true));
    Ok(before || after)
}

/// Issues of `team` that are neither finished, archived nor in the trash.
pub fn open_issues(conn: &Connection, team: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM issues i JOIN workflow_states s ON s.id = i.state_id \
         WHERE i.team_id = ?1 AND i.archived_at IS NULL AND i.trashed_at IS NULL AND s.type NOT IN ('completed', 'canceled')",
        [team],
        |r| r.get(0),
    )
}

/// The teams a write touches: the row's team before and after the change.
fn touched_teams(tx: &Transaction<'_>, m: &Mutation, entity: &Entity, data: &Map<String, Json>) -> rusqlite::Result<Vec<String>> {
    let before = read_row(tx, entity, &m.id)?;
    let mut after = before.clone().unwrap_or_else(|| Json::Object(Map::new()));
    if m.kind != "delete"
        && let Some(obj) = after.as_object_mut()
    {
        for (k, v) in data {
            obj.insert(k.clone(), v.clone());
        }
    }
    let mut r = Resolver::new(tx);
    let mut out = vec![];
    for row in before.iter().chain(std::iter::once(&after)) {
        let mut scope = r.scope(entity.name, row)?;
        // Shared issues (issue_sharing.rs) keep their team as the base.
        if let Scope::Users { base: Some(base), .. } = scope {
            scope = *base;
        }
        match scope {
            Scope::Teams(ids) | Scope::AllOf(ids) | Scope::Members(ids) => out.extend(ids),
            Scope::TeamRow(id) => out.push(id),
            _ => {}
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// Server tick: teams deleted more than `TEAM_PURGE_DAYS` ago are removed for good, with
/// their issues and everything under them.
pub(crate) fn purge(tx: &Transaction<'_>, ctx: &mut Ctx<'_>) -> rusqlite::Result<()> {
    let cutoff = crate::time::format_ts(ctx.now_ms - TEAM_PURGE_DAYS * crate::time::DAY_MS);
    let ids: Vec<String> = tx.prepare("SELECT id FROM teams WHERE deleted_at IS NOT NULL AND deleted_at <= ?1")?.query_map(params![cutoff], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in ids {
        let automations: Vec<String> = tx.prepare("SELECT id FROM automations WHERE team_id = ?1")?.query_map([&id], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for a in automations {
            crate::automations::forget_server_rows(tx, &a)?;
        }
        delete_cascading(tx, ctx, &schema::TEAMS, &id, None)?;
    }
    Ok(())
}

/// How a team's deletion or restore changes what `user` saw: whether they saw the team's
/// issues before the change (`deleted_now` says which way it went).
pub(crate) fn saw_before_delete_toggle(conn: &Connection, access_now: &Access, team: &str, deleted_now: bool) -> rusqlite::Result<bool> {
    if !deleted_now {
        return Ok(false); // restored: nobody saw its issues while it was deleted
    }
    let Some(user) = access_now.user.as_deref() else { return Ok(true) };
    let private = crate::access::team_is_private(conn, team)?;
    Ok(crate::access::is_team_member(conn, team, user)? || (!private && !access_now.guest))
}
