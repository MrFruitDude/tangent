//! Tangent rows seen as Linear objects: which Linear field reads which column.

use super::db::{self, op_times, plain_rows, rows};
use super::query::{Scope, list};
use super::{Env, PRIORITY_LABELS, internal};
use crate::schema::{self as ts, Entity};
use crate::store::read_row;
use async_graphql::Result;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value as Json, json};

/// The Tangent record kinds the compatible API exposes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Issue,
    Team,
    User,
    State,
    Label,
    Comment,
    Webhook,
    // The planning and inbox entities (`entities.rs`).
    Project,
    Cycle,
    Milestone,
    Relation,
    View,
    Notification,
    Favorite,
    Attachment,
    ProjectLink,
    ProjectLabel,
    Membership,
    ProjectUpdate,
    Initiative,
    InitiativeUpdate,
    /// A parent link between two initiatives (`initiative_parents`, initiative_tree.rs): Linear's
    /// `InitiativeRelation`, whose `initiative` is the parent and `relatedInitiative` the child.
    InitiativeRelation,
    /// Pages (`documents.rs`): read and edited by apps and agents (`documentUpdate`).
    Document,
    /// Tangent's fixed project statuses, seen as Linear `ProjectStatus` rows (no table).
    ProjectStatus,
    /// Agent sessions and their activities (`agent_apps/`, `agent_api.rs`).
    AgentSession,
    AgentActivity,
    /// Releases (`releases.rs`, `compat/releases.rs`): read-only.
    ReleasePipeline,
    ReleaseStage,
    Release,
    ReleaseNote,
    /// Customers and customer requests (`customers.rs`, `compat/customers.rs`, API-26).
    Customer,
    CustomerNeed,
    CustomerTier,
    CustomerStatus,
}

impl Kind {
    pub fn entity(self) -> Option<&'static Entity> {
        Some(match self {
            Kind::Issue => &ts::ISSUES,
            Kind::Team => &ts::TEAMS,
            Kind::User => &ts::USERS,
            Kind::State => &ts::WORKFLOW_STATES,
            Kind::Label => &ts::LABELS,
            Kind::Comment => &ts::COMMENTS,
            Kind::Project => &ts::PROJECTS,
            Kind::Cycle => &ts::CYCLES,
            Kind::Milestone => &ts::MILESTONES,
            Kind::Relation => &ts::ISSUE_RELATIONS,
            Kind::View => &ts::VIEWS,
            Kind::Notification => &ts::NOTIFICATIONS,
            Kind::Favorite => &ts::FAVORITES,
            Kind::Attachment => &ts::ATTACHMENTS,
            Kind::ProjectLink => &ts::PROJECT_LINKS,
            Kind::ProjectLabel => &ts::PROJECT_LABELS,
            Kind::Membership => &ts::TEAM_MEMBERS,
            Kind::ProjectUpdate => &ts::PROJECT_UPDATES,
            Kind::Initiative => &crate::initiatives::INITIATIVES,
            Kind::InitiativeUpdate => &crate::initiatives::INITIATIVE_UPDATES,
            Kind::InitiativeRelation => &crate::initiative_tree::INITIATIVE_PARENTS,
            Kind::Document => &crate::documents::DOCUMENTS,
            Kind::AgentSession => &crate::agent_apps::AGENT_SESSIONS,
            Kind::AgentActivity => &crate::agent_apps::AGENT_ACTIVITIES,
            Kind::ReleasePipeline => &crate::releases::RELEASE_PIPELINES,
            Kind::ReleaseStage => &crate::releases::RELEASE_STAGES,
            Kind::Release => &crate::releases::RELEASES,
            Kind::ReleaseNote => &crate::releases::RELEASE_NOTES,
            Kind::Customer => &crate::customers::CUSTOMERS,
            Kind::CustomerNeed => &crate::customers::CUSTOMER_REQUESTS,
            Kind::CustomerTier => &crate::customers::CUSTOMER_TIERS,
            Kind::CustomerStatus => &crate::customers::CUSTOMER_STATUSES,
            Kind::Webhook | Kind::ProjectStatus => return None,
        })
    }

    pub fn linear_name(self) -> &'static str {
        match self {
            Kind::Issue => "Issue",
            Kind::Team => "Team",
            Kind::User => "User",
            Kind::State => "WorkflowState",
            Kind::Label => "IssueLabel",
            Kind::Comment => "Comment",
            Kind::Webhook => "Webhook",
            Kind::Project => "Project",
            Kind::Cycle => "Cycle",
            Kind::Milestone => "ProjectMilestone",
            Kind::Relation => "IssueRelation",
            Kind::View => "CustomView",
            Kind::Notification => "IssueNotification",
            Kind::Favorite => "Favorite",
            Kind::Attachment => "Attachment",
            Kind::ProjectLink => "EntityExternalLink",
            Kind::ProjectLabel => "ProjectLabel",
            Kind::Membership => "TeamMembership",
            Kind::ProjectUpdate => "ProjectUpdate",
            Kind::Initiative => "Initiative",
            Kind::InitiativeUpdate => "InitiativeUpdate",
            Kind::InitiativeRelation => "InitiativeRelation",
            Kind::Document => "Document",
            Kind::ProjectStatus => "ProjectStatus",
            Kind::AgentSession => "AgentSession",
            Kind::AgentActivity => "AgentActivity",
            Kind::ReleasePipeline => "ReleasePipeline",
            Kind::ReleaseStage => "ReleaseStage",
            Kind::Release => "Release",
            Kind::ReleaseNote => "ReleaseNote",
            Kind::Customer => "Customer",
            Kind::CustomerNeed => "CustomerNeed",
            Kind::CustomerTier => "CustomerTier",
            Kind::CustomerStatus => "CustomerStatus",
        }
    }

    /// The columns that mark a row archived (Linear's `archivedAt`): such rows are left out of
    /// lists unless `includeArchived: true`. Projects are archived (auto-archived once closed)
    /// or deleted (in Recently deleted, Linear's `trashed`); deleted notifications likewise.
    pub fn archive_columns(self) -> &'static [&'static str] {
        match self {
            Kind::Issue | Kind::Cycle | Kind::Initiative => &["archived_at"],
            Kind::Project => &["archived_at", "deleted_at"],
            Kind::Notification => &["deleted_at"],
            Kind::ReleasePipeline => &["deleted_at"],
            _ => &[],
        }
    }

    /// Whether `row` is archived by `archive_columns`.
    pub fn is_archived(self, row: &Json) -> bool {
        self.archive_columns().iter().any(|c| !row[*c].is_null())
    }

    pub fn wrap(self, row: Json) -> Obj {
        Obj::Row(self, row)
    }
}

/// A value a resolver hands to async-graphql as the parent of the next selection.
pub enum Obj {
    Organization,
    Row(Kind, Json),
    WebhookFailure(Json),
    Connection { nodes: Vec<Obj>, cursors: Vec<String>, page: Json, total: usize },
    Edge(Box<Obj>, String),
    /// `{ success, lastSyncId, <entity> }` mutation results.
    Payload { sync_id: i64, node: Option<Box<Obj>>, entity_id: Option<String> },
    /// An object whose fields are all plain values (PageInfo, IssueSharedAccess, …).
    Plain(Json),
    /// `{ success, lastSyncId, <list> }` results of batch mutations (`notificationMarkReadAll`).
    Batch { sync_id: i64, nodes: Vec<Obj> },
    /// A member of a union, named by its schema type (an agent activity's content).
    Typed(&'static str, Json),
    /// One change in an issue's history (`IssueHistory`, analytics.rs).
    History(Json),
}

/// A resolved field value.
pub enum Out {
    Null,
    Val(Json),
    Enum(&'static str),
    One(Obj),
    Many(Vec<Obj>),
}

pub fn looks_like_identifier(s: &str) -> bool {
    s.split_once('-').is_some_and(|(k, n)| !k.is_empty() && k.len() <= 7 && k.chars().all(|c| c.is_ascii_alphanumeric()) && !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

impl Env {
    pub fn db<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        self.store.with_conn(f).map_err(internal)
    }

    /// Keep the rows of `kind` the caller may see (`access.rs`), and of private rows
    /// (notifications, favorites, unshared views: `store::audience_of`) only the caller's own.
    /// Webhooks are workspace settings, hidden from guests.
    /// Issues in the trash, and rows hanging off them (comments, attachments, relations,
    /// notifications, favorites), are gone until restored: see `visible_in`. Comments on pages
    /// and alerts about pages are left out (no `Document` type yet).
    pub fn visible(&self, kind: Kind, rows: Vec<Json>) -> Result<Vec<Json>> {
        self.visible_in(kind, rows, false)
    }

    /// `visible`, keeping trashed issues and their rows when `with_trash` (Linear's
    /// `includeArchived: true` lists trashed issues too, with `trashed: true`).
    pub fn visible_in(&self, kind: Kind, rows: Vec<Json>, with_trash: bool) -> Result<Vec<Json>> {
        // An app acting as itself reads customers and initiatives only with their scopes (API-09).
        if !super::app_scopes::readable(self, kind) {
            return Ok(vec![]);
        }
        match kind.entity() {
            Some(e) => {
                let me = self.caller.user_id.as_str();
                let rows: Vec<Json> = rows
                    .into_iter()
                    .filter(|r| crate::store::audience_of(e.name, r).is_none_or(|u| u == me))
                    // Comments on Tangent pages, and alerts about pages, have no Linear shape here:
                    // Linear puts them on a `DocumentContent`, which this API does not serve.
                    .filter(|r| !(matches!(kind, Kind::Comment | Kind::Notification) && r["document_id"].is_string()))
                    .collect();
                let rows = if with_trash { rows } else { self.drop_trashed(kind, rows)? };
                self.db(|c| self.access.filter_rows(c, e.name, rows))
            }
            None if kind == Kind::ProjectStatus => Ok(rows),
            None if self.access.guest => Ok(vec![]),
            None => Ok(rows),
        }
    }

    /// Leave out trashed issues and the rows that point at one.
    fn drop_trashed(&self, kind: Kind, mut rows: Vec<Json>) -> Result<Vec<Json>> {
        let columns: &[&str] = match kind {
            Kind::Issue => &["id"],
            // A customer request on a trashed issue drops out of `needs`, `customerNeeds` and
            // `approximateNeedCount`, as in Linear.
            Kind::Comment | Kind::Attachment | Kind::Notification | Kind::Favorite | Kind::CustomerNeed => &["issue_id"],
            Kind::Relation => &["issue_id", "related_issue_id"],
            _ => return Ok(rows),
        };
        if rows.is_empty() {
            return Ok(rows);
        }
        let trashed: std::collections::HashSet<String> = self.db(|c| {
            let mut stmt = c.prepare_cached("SELECT id FROM issues WHERE trashed_at IS NOT NULL")?;
            stmt.query_map([], |r| r.get(0))?.collect()
        })?;
        if !trashed.is_empty() {
            rows.retain(|r| columns.iter().all(|c| r[*c].as_str().is_none_or(|id| !trashed.contains(id))));
        }
        Ok(rows)
    }

    pub fn all(&self, kind: Kind) -> Result<Vec<Json>> {
        self.all_in(kind, false)
    }

    /// `all`, with trashed issues and their rows when `with_trash`.
    pub fn all_in(&self, kind: Kind, with_trash: bool) -> Result<Vec<Json>> {
        let rows = match kind.entity() {
            Some(e) => self.db(|c| rows(c, e, "", []))?,
            None if kind == Kind::ProjectStatus => super::entities::project_statuses(),
            // An installed app's webhook belongs to the app (its settings), not the workspace's list.
            None => self.db(|c| plain_rows(c, "SELECT * FROM webhooks WHERE app_client_id IS NULL", []))?,
        };
        self.visible_in(kind, rows, with_trash)
    }

    pub fn row(&self, kind: Kind, id: &str) -> Result<Option<Json>> {
        let row = match kind.entity() {
            Some(e) => self.db(|c| read_row(c, e, id))?,
            None if kind == Kind::ProjectStatus => super::entities::project_statuses().into_iter().find(|s| s["id"] == id),
            None => self.db(|c| plain_rows(c, "SELECT * FROM webhooks WHERE id = ?1 AND app_client_id IS NULL", [id])).map(|mut v| v.pop())?,
        };
        Ok(self.visible(kind, row.into_iter().collect())?.pop())
    }

    /// An issue by UUID or by identifier such as `TNG-12`. A trashed issue is not found.
    pub fn issue_ref(&self, r: &str) -> Result<Option<Json>> {
        self.issue_ref_in(r, false)
    }

    /// `issue_ref`, finding trashed issues too when `with_trash` (restoring one).
    pub fn issue_ref_in(&self, r: &str, with_trash: bool) -> Result<Option<Json>> {
        if looks_like_identifier(r) {
            let (key, number) = r.split_once('-').unwrap_or_default();
            let number: i64 = number.parse().unwrap_or(-1);
            let key = key.to_uppercase();
            let found = self.db(|c| {
                // A team's former keys keep resolving after it is renamed.
                rows(
                    c,
                    &ts::ISSUES,
                    "WHERE team_id = (SELECT id FROM teams WHERE key = ?1 OR EXISTS (SELECT 1 FROM json_each(teams.previous_keys) WHERE value = ?1) \
                     ORDER BY key = ?1 DESC LIMIT 1) AND number = ?2",
                    rusqlite::params![key, number],
                )
            })?;
            // An issue that moved team keeps answering to its old identifier, as in the reference
            // API; the move records it in `issue_aliases`.
            let found = if found.is_empty() {
                self.db(|c| rows(c, &ts::ISSUES, "WHERE id = (SELECT issue_id FROM issue_aliases WHERE identifier = ?1 LIMIT 1)", [format!("{key}-{number}")]))?
            } else {
                found
            };
            return Ok(self.visible_in(Kind::Issue, found, with_trash)?.pop());
        }
        let row = self.db(|c| read_row(c, &ts::ISSUES, r))?;
        Ok(self.visible_in(Kind::Issue, row.into_iter().collect(), with_trash)?.pop())
    }

    pub fn team_key(&self, team_id: &str) -> Result<String> {
        Ok(self.row(Kind::Team, team_id)?.and_then(|t| t["key"].as_str().map(str::to_string)).unwrap_or_default())
    }

    pub fn identifier(&self, issue: &Json) -> Result<String> {
        Ok(format!("{}-{}", self.team_key(issue["team_id"].as_str().unwrap_or_default())?, issue["number"]))
    }

    pub fn issue_url(&self, issue: &Json) -> Result<String> {
        Ok(format!("{}/issue/{}", self.config.public_url, self.identifier(issue)?))
    }

    pub(crate) fn times(&self, kind: Kind, id: &str) -> Result<(Option<String>, Option<String>)> {
        let name = kind.entity().map(|e| e.name).unwrap_or("webhooks");
        self.db(|c| op_times(c, name, id))
    }

    pub fn org_name(&self) -> Result<String> {
        // The workspace's own name (workspace.rs, TEAM-02).
        let named: Option<String> = self.db(|c| c.query_row("SELECT name FROM workspace WHERE id = 'workspace'", [], |r| r.get(0)).optional())?;
        match named {
            Some(n) => Ok(n),
            None => Ok(self.db(|c| db::meta_get(c, "organization_name"))?.unwrap_or_else(|| "Tangent".into())),
        }
    }

    fn count(&self, sql: &str, p: &str) -> Result<i64> {
        self.db(|c| c.query_row(sql, [p], |r| r.get(0)))
    }
}

fn get(row: &Json, k: &str) -> Json {
    row.get(k).cloned().unwrap_or(Json::Null)
}

fn str_of<'a>(row: &'a Json, k: &str) -> Option<&'a str> {
    row.get(k).and_then(Json::as_str)
}

pub(crate) fn related(env: &Env, kind: Kind, id: Option<&str>) -> Result<Out> {
    Ok(match id {
        Some(id) => env.row(kind, id)?.map(|r| Out::One(kind.wrap(r))).unwrap_or(Out::Null),
        None => Out::Null,
    })
}

pub(crate) fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').chars().take(40).collect::<String>().trim_end_matches('-').to_string()
}

fn initials(name: &str) -> String {
    name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect::<String>().to_uppercase()
}

/// Resolve `field` on `obj`. `Ok(None)` means Tangent has no answer for it (see `resolve.rs`).
pub fn field(env: &Env, args: &Map<String, Json>, obj: &Obj, field: &str) -> Result<Option<Out>> {
    match obj {
        Obj::Organization => organization(env, args, field),
        Obj::Row(Kind::Issue, r) => issue(env, args, r, field),
        Obj::Row(Kind::Team, r) => team(env, args, r, field),
        Obj::Row(Kind::User, r) => user(env, args, r, field),
        Obj::Row(Kind::State, r) => state(env, args, r, field),
        Obj::Row(Kind::Label, r) => label(env, args, r, field),
        Obj::Row(Kind::Comment, r) => comment(env, args, r, field),
        Obj::Row(Kind::Webhook, r) => webhook(env, r, field),
        Obj::Row(kind @ (Kind::AgentSession | Kind::AgentActivity), r) => super::agent_api::field(env, args, *kind, r, field),
        Obj::Row(kind @ (Kind::ReleasePipeline | Kind::ReleaseStage | Kind::Release | Kind::ReleaseNote), r) => super::releases::field(env, args, *kind, r, field),
        Obj::History(v) => super::analytics::history_field(env, v, field),
        Obj::Typed("TriageResponsibility", v) => super::triage_api::field(env, v, field),
        Obj::Row(kind @ (Kind::Customer | Kind::CustomerNeed | Kind::CustomerTier | Kind::CustomerStatus), r) => super::customers::field(env, args, *kind, r, field),
        Obj::Typed(_, v) => Ok(super::agent_api::typed_field(v, field)),
        Obj::Row(kind, r) => super::entities::field(env, args, *kind, r, field),
        Obj::WebhookFailure(r) => Ok(Some(match field {
            "id" | "url" => Out::Val(get(r, field)),
            "createdAt" => Out::Val(get(r, "created_at")),
            "executionId" => Out::Val(get(r, "execution_id")),
            "httpStatus" => Out::Val(get(r, "http_status")),
            "responseOrError" => Out::Val(get(r, "response_or_error")),
            "webhook" => related(env, Kind::Webhook, str_of(r, "webhook_id"))?,
            _ => return Ok(None),
        })),
        Obj::Connection { nodes, cursors, page, total } => Ok(Some(match field {
            "nodes" => Out::Many(nodes.iter().map(Obj::shallow_clone).collect()),
            "edges" => Out::Many(nodes.iter().zip(cursors).map(|(n, c)| Obj::Edge(Box::new(n.shallow_clone()), c.clone())).collect()),
            "pageInfo" => Out::One(Obj::Plain(page.clone())),
            "totalCount" => Out::Val(json!(total)),
            "archivePayload" => Out::One(Obj::Plain(json!({ "archive": "[]", "databaseVersion": 0, "includesDependencies": [], "totalCount": 0 }))),
            _ => return Ok(None),
        })),
        Obj::Edge(node, cursor) => Ok(Some(match field {
            "node" => Out::One(node.shallow_clone()),
            "cursor" => Out::Val(json!(cursor)),
            _ => return Ok(None),
        })),
        Obj::Payload { sync_id, node, entity_id } => Ok(Some(match field {
            "success" => Out::Val(json!(true)),
            "lastSyncId" => Out::Val(json!(*sync_id as f64)),
            "entityId" => Out::Val(json!(entity_id)),
            "updatedRelatedNeeds" => super::customers::updated_related(env, entity_id.as_deref())?,
            _ => node.as_ref().map(|n| Out::One(n.shallow_clone())).unwrap_or(Out::Null),
        })),
        Obj::Batch { sync_id, nodes } => Ok(Some(match field {
            "success" => Out::Val(json!(true)),
            "lastSyncId" => Out::Val(json!(*sync_id as f64)),
            _ => Out::Many(nodes.iter().map(Obj::shallow_clone).collect()),
        })),
        Obj::Plain(v) => Ok(v.get(field).map(|x| match x {
            Json::Array(a) if a.is_empty() => Out::Many(vec![]),
            // A list of objects (such as UploadFile.headers) is a list of nested selections.
            Json::Array(a) if a.iter().all(Json::is_object) => Out::Many(a.iter().cloned().map(Obj::Plain).collect()),
            other => Out::Val(other.clone()),
        })),
    }
}

impl Obj {
    /// Objects are cheap JSON rows; clone for handing to the next selection.
    pub fn shallow_clone(&self) -> Obj {
        match self {
            Obj::Organization => Obj::Organization,
            Obj::Row(k, r) => Obj::Row(*k, r.clone()),
            Obj::WebhookFailure(r) => Obj::WebhookFailure(r.clone()),
            Obj::Connection { nodes, cursors, page, total } => {
                Obj::Connection { nodes: nodes.iter().map(Obj::shallow_clone).collect(), cursors: cursors.clone(), page: page.clone(), total: *total }
            }
            Obj::Edge(n, c) => Obj::Edge(Box::new(n.shallow_clone()), c.clone()),
            Obj::Payload { sync_id, node, entity_id } => {
                Obj::Payload { sync_id: *sync_id, node: node.as_ref().map(|n| Box::new(n.shallow_clone())), entity_id: entity_id.clone() }
            }
            Obj::Plain(v) => Obj::Plain(v.clone()),
            Obj::Batch { sync_id, nodes } => Obj::Batch { sync_id: *sync_id, nodes: nodes.iter().map(Obj::shallow_clone).collect() },
            Obj::Typed(t, v) => Obj::Typed(t, v.clone()),
            Obj::History(v) => Obj::History(v.clone()),
        }
    }
}

fn organization(env: &Env, args: &Map<String, Json>, field: &str) -> Result<Option<Out>> {
    Ok(Some(match field {
        "id" => Out::Val(json!(env.db(db::organization_id)?)),
        "name" => Out::Val(json!(env.org_name()?)),
        "urlKey" => Out::Val(json!(env.db(|c| c.query_row("SELECT url_key FROM workspace WHERE id = 'workspace'", [], |r| r.get::<_, String>(0)).optional())?.unwrap_or(slug(&env.org_name()?)))),
        "logoUrl" => Out::Val(env.db(|c| c.query_row("SELECT logo_url FROM workspace WHERE id = 'workspace'", [], |r| r.get::<_, Option<String>>(0)).optional())?.flatten().map(Json::from).unwrap_or(Json::Null)),
        "fiscalYearStartMonth" => Out::Val(json!(env.db(crate::workspace::fiscal_start)? - 1)),
        "gitBranchFormat" => Out::Val(env.db(crate::git_branch::workspace_format)?.map(Json::from).unwrap_or(Json::Null)),
        "createdAt" | "updatedAt" => Out::Val(env.db(|c| c.query_row("SELECT MIN(created_at) FROM users", [], |r| r.get::<_, Option<String>>(0)))?.map(Json::from).unwrap_or(Json::Null)),
        "userCount" => Out::Val(json!(env.count("SELECT COUNT(*) FROM users WHERE ?1 = ?1", "")?)),
        "createdIssueCount" => Out::Val(json!(env.count("SELECT COALESCE(SUM(issue_seq), 0) FROM teams WHERE ?1 = ?1", "")?)),
        "pullRequestIssueMode" | "slackProjectChannelPrefix" => Out::Val(json!("")),
        "initiativeUpdateRemindersDay" | "projectUpdateRemindersDay" => Out::Enum("Friday"),
        "releaseChannel" => Out::Enum("public"),
        "projectUpdatesReminderFrequency" => Out::Enum("never"),
        "slaDayCount" => Out::Enum("all"),
        "users" => Out::One(list(env, Kind::User, args, Scope::All)?),
        "teams" => Out::One(list(env, Kind::Team, args, Scope::All)?),
        "labels" => Out::One(list(env, Kind::Label, args, Scope::All)?),
        _ => return Ok(None),
    }))
}

fn user(env: &Env, args: &Map<String, Json>, r: &Json, field: &str) -> Result<Option<Out>> {
    let id = str_of(r, "id").unwrap_or_default();
    let name = str_of(r, "name").unwrap_or_default();
    Ok(Some(match field {
        "id" | "createdAt" => Out::Val(get(r, if field == "id" { "id" } else { "created_at" })),
        "name" | "displayName" => Out::Val(json!(name)),
        "email" => Out::Val(json!(str_of(r, "email").unwrap_or(""))),
        "avatarBackgroundColor" => Out::Val(json!(str_of(r, "color").unwrap_or("#8A8F98"))),
        "initials" => Out::Val(json!(initials(name))),
        "updatedAt" => Out::Val(json!(env.times(Kind::User, id)?.1.or_else(|| str_of(r, "created_at").map(str::to_string)))),
        "url" => Out::Val(json!(format!("{}/profiles/{id}", env.config.public_url))),
        "isMe" => Out::Val(json!(id == env.caller.user_id)),
        "active" => Out::Val(json!(r["active"].as_bool().unwrap_or(true))),
        "admin" => Out::Val(json!(r["role"].as_str().is_some_and(crate::access::is_admin_role))),
        "owner" => Out::Val(json!(r["role"].as_str() == Some("owner"))),
        "guest" => Out::Val(json!(r["role"].as_str() == Some("guest"))),
        // Installed agent apps (agent_apps/): their own user, mentionable and delegatable.
        // Any app installed as its own actor (`actor=app`) is an app user, agent or not.
        "app" => Out::Val(json!(
            // The set of app users is read once per request (`RequestCache`), not per row.
            r["kind"].as_str() == Some("system") && (r["agent"].is_object() || env.cache.is_app_user(&env.store, id)?)
        )),
        "supportsAgentSessions" => Out::Val(json!(r["agent"].is_object())),
        "canAccessAnyPublicTeam" => Out::Val(json!(r["role"].as_str() != Some("guest"))),
        "isAssignable" | "isMentionable" => Out::Val(json!(r["active"].as_bool().unwrap_or(true))),
        "createdIssueCount" => Out::Val(json!(env.count("SELECT COUNT(*) FROM issues WHERE creator_id = ?1 AND trashed_at IS NULL", id)?)),
        "inviteHash" => Out::Val(json!("")),
        "assignedIssues" => Out::One(list(env, Kind::Issue, args, Scope::Eq("assignee_id", id.into()))?),
        "createdIssues" => Out::One(list(env, Kind::Issue, args, Scope::Eq("creator_id", id.into()))?),
        "teams" => Out::One(list(env, Kind::Team, args, Scope::Sql("WHERE id IN (SELECT team_id FROM team_members WHERE user_id = ?1)", id.into()))?),
        "teamMemberships" => Out::One(list(env, Kind::Membership, args, Scope::Eq("user_id", id.into()))?),
        _ => return Ok(None),
    }))
}

fn default_state(env: &Env, team_id: &str, types: &str) -> Result<Option<Json>> {
    let sql = format!("WHERE team_id = ?1 AND type IN ({types}) ORDER BY CASE type WHEN 'unstarted' THEN 0 ELSE 1 END, position LIMIT 1");
    env.db(|c| rows(c, &ts::WORKFLOW_STATES, &sql, [team_id])).map(|mut v| v.pop())
}

fn team(env: &Env, args: &Map<String, Json>, r: &Json, field: &str) -> Result<Option<Out>> {
    let id = str_of(r, "id").unwrap_or_default();
    Ok(Some(match field {
        "id" | "name" | "key" | "color" | "icon" | "description" => Out::Val(get(r, field)),
        "displayName" => Out::Val(get(r, "name")),
        "createdAt" => Out::Val(get(r, "created_at")),
        "updatedAt" => Out::Val(json!(env.times(Kind::Team, id)?.1.or_else(|| str_of(r, "created_at").map(str::to_string)))),
        "issueCount" => Out::Val(json!(env.count("SELECT COUNT(*) FROM issues WHERE team_id = ?1 AND archived_at IS NULL AND trashed_at IS NULL", id)?)),
        "timezone" => Out::Val(json!(str_of(r, "timezone").filter(|s| !s.is_empty()).unwrap_or("Etc/UTC"))),
        "triageResponsibility" => super::triage_api::team_field(r),
        "issueEstimationType" => Out::Val(json!(if r["estimates_enabled"].as_bool() == Some(true) { str_of(r, "estimate_scale").unwrap_or("linear") } else { "notUsed" })),
        "issueEstimationExtended" => Out::Val(json!(r["estimate_extended"].as_bool().unwrap_or(false))),
        "issueEstimationAllowZero" => Out::Val(json!(r["estimate_allow_zero"].as_bool().unwrap_or(false))),
        "setIssueSortOrderOnStateChange" => Out::Val(json!("none")),
        "cycleCalenderUrl" | "inviteHash" => Out::Val(json!("")),
        "visibility" => Out::Enum(if r["private"].as_bool() == Some(true) { "private" } else { "public" }),
        "private" => Out::Val(json!(r["private"].as_bool().unwrap_or(false))),
        "cyclesEnabled" => Out::Val(json!(r["cycles_enabled"].as_bool().unwrap_or(false))),
        // Months of 30 days. Auto-archive is always on; auto-close is null while off (lifecycle.rs).
        "autoArchivePeriod" => Out::Val(json!(r["auto_archive_months"].as_i64().unwrap_or(crate::store::lifecycle::DEFAULT_AUTO_ARCHIVE_MONTHS) as f64)),
        "autoClosePeriod" => match r["auto_close_months"].as_i64().unwrap_or(0) {
            0 => Out::Null,
            n => Out::Val(json!(n as f64)),
        },
        "autoCloseStateId" => match r["auto_close_months"].as_i64().unwrap_or(0) {
            0 => Out::Null,
            _ => Out::Val(get(r, "auto_close_state_id")),
        },
        "cycleDuration" => Out::Val(json!(r["cycle_duration_weeks"].as_i64().unwrap_or(2) as f64)),
        "cycleCooldownTime" => Out::Val(json!(r["cycle_cooldown_weeks"].as_i64().unwrap_or(0) as f64)),
        "cycleStartDay" => Out::Val(json!(r["cycle_start_day"].as_i64().unwrap_or(1) as f64)),
        "upcomingCycleCount" => Out::Val(json!(r["upcoming_cycle_count"].as_i64().unwrap_or(2) as f64)),
        "activeCycle" => super::entities::active_cycle(env, id)?,
        "cycles" => Out::One(list(env, Kind::Cycle, args, Scope::Eq("team_id", id.into()))?),
        "projects" => Out::One(list(env, Kind::Project, args, Scope::Sql("WHERE EXISTS (SELECT 1 FROM json_each(projects.team_ids) WHERE value = ?1)", id.into()))?),
        "memberships" => Out::One(list(env, Kind::Membership, args, Scope::Eq("team_id", id.into()))?),
        "defaultIssueState" => {
            let chosen = env.db(|c| crate::store::workflow::default_state(c, id))?;
            match chosen {
                Some(sid) => related(env, Kind::State, Some(sid.as_str()))?,
                None => Out::Null,
            }
        }
        "triageIssueState" => default_state(env, id, "'triage'")?.map(|s| Out::One(Kind::State.wrap(s))).unwrap_or(Out::Null),
        "triageEnabled" => Out::Val(json!(default_state(env, id, "'triage'")?.is_some())),
        "states" => Out::One(list(env, Kind::State, args, Scope::Eq("team_id", id.into()))?),
        "labels" => Out::One(list(env, Kind::Label, args, Scope::Eq("team_id", id.into()))?),
        "issues" => Out::One(list(env, Kind::Issue, args, Scope::Eq("team_id", id.into()))?),
        "members" => Out::One(list(env, Kind::User, args, Scope::Sql("WHERE id IN (SELECT user_id FROM team_members WHERE team_id = ?1)", id.into()))?),
        "webhooks" => {
            super::query::require_admin(env)?;
            Out::One(list(env, Kind::Webhook, args, Scope::Eq("team_id", id.into()))?)
        }
        _ => return Ok(None),
    }))
}

fn state(env: &Env, args: &Map<String, Json>, r: &Json, field: &str) -> Result<Option<Out>> {
    let id = str_of(r, "id").unwrap_or_default();
    Ok(Some(match field {
        "id" | "name" | "type" | "position" => Out::Val(get(r, field)),
        "color" => Out::Val(json!(str_of(r, "color").unwrap_or("#8A8F98"))),
        "createdAt" => Out::Val(json!(env.times(Kind::State, id)?.0)),
        "updatedAt" => Out::Val(json!(env.times(Kind::State, id)?.1)),
        "team" => related(env, Kind::Team, str_of(r, "team_id"))?,
        "issues" => Out::One(list(env, Kind::Issue, args, Scope::Eq("state_id", id.into()))?),
        _ => return Ok(None),
    }))
}

fn label(env: &Env, args: &Map<String, Json>, r: &Json, field: &str) -> Result<Option<Out>> {
    let id = str_of(r, "id").unwrap_or_default();
    Ok(Some(match field {
        "id" | "name" => Out::Val(get(r, field)),
        "color" => Out::Val(json!(str_of(r, "color").unwrap_or("#8A8F98"))),
        "createdAt" => Out::Val(json!(env.times(Kind::Label, id)?.0)),
        "updatedAt" => Out::Val(json!(env.times(Kind::Label, id)?.1)),
        "team" => related(env, Kind::Team, str_of(r, "team_id"))?,
        "issues" => Out::One(list(env, Kind::Issue, args, Scope::HasLabel(id.into()))?),
        "children" => Out::One(list(env, Kind::Label, args, Scope::Eq("parent_id", id.into()))?),
        // Groups, descriptions and archiving (store/labels.rs).
        "description" | "archivedAt" => Out::Val(get(r, if field == "description" { "description" } else { "archived_at" })),
        "isGroup" => Out::Val(json!(r["is_group"].as_bool().unwrap_or(false))),
        "parent" => related(env, Kind::Label, str_of(r, "parent_id"))?,
        _ => return Ok(None),
    }))
}

fn issue(env: &Env, args: &Map<String, Json>, r: &Json, field: &str) -> Result<Option<Out>> {
    let id = str_of(r, "id").unwrap_or_default();
    let priority = r["priority"].as_i64().unwrap_or(0);
    Ok(Some(match field {
        "id" | "title" | "number" | "priority" | "estimate" => Out::Val(get(r, field)),
        "description" => Out::Val(r["description"].as_str().map(|d| json!(env.file_links(d))).unwrap_or(Json::Null)),
        "dueDate" => Out::Val(get(r, "due_date")),
        "sortOrder" | "boardOrder" => Out::Val(get(r, "sort_order")),
        "subIssueSortOrder" => if r["parent_id"].is_string() { Out::Val(get(r, "sort_order")) } else { Out::Null },
        "prioritySortOrder" => Out::Val(r.get("priority_sort_order").filter(|v| v.is_number()).cloned().unwrap_or_else(|| json!(if priority == 0 { 5 } else { priority }))),
        "priorityLabel" => Out::Val(json!(PRIORITY_LABELS.get(priority as usize).copied().unwrap_or("No priority"))),
        "labelIds" => Out::Val(r.get("label_ids").cloned().filter(Json::is_array).unwrap_or_else(|| json!([]))),
        // Identifiers the issue had before it moved team (`lifecycle::before_issue_move`).
        "previousIdentifiers" => Out::Val(match r.get("previous_identifiers") {
            Some(Json::Array(a)) => Json::Array(a.clone()),
            Some(Json::String(s)) => serde_json::from_str::<Json>(s).ok().filter(Json::is_array).unwrap_or_else(|| json!([])),
            _ => json!([]),
        }),
        "createdAt" | "addedToTeamAt" => Out::Val(get(r, "created_at")),
        "updatedAt" => Out::Val(get(r, "updated_at")),
        "startedAt" => Out::Val(get(r, "started_at")),
        "completedAt" => Out::Val(get(r, "completed_at")),
        "canceledAt" => Out::Val(get(r, "canceled_at")),
        // A trashed issue is archived too, as in Linear (`archivedAt` set, `trashed: true`).
        "archivedAt" => Out::Val(r.get("archived_at").filter(|v| v.is_string()).or(r.get("trashed_at")).cloned().unwrap_or(Json::Null)),
        "trashed" => Out::Val(json!(r["trashed_at"].is_string())),
        "identifier" => Out::Val(json!(env.identifier(r)?)),
        "url" => Out::Val(json!(env.issue_url(r)?)),
        // The workspace's branch format when an admin set one (GIT-08, `git_branch.rs`), with
        // the caller's branch username as `{{username}}` (their handle, else their email's local
        // part, else their first name, as in the apps); otherwise the key and title.
        "branchName" => Out::Val(json!(match env.db(crate::git_branch::workspace_format)? {
            Some(format) => {
                let username = env.db(|c| crate::git_branch::username(c, &env.caller.user_id))?;
                crate::git_branch::expand(Some(&format), &env.identifier(r)?, str_of(r, "title").unwrap_or_default(), &username)
            }
            None => format!("{}-{}", env.identifier(r)?.to_lowercase(), slug(str_of(r, "title").unwrap_or_default())).trim_end_matches('-').to_string(),
        })),
        "team" => related(env, Kind::Team, str_of(r, "team_id"))?,
        "state" => related(env, Kind::State, str_of(r, "state_id"))?,
        "assignee" => related(env, Kind::User, str_of(r, "assignee_id"))?,
        // The agent working on it while a person stays assignee (agent_apps/).
        "delegate" => related(env, Kind::User, str_of(r, "delegate_id"))?,
        "creator" => related(env, Kind::User, str_of(r, "creator_id"))?,
        "parent" => related(env, Kind::Issue, str_of(r, "parent_id"))?,
        "labels" => {
            let ids = r["label_ids"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
            Out::One(list(env, Kind::Label, args, Scope::Ids(ids))?)
        }
        "comments" => Out::One(list(env, Kind::Comment, args, Scope::Eq("issue_id", id.into()))?),
        "children" => Out::One(list(env, Kind::Issue, args, Scope::Eq("parent_id", id.into()))?),
        "project" => related(env, Kind::Project, str_of(r, "project_id"))?,
        "cycle" => related(env, Kind::Cycle, str_of(r, "cycle_id"))?,
        "projectMilestone" => related(env, Kind::Milestone, str_of(r, "milestone_id"))?,
        "attachments" => Out::One(list(env, Kind::Attachment, args, Scope::Eq("issue_id", id.into()))?),
        "relations" => Out::One(list(env, Kind::Relation, args, Scope::Eq("issue_id", id.into()))?),
        "inverseRelations" => Out::One(list(env, Kind::Relation, args, Scope::Eq("related_issue_id", id.into()))?),
        // Its change history and when it joined its cycle (analytics.rs).
        "history" => super::analytics::issue_history(env, args, r)?,
        "addedToCycleAt" => if r["cycle_id"].is_string() { Out::Val(get(r, "cycle_added_at")) } else { Out::Null },
        "subscribers" => Out::One(list(env, Kind::User, args, Scope::Sql("WHERE id IN (SELECT user_id FROM issue_subscriptions WHERE issue_id = ?1)", id.into()))?),
        "sharedAccess" => Out::One(Obj::Plain(json!({
            "isShared": false, "sharedWithCount": 0, "sharedWithUsers": [], "disallowedIssueFields": [], "viewerHasOnlySharedAccess": false
        }))),
        "inheritsSharedAccess" => Out::Val(json!(false)),
        "metadata" => Out::Val(json!({})),
        "botActor" => super::apps::bot_actor(env, r, "creator_id")?,
        "needs" => super::customers::needs_of(env, args, "issue_id", id)?,
        _ => return Ok(None),
    }))
}

fn comment(env: &Env, args: &Map<String, Json>, r: &Json, field: &str) -> Result<Option<Out>> {
    let _ = args;
    Ok(Some(match field {
        "id" => Out::Val(get(r, field)),
        "body" => Out::Val(json!(env.file_links(r["body"].as_str().unwrap_or_default()))),
        "createdAt" => Out::Val(get(r, "created_at")),
        "updatedAt" => Out::Val(get(r, "updated_at")),
        "editedAt" => if r["updated_at"] != r["created_at"] { Out::Val(get(r, "updated_at")) } else { Out::Null },
        "issueId" => Out::Val(get(r, "issue_id")),
        "issue" => related(env, Kind::Issue, str_of(r, "issue_id"))?,
        "projectUpdateId" => Out::Val(get(r, "project_update_id")),
        "projectUpdate" => related(env, Kind::ProjectUpdate, str_of(r, "project_update_id"))?,
        "user" => related(env, Kind::User, str_of(r, "user_id"))?,
        "agentSession" => match env.db(|c| c.query_row("SELECT id FROM agent_sessions WHERE comment_id = ?1 LIMIT 1", [str_of(r, "id").unwrap_or_default()], |r| r.get::<_, String>(0)).optional())? {
            Some(sid) => related(env, Kind::AgentSession, Some(&sid))?,
            None => Out::Null,
        },
        "url" => {
            let anchor = format!("comment-{}", str_of(r, "id").unwrap_or_default());
            let issue = env.row(Kind::Issue, str_of(r, "issue_id").unwrap_or_default())?;
            let update = match &issue {
                Some(_) => None,
                None => env.row(Kind::ProjectUpdate, str_of(r, "project_update_id").unwrap_or_default())?,
            };
            Out::Val(json!(match (issue, update) {
                (Some(i), _) => format!("{}#{anchor}", env.issue_url(&i)?),
                (None, Some(u)) => super::entities::project_update_url(env, &u, &anchor),
                (None, None) => format!("{}#{anchor}", env.config.public_url),
            }))
        }
        "children" => Out::One(list(env, Kind::Comment, args, Scope::Eq("parent_id", str_of(r, "id").unwrap_or_default().into()))?),
        "parentId" => Out::Val(get(r, "parent_id")),
        "parent" => related(env, Kind::Comment, str_of(r, "parent_id"))?,
        "botActor" => super::apps::bot_actor(env, r, "user_id")?,
        _ => return Ok(None),
    }))
}

fn webhook(env: &Env, r: &Json, field: &str) -> Result<Option<Out>> {
    let id = str_of(r, "id").unwrap_or_default();
    Ok(Some(match field {
        "id" | "label" | "url" | "secret" => Out::Val(get(r, field)),
        "createdAt" => Out::Val(get(r, "created_at")),
        "updatedAt" => Out::Val(get(r, "updated_at")),
        "enabled" => Out::Val(json!(r["enabled"].as_i64() == Some(1))),
        "allPublicTeams" => Out::Val(json!(r["all_public_teams"].as_i64() == Some(1))),
        "resourceTypes" => Out::Val(str_of(r, "resource_types").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_else(|| json!([]))),
        "team" => related(env, Kind::Team, str_of(r, "team_id"))?,
        "creator" => related(env, Kind::User, str_of(r, "creator_id"))?,
        // Tangent's own (`schema::TANGENT_SDL`): deliveries that failed every attempt, in a row
        // (reset by a success or re-enabling; it switches the webhook off, API-15) and in all.
        "consecutiveFailures" => Out::Val(json!(r["failed_deliveries"].as_i64().unwrap_or(0))),
        "totalFailures" => Out::Val(json!(r["failed_total"].as_i64().unwrap_or(0))),
        "followsCreator" => Out::Val(json!(r["rest_hook"].as_i64() == Some(1))),
        "failures" => {
            let rows = env.db(|c| plain_rows(c, "SELECT * FROM webhook_failures WHERE webhook_id = ?1 ORDER BY created_at DESC LIMIT 50", [id]))?;
            Out::Many(rows.into_iter().map(Obj::WebhookFailure).collect())
        }
        _ => return Ok(None),
    }))
}
