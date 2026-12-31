//! Who may see what. One helper, [`visible_team_ids`], decides which teams a person can see:
//!
//! - members, admins and owners see every public team and the private teams they belong to;
//! - guests see only the teams they were added to, and nothing workspace-wide (workspace views,
//!   projects without a team they can see, integrations).
//!
//! Every row has a [`Scope`] (which team it belongs to, or none). Each read surface filters
//! through an [`Access`] built from that helper: bootstrap and the op log (`store.rs`), the
//! WebSocket and `/api/mutate` answers (`api.rs`), `/graphql` (`compat`), `/mcp`, issue history
//! and the webhook dispatcher. Writes go through [`check_write`], so nobody can write into a team
//! they cannot see. Later read surfaces must route through `Access` too.
//!
//! Ops carry their row's scope (`ops.scope`), so filtering the log needs no lookups. When what a
//! person may see changes (a team turns private, they join or leave a private team, their role
//! changes), [`resync_users`] sends them per-person upserts or deletes so their replica follows.

use crate::schema::{self, Entity};
use crate::store::{Ctx, Mutation, MutationError, Op, audience_of, fail, read_all, read_row};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Map, Value as Json};
use std::collections::{HashMap, HashSet};

/// Roles that run the workspace (settings, members). Owners also hold audit and permissions.
pub fn is_admin_role(role: &str) -> bool {
    role == "owner" || role == "admin"
}

/// What a row belongs to, for visibility.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Everyone signed in, guests included (people, workspace labels).
    All,
    /// Everyone but guests (workspace views, projects without a team, integrations).
    NonGuest,
    /// Rows of these teams: visible to anyone who sees at least one of them.
    Teams(Vec<String>),
    /// Like `Teams`, but never guests (customer requests on an issue or project, customers.rs).
    Members(Vec<String>),
    /// A team's own row: whoever sees the team, and admins, who manage private teams.
    TeamRow(String),
    /// Rows that tie several teams together (a relation between issues of two teams): visible
    /// only to someone who sees every one of them, so a link never reveals an issue elsewhere.
    AllOf(Vec<String>),
    /// Like `AllOf`, but never guests: a link between two initiatives led by different private
    /// teams (initiative_tree.rs) reaches only people in both teams who are not guests.
    MembersOfAll(Vec<String>),
    /// A set of people, plus whoever `base` covers (documents.rs): a page is seen by its
    /// creators and the people it is shared with, and by its place's audience (none for a
    /// personal page). Checked even for callers who see every team.
    Users { base: Option<Box<Scope>>, users: Vec<String> },
}

impl Scope {
    /// The `ops.scope` column. Every op written since access control carries one; `Store::open`
    /// fills in ops from older databases (`backfill_op_scopes`).
    pub fn encode(&self) -> Option<String> {
        match self {
            Scope::All => Some("all".into()),
            Scope::NonGuest => Some("*".into()),
            Scope::Teams(ids) => Some(serde_json::to_string(ids).unwrap_or_default()),
            Scope::Members(ids) => Some(format!("members:{}", serde_json::to_string(ids).unwrap_or_default())),
            Scope::TeamRow(id) => Some(format!("team:{id}")),
            Scope::AllOf(ids) => Some(format!("both:{}", serde_json::to_string(ids).unwrap_or_default())),
            Scope::MembersOfAll(ids) => Some(format!("membersboth:{}", serde_json::to_string(ids).unwrap_or_default())),
            Scope::Users { base, users } => {
                let base = base.as_ref().and_then(|b| b.encode());
                Some(format!("users:{}", serde_json::json!({ "base": base, "users": users })))
            }
        }
    }

    pub fn decode(s: Option<&str>) -> Scope {
        match s {
            // A missing scope fails closed: only people who see every team (admins, the server).
            None => Scope::Teams(vec![]),
            Some("all") => Scope::All,
            Some("*") => Scope::NonGuest,
            Some(s) if s.starts_with("team:") => Scope::TeamRow(s[5..].to_string()),
            Some(s) if s.starts_with("members:") => Scope::Members(serde_json::from_str(&s[8..]).unwrap_or_default()),
            Some(s) if s.starts_with("membersboth:") => Scope::MembersOfAll(serde_json::from_str(&s[12..]).unwrap_or_default()),
            Some(s) if s.starts_with("both:") => Scope::AllOf(serde_json::from_str(&s[5..]).unwrap_or_default()),
            Some(s) if s.starts_with("users:") => {
                let v: Json = serde_json::from_str(&s[6..]).unwrap_or(Json::Null);
                let users = v["users"].as_array().into_iter().flatten().filter_map(|u| u.as_str().map(str::to_string)).collect();
                let base = v["base"].as_str().map(|b| Box::new(Scope::decode(Some(b))));
                Scope::Users { base, users }
            }
            Some(s) => Scope::Teams(serde_json::from_str(s).unwrap_or_default()),
        }
    }
}

/// The ids of the teams `caller` can see. An empty `caller` is an outsider who is not a guest
/// (public teams only), which is what workspace-wide webhooks receive. A team in Recently
/// deleted (`teams.rs`) is seen by nobody; admins and its owners still see its row.
pub fn visible_team_ids(conn: &Connection, caller: &str) -> rusqlite::Result<HashSet<String>> {
    let guest = !caller.is_empty() && crate::auth::role_of(conn, caller)?.as_deref().is_none_or(|r| r == "guest");
    let mut stmt = conn.prepare_cached(
        "SELECT t.id FROM teams t WHERE t.deleted_at IS NULL AND ((?2 = 0 AND t.private = 0) \
         OR EXISTS (SELECT 1 FROM team_members m WHERE m.team_id = t.id AND m.user_id = ?1))",
    )?;
    let ids = stmt.query_map(params![caller, guest], |r| r.get(0))?.collect::<Result<_, _>>()?;
    Ok(ids)
}

/// Whether a team is private.
pub fn team_is_private(conn: &Connection, team_id: &str) -> rusqlite::Result<bool> {
    Ok(conn.query_row("SELECT private FROM teams WHERE id = ?1", [team_id], |r| r.get::<_, bool>(0)).optional()?.unwrap_or(false))
}

pub fn is_team_member(conn: &Connection, team_id: &str, user_id: &str) -> rusqlite::Result<bool> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM team_members WHERE team_id = ?1 AND user_id = ?2", [team_id, user_id], |r| r.get(0))?;
    Ok(n > 0)
}

/// What one caller may see.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Access {
    /// `None`: the server itself, which sees everything.
    pub user: Option<String>,
    pub guest: bool,
    pub admin: bool,
    pub teams: HashSet<String>,
    /// Teams this caller owns (`teams.rs`): they see the team's row even while it is deleted.
    pub owned: HashSet<String>,
    /// Restricted sub-teams of private parents this caller is in the parent of (subteams.rs,
    /// TEAM-22): they see the team's row and may join it, not its issues.
    pub discover: HashSet<String>,
    /// Whether some team is hidden from this caller.
    hidden: bool,
    /// Only what belongs to `teams` or to the whole workspace ([`Access::narrowed`]): what reaches
    /// the person by name, such as a page of their own or an issue shared with them, doesn't count.
    limited: bool,
    /// Initiatives led by a private team (initiative id → that team), so an initiative's
    /// `parent_id` can be hidden from people who can't see its parent (`redact`).
    private_leads: HashMap<String, String>,
}

impl Access {
    /// The server itself (webhook payloads, seeding): sees everything.
    pub fn server() -> Self {
        Access { user: None, guest: false, admin: true, teams: HashSet::new(), owned: HashSet::new(), discover: HashSet::new(), hidden: false, limited: false, private_leads: HashMap::new() }
    }

    /// A signed-in person. Unknown or suspended people are treated as guests of no team.
    pub fn for_user(conn: &Connection, user: &str) -> rusqlite::Result<Self> {
        // Integration actors (GitHub, inbound) act for the server, inside the team their
        // token or installation names.
        let system: bool = conn.query_row("SELECT kind = 'system' FROM users WHERE id = ?1", [user], |r| r.get(0)).optional()?.unwrap_or(false);
        if system {
            // An installed OAuth app's actor (`compat::apps`): public teams plus the private
            // teams the installing admin picked. Uninstalled, it sees nothing.
            let app: Option<(Option<String>, Option<String>, bool, Option<String>)> = conn
                .query_row("SELECT i.team_ids, i.team_reach, a.dynamic, i.installer_id FROM oauth_apps a LEFT JOIN app_installs i ON i.client_id = a.client_id WHERE a.actor_user_id = ?1", [user], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()?;
            if let Some((install, reach, dynamic, owner)) = app {
                let mut teams = visible_team_ids(conn, "")?;
                let extra: Vec<String> = install.as_deref().and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
                // An agent someone connected through the sign-in page stops with their account.
                let owned = !dynamic || crate::agent_apps::active_owner(conn, owner.as_deref())?;
                let installed = install.is_some() && owned;
                if installed {
                    teams.extend(extra);
                } else {
                    teams.clear();
                }
                // It never sees more than that person does now.
                if dynamic && let Some(owner) = owner.as_deref().filter(|_| installed) {
                    let theirs = Access::for_user(conn, owner)?;
                    teams.retain(|t| theirs.sees_team(t));
                }
                // An agent's reach (agent_apps/): only the teams an admin picked.
                if let Some(reach) = reach.as_deref().and_then(|r| serde_json::from_str::<Vec<String>>(r).ok()) {
                    teams.retain(|t| reach.contains(t));
                }
                let total: i64 = conn.query_row("SELECT COUNT(*) FROM teams", [], |r| r.get(0))?;
                return Ok(Access {
                    user: Some(user.to_string()),
                    guest: !installed,
                    admin: false,
                    hidden: (teams.len() as i64) < total,
                    teams,
                    owned: HashSet::new(),
                    discover: HashSet::new(),
                    limited: false, private_leads: private_leads(conn)?,
                });
            }
            return Ok(Access::server());
        }
        let role = crate::auth::role_of(conn, user)?;
        let teams = visible_team_ids(conn, user)?;
        let total: i64 = conn.query_row("SELECT COUNT(*) FROM teams", [], |r| r.get(0))?;
        Ok(Access {
            user: Some(user.to_string()),
            guest: role.as_deref().is_none_or(|r| r == "guest"),
            admin: role.as_deref().is_some_and(is_admin_role),
            hidden: (teams.len() as i64) < total,
            teams,
            owned: crate::teams::owned_teams(conn, user)?,
            limited: false, private_leads: private_leads(conn)?,
            discover: crate::subteams::discoverable(conn, user)?,
        })
    }

    /// Someone who is not a guest and belongs to no team: public teams only.
    pub fn outsider(conn: &Connection) -> rusqlite::Result<Self> {
        let teams = visible_team_ids(conn, "")?;
        let total: i64 = conn.query_row("SELECT COUNT(*) FROM teams", [], |r| r.get(0))?;
        Ok(Access { user: None, guest: false, admin: false, hidden: (teams.len() as i64) < total, teams, owned: HashSet::new(), discover: HashSet::new(), limited: false, private_leads: private_leads(conn)? })
    }

    /// An outsider who also sees `team` (a team's webhook).
    pub fn outsider_with(conn: &Connection, team: Option<&str>) -> rusqlite::Result<Self> {
        let mut a = Self::outsider(conn)?;
        if let Some(t) = team {
            a.teams.insert(t.to_string());
            refresh_hidden(conn, &mut a)?;
        }
        Ok(a)
    }

    /// This access limited to `teams` (a team-limited API key or connection, an automation's
    /// teams): only those teams, no admin view of other teams' rows, and nothing that is the
    /// person's own or shared with them alone.
    pub fn narrowed(&self, teams: &HashSet<String>) -> Self {
        let mine: HashSet<String> = if self.sees_all() { teams.clone() } else { self.teams.intersection(teams).cloned().collect() };
        let owned = self.owned.intersection(&mine).cloned().collect();
        let discover = self.discover.intersection(teams).cloned().collect();
        Access { user: self.user.clone(), guest: self.guest, admin: false, teams: mine, owned, discover, hidden: true, limited: true, private_leads: self.private_leads.clone() }
    }

    /// Whether this is limited to some teams, and so not all that its person sees.
    pub fn is_limited(&self) -> bool {
        self.limited
    }

    /// Nothing is hidden from this caller, so filtering can be skipped.
    pub fn sees_all(&self) -> bool {
        !self.guest && !self.hidden
    }

    pub fn sees_team(&self, team: &str) -> bool {
        self.sees_all() || self.teams.contains(team)
    }

    pub fn sees(&self, scope: &Scope) -> bool {
        if let Scope::Users { base, users } = scope {
            // The server itself sees everything; everyone else is in the set or in the base.
            if self.user.is_none() && self.admin {
                return true;
            }
            let by_name = !self.limited && self.user.as_ref().is_some_and(|u| users.contains(u));
            return by_name || base.as_deref().is_some_and(|b| self.sees(b));
        }
        if self.sees_all() {
            return true;
        }
        match scope {
            Scope::All => true,
            Scope::NonGuest => !self.guest,
            Scope::Teams(ids) => ids.iter().any(|t| self.teams.contains(t)),
            Scope::Members(ids) => !self.guest && ids.iter().any(|t| self.teams.contains(t)),
            Scope::TeamRow(id) => self.teams.contains(id) || self.admin || self.owned.contains(id) || self.discover.contains(id),
            Scope::AllOf(ids) => !ids.is_empty() && ids.iter().all(|t| self.teams.contains(t)),
            Scope::MembersOfAll(ids) => !self.guest && !ids.is_empty() && ids.iter().all(|t| self.teams.contains(t)),
            Scope::Users { .. } => false,
        }
    }

    /// Whether this caller may receive an op (its audience and its scope).
    pub fn sees_op(&self, op: &Op) -> bool {
        if let Some(u) = &self.user
            && !op.visible_to(u)
        {
            return false;
        }
        self.sees(&Scope::decode(op.scope.as_deref()))
    }

    /// Whether this caller may see one row of `entity`.
    pub fn sees_row(&self, conn: &Connection, entity: &str, row: &Json) -> rusqlite::Result<bool> {
        if self.sees_all() && !crate::documents::may_be_private(entity, row) {
            return Ok(true);
        }
        Ok(self.sees(&Resolver::new(conn).scope(entity, row)?))
    }

    /// Keep the rows of `entity` this caller may see, as they may see them ([`Access::redact`]).
    pub fn filter_rows(&self, conn: &Connection, entity: &str, rows: Vec<Json>) -> rusqlite::Result<Vec<Json>> {
        if self.sees_all() && matches!(entity, "automation_runs" | "github_installations") {
            return Ok(rows.into_iter().map(|r| self.redact(entity, r)).collect());
        }
        if self.sees_all() {
            // Only pages and the rows hanging off them can still be private (documents.rs).
            if !rows.iter().any(|r| crate::documents::may_be_private(entity, r)) {
                return Ok(rows);
            }
            let mut r = Resolver::new(conn);
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                if !crate::documents::may_be_private(entity, &row) || self.sees(&r.scope(entity, &row)?) {
                    out.push(row);
                }
            }
            return Ok(out);
        }
        let mut r = Resolver::new(conn);
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            if self.sees(&r.scope(entity, &row)?) {
                out.push(self.redact(entity, row));
            }
        }
        Ok(out)
    }

    /// A visible row as this caller may read it (TEAM-16, MEM-14): an agent's team reach keeps
    /// only the teams the caller sees, and a project shared with teams
    /// hidden from the caller (a private team, or for a guest any team they are not in) loses
    /// those teams from `team_ids`, and its lead team and identifier (which spells the lead
    /// team's key) when the lead team is hidden. Writes merge the hidden teams back
    /// (`teams::keep_hidden_project_teams`).
    pub fn redact(&self, entity: &str, mut row: Json) -> Json {
        if entity == "automation_runs" {
            return self.redact_run(row);
        }
        // Private repository names are for admins (they manage the installation in settings);
        // members get the public ones here, and `GET /api/github/app` adds the private ones the
        // workspace opened to code access.
        if entity == "github_installations" {
            if !self.admin
                && let Some(repos) = row.get_mut("repositories").and_then(Json::as_array_mut)
            {
                repos.retain(|r| !r["private"].as_bool().unwrap_or(false));
            }
            return row;
        }
        // Guests don't learn which agents work here (agent_identity.rs), so not from an issue either.
        if entity == "issues" && self.guest && row[crate::agent_delegate::FIELD].is_string() {
            row[crate::agent_delegate::FIELD] = Json::Null;
        }
        if self.sees_all() {
            return row;
        }
        // RLS-14: a release note lists its issues by reference with their team; a reader gets
        // the entries of the teams they see, so a private team's issues reach only its members.
        if entity == "release_notes" {
            if let Some(issues) = row.get("issues").cloned() {
                row["issues"] = crate::releases::issues_for(self, &issues);
            }
            return row;
        }
        // An agent's team reach (`users.agent.teams`, agent_apps/) names only teams this caller
        // sees; `null` (every team) stays as it is.
        if entity == "users" {
            if let Some(teams) = row.get_mut("agent").and_then(|a| a.get_mut("teams")).and_then(Json::as_array_mut) {
                teams.retain(|t| t.as_str().is_some_and(|t| self.teams.contains(t)));
            }
            return row;
        }
        // An issue reached only through a share, and its team's row (TEAM-17, MEM-15): no
        // project, cycle or milestone, and only what names the team.
        if entity == "issues" || entity == "teams" {
            let team = row.get(if entity == "issues" { "team_id" } else { "id" }).and_then(Json::as_str).unwrap_or_default().to_string();
            if !team.is_empty() && !self.teams.contains(&team) && !(entity == "teams" && (self.admin || self.owned.contains(&team) || self.discover.contains(&team))) {
                return crate::issue_sharing::trim_shared(entity, row);
            }
            return row;
        }
        // An intake channel (asks.rs) names only the teams, and their templates, this caller
        // sees; a default team or template of a hidden team reads as none. Writes keep the hidden
        // entries (`asks::check_channel`).
        if entity == "intake_channels" {
            return self.redact_channel(row);
        }
        // A dashboard's or tile's filters, resolved when saved, may name the saver's private
        // teams ("My teams"): a reader gets only the teams they see (dashboards.rs).
        if entity == "dashboards" || entity == "dashboard_tiles" {
            if let Some(f) = row.get_mut("filters") {
                crate::dashboards::trim_teams(f, &|t| self.teams.contains(t));
            }
            return row;
        }
        // An initiative's first parent (`parent_id`, initiative_tree.rs) when this caller can't
        // see that parent: none, like the link row itself (INIT-16).
        if entity == "initiatives" {
            if let Some(p) = row.get("parent_id").and_then(Json::as_str)
                && self.private_leads.get(p).is_some_and(|t| !self.teams.contains(t))
            {
                row["parent_id"] = Json::Null;
            }
            return row;
        }
        if entity != "projects" {
            return row;
        }
        let Some(obj) = row.as_object_mut() else { return row };
        if let Some(ids) = obj.get("team_ids").and_then(Json::as_array) {
            let kept: Vec<Json> = ids.iter().filter(|t| t.as_str().is_some_and(|t| self.teams.contains(t))).cloned().collect();
            obj.insert("team_ids".into(), Json::Array(kept));
        }
        if obj.get("lead_team_id").and_then(Json::as_str).is_some_and(|t| !self.teams.contains(t)) {
            obj.insert("lead_team_id".into(), Json::Null);
            obj.insert("identifier".into(), Json::Null);
        }
        row
    }

    fn redact_channel(&self, mut row: Json) -> Json {
        let Some(obj) = row.as_object_mut() else { return row };
        let mut hidden_templates: Vec<Json> = vec![];
        if let Some(teams) = obj.get_mut("teams").and_then(Json::as_array_mut) {
            teams.retain(|t| {
                let seen = t["team_id"].as_str().is_some_and(|id| self.teams.contains(id));
                if !seen {
                    hidden_templates.extend(t["template_ids"].as_array().cloned().unwrap_or_default());
                }
                seen
            });
        }
        if obj.get("default_team_id").and_then(Json::as_str).is_some_and(|t| !self.teams.contains(t)) {
            obj.insert("default_team_id".into(), Json::Null);
        }
        if obj.get("default_template_id").is_some_and(|t| hidden_templates.contains(t)) {
            obj.insert("default_template_id".into(), Json::Null);
        }
        row
    }

    /// An automation run as this caller may read it: in full for whom it ran as (`run_as`) and for
    /// admins (and the server); everyone else who sees the automation gets its status, timing and
    /// the trigger's kind and label, never what it read, did or answered (`redacted: true`). A dry
    /// run reaches only whoever started it (its audience), who is also its `run_as`.
    fn redact_run(&self, mut row: Json) -> Json {
        let full = self.admin || self.user.as_deref().is_some_and(|u| row["run_as"].as_str() == Some(u));
        let Some(obj) = row.as_object_mut().filter(|_| !full) else { return row };
        let trigger = obj.get("trigger").cloned().unwrap_or(Json::Null);
        let mut kept = Map::new();
        for k in ["kind", "label"] {
            if let Some(v) = trigger.get(k) {
                kept.insert(k.into(), v.clone());
            }
        }
        obj.insert("trigger".into(), Json::Object(kept));
        obj.insert("actions".into(), Json::Array(vec![]));
        obj.insert("summary".into(), Json::Object(Map::new()));
        for k in ["target_id", "outcome", "error", "session_id"] {
            obj.insert(k.into(), Json::Null);
        }
        obj.insert("redacted".into(), Json::Bool(true));
        row
    }

    /// An op this caller may receive ([`Access::sees_op`]), with its row redacted.
    pub fn redact_op(&self, mut op: Op) -> Op {
        if let Some(d) = op.data.take() {
            op.data = Some(self.redact(&op.entity, d));
        }
        op
    }
}

/// Works out rows' scopes, caching the parent lookups (issue → team, comment → issue,
/// project → teams) that comments, milestones and the like need.
pub struct Resolver<'c> {
    conn: &'c Connection,
    issue_team: HashMap<String, Option<String>>,
    comment_issue: HashMap<String, Option<CommentTarget>>,
    project_scope: HashMap<String, Scope>,
    update_project: HashMap<String, Option<String>>,
    document_scope: HashMap<String, Scope>,
    /// Single-issue sharing (issue_sharing.rs), loaded on first use.
    shares: Option<crate::issue_sharing::Shares>,
}

impl<'c> Resolver<'c> {
    pub fn new(conn: &'c Connection) -> Self {
        Resolver {
            conn,
            issue_team: HashMap::new(),
            comment_issue: HashMap::new(),
            project_scope: HashMap::new(),
            update_project: HashMap::new(),
            document_scope: HashMap::new(),
            shares: None,
        }
    }

    fn shares(&mut self) -> rusqlite::Result<&crate::issue_sharing::Shares> {
        if self.shares.is_none() {
            self.shares = Some(crate::issue_sharing::Shares::load(self.conn)?);
        }
        Ok(self.shares.as_ref().expect("loaded"))
    }

    /// `base` widened to the people `users` (issue sharing): `base` alone when nobody.
    fn with_people(base: Scope, users: Vec<String>) -> Scope {
        if users.is_empty() { base } else { Scope::Users { base: Some(Box::new(base)), users } }
    }

    /// An issue row's scope: its team, plus the people it is shared with (TEAM-17, MEM-15):
    /// its own shares and those of the issue it sits under.
    fn issue_row(&mut self, row: &Json) -> rusqlite::Result<Scope> {
        let Some(team) = row.get("team_id").and_then(Json::as_str).map(str::to_string) else { return Ok(Scope::NonGuest) };
        let id = row.get("id").and_then(Json::as_str).unwrap_or_default().to_string();
        let parent = row.get("parent_id").and_then(Json::as_str).map(str::to_string);
        let shares = self.shares()?;
        let users = shares.for_row(&id, parent.as_deref());
        Ok(Self::with_people(Scope::Teams(vec![team]), users))
    }

    /// A team's own rows that people its shared issues reach also need (statuses, labels).
    fn team_config(&mut self, team: Option<&str>, otherwise: Scope) -> rusqlite::Result<Scope> {
        let Some(team) = team else { return Ok(otherwise) };
        let users = self.shares()?.of_team(team);
        Ok(Self::with_people(Scope::Teams(vec![team.to_string()]), users))
    }

    /// A page and rows hanging off it (documents.rs). A page that is gone is seen by nobody.
    fn document(&mut self, id: Option<&str>) -> rusqlite::Result<Scope> {
        let Some(id) = id else { return Ok(Scope::NonGuest) };
        if let Some(s) = self.document_scope.get(id) {
            return Ok(s.clone());
        }
        let s = match read_row(self.conn, &crate::documents::DOCUMENTS, id)? {
            Some(row) => crate::documents::row_scope(self, self.conn, &row)?,
            None => Scope::Users { base: None, users: vec![] },
        };
        self.document_scope.insert(id.to_string(), s.clone());
        Ok(s)
    }

    fn issue_team(&mut self, id: Option<&str>) -> rusqlite::Result<Option<String>> {
        let Some(id) = id else { return Ok(None) };
        if let Some(t) = self.issue_team.get(id) {
            return Ok(t.clone());
        }
        let t: Option<String> = self.conn.query_row("SELECT team_id FROM issues WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        self.issue_team.insert(id.to_string(), t.clone());
        Ok(t)
    }

    /// A comment's (issue, project update, project, page, initiative): comments sit on one
    /// target (`targets.rs`). An initiative update's comment is listed under its initiative.
    fn comment_target(&mut self, id: Option<&str>) -> rusqlite::Result<Option<CommentTarget>> {
        let Some(id) = id else { return Ok(None) };
        if let Some(i) = self.comment_issue.get(id) {
            return Ok(i.clone());
        }
        let i: Option<CommentTarget> = self
            .conn
            .query_row(
                "SELECT issue_id, project_update_id, project_id, document_id, \
                 CASE WHEN initiative_id IS NOT NULL OR initiative_update_id IS NOT NULL THEN \
                 COALESCE(initiative_id, (SELECT u.initiative_id FROM initiative_updates u WHERE u.id = comments.initiative_update_id), '') END \
                 FROM comments WHERE id = ?1",
                [id],
                |r| Ok(CommentTarget { issue: r.get(0)?, update: r.get(1)?, project: r.get(2)?, document: r.get(3)?, initiative: r.get(4)? }),
            )
            .optional()?;
        self.comment_issue.insert(id.to_string(), i.clone());
        Ok(i)
    }

    /// The scope of rows hanging off a comment (reactions, thread subscriptions): its target's.
    fn of_comment(&mut self, id: Option<&str>) -> rusqlite::Result<Scope> {
        match self.comment_target(id)? {
            Some(CommentTarget { issue: Some(issue), .. }) => self.of_issue(Some(&issue)),
            Some(CommentTarget { update: Some(update), .. }) => self.of_update(Some(&update)),
            Some(CommentTarget { project: Some(project), .. }) => self.project(Some(&project)),
            Some(CommentTarget { document: Some(doc), .. }) => self.document(Some(&doc)),
            // A comment on an initiative or one of its updates follows the initiative (INIT-17).
            Some(CommentTarget { initiative: Some(i), .. }) => crate::initiative_tree::scope_of(self.conn, Some(i.as_str()).filter(|i| !i.is_empty())),
            _ => Ok(Scope::NonGuest),
        }
    }

    /// A project update, and rows hanging off it, follow the update's project.
    fn of_update(&mut self, id: Option<&str>) -> rusqlite::Result<Scope> {
        let Some(id) = id else { return Ok(Scope::NonGuest) };
        let project = match self.update_project.get(id) {
            Some(p) => p.clone(),
            None => {
                let p: Option<String> = self.conn.query_row("SELECT project_id FROM project_updates WHERE id = ?1", [id], |r| r.get(0)).optional()?;
                self.update_project.insert(id.to_string(), p.clone());
                p
            }
        };
        match project {
            Some(p) => self.project(Some(&p)),
            None => Ok(Scope::NonGuest),
        }
    }

    pub(crate) fn project(&mut self, id: Option<&str>) -> rusqlite::Result<Scope> {
        let Some(id) = id else { return Ok(Scope::NonGuest) };
        if let Some(s) = self.project_scope.get(id) {
            return Ok(s.clone());
        }
        let row = read_row(self.conn, &schema::PROJECTS, id)?;
        let s = row.as_ref().map(project_scope).unwrap_or(Scope::NonGuest);
        self.project_scope.insert(id.to_string(), s.clone());
        Ok(s)
    }

    /// A project's lead team (else its first team), for rows that tie projects together.
    fn project_lead_team(&mut self, id: Option<&str>) -> rusqlite::Result<Option<String>> {
        let Some(id) = id else { return Ok(None) };
        let row = read_row(self.conn, &schema::PROJECTS, id)?;
        Ok(row.and_then(|r| r["lead_team_id"].as_str().map(str::to_string).or_else(|| r["team_ids"].as_array().and_then(|a| a.first()).and_then(|t| t.as_str()).map(str::to_string))))
    }

    pub(crate) fn conn(&self) -> &'c Connection {
        self.conn
    }

    /// An issue's audience without guests (an Ask on it, asks.rs): its team's members, and the
    /// people it is shared with who are not guests.
    pub(crate) fn of_issue_members(&mut self, id: Option<&str>) -> rusqlite::Result<Scope> {
        Ok(match self.of_issue(id)? {
            Scope::Users { base: Some(base), users } => {
                let mut kept = vec![];
                for u in users {
                    if crate::auth::role_of(self.conn, &u)?.is_some_and(|r| r != "guest") {
                        kept.push(u);
                    }
                }
                Self::with_people(members_only(*base), kept)
            }
            other => members_only(other),
        })
    }

    pub(crate) fn of_issue(&mut self, id: Option<&str>) -> rusqlite::Result<Scope> {
        // A row whose issue is gone has nothing left to show; keep it from guests.
        let Some(team) = self.issue_team(id)? else { return Ok(Scope::NonGuest) };
        let users = self.shares()?.of_issue(id.unwrap_or_default());
        Ok(Self::with_people(Scope::Teams(vec![team]), users))
    }

    /// The scope of one row of `entity`.
    pub fn scope(&mut self, entity: &str, row: &Json) -> rusqlite::Result<Scope> {
        let s = |k: &str| row.get(k).and_then(Json::as_str);
        let team = |k: &str| s(k).map(|t| Scope::Teams(vec![t.to_string()]));
        Ok(match entity {
            // People a team's issue is shared with see the team's row, trimmed (`Access::redact`).
            "teams" => {
                let id = s("id").unwrap_or_default().to_string();
                let users = self.shares()?.of_team(&id);
                Self::with_people(Scope::TeamRow(id), users)
            }
            "issues" => self.issue_row(row)?,
            "workflow_states" => self.team_config(s("team_id"), Scope::NonGuest)?,
            "labels" => self.team_config(s("team_id"), Scope::All)?,
            "issue_shares" => self.of_issue(s("issue_id"))?,
            "team_members" | "cycles" | "cycle_snapshots" => team("team_id").unwrap_or(Scope::NonGuest),
            // CUST-22: a view that filters, groups or orders by customers is kept from guests.
            "views" if crate::customers::view_mentions_customers(row) => {
                let base = if s("project_id").is_some() { self.project(s("project_id"))? } else { team("team_id").unwrap_or(Scope::NonGuest) };
                members_only(base)
            }
            // Customers (customers.rs): never guests. A request follows its issue or project too.
            "customers" | "customer_tiers" | "customer_statuses" | "customer_subscriptions" | "customer_settings" => Scope::NonGuest,
            // Asks (asks.rs): the owning team's members and the requester's account; never guests.
            "asks" => crate::asks::row_scope(self, row)?,
            "customer_requests" => match (s("issue_id"), s("project_id")) {
                (Some(i), _) => members_only(self.of_issue(Some(i))?),
                (None, Some(p)) => members_only(self.project(Some(p))?),
                _ => Scope::NonGuest,
            },
            // A project's view tab follows the project (project_page.rs).
            "views" if s("project_id").is_some() => self.project(s("project_id"))?,
            // A view on an initiative follows the initiative: never guests, and only its lead
            // team's members when a team leads it (initiative_tree.rs, INIT-17).
            "views" if s("initiative_id").is_some() => crate::initiative_tree::scope_of(self.conn, s("initiative_id"))?,
            // Initiatives and what hangs off them: never guests; a private lead team keeps them.
            "initiatives" => crate::initiative_tree::lead_scope(self.conn, s("lead_team_id"))?,
            // A project in an initiative: never guests; the project's teams, and the private lead
            // team too when one leads the initiative.
            "initiative_projects" => {
                let project = members_only(self.project(s("project_id"))?);
                match (crate::initiative_tree::scope_of(self.conn, s("initiative_id"))?, project) {
                    (Scope::Members(lead), Scope::Members(teams)) => {
                        let first = self.project_lead_team(s("project_id"))?.or_else(|| teams.first().cloned());
                        Scope::MembersOfAll(lead.into_iter().chain(first).collect())
                    }
                    (Scope::Members(lead), _) => Scope::Members(lead),
                    (_, p) => p,
                }
            }
            "initiative_updates" => crate::initiative_tree::scope_of(self.conn, s("initiative_id"))?,
            // A parent link shows only to people who see both initiatives (initiative_tree.rs).
            "initiative_parents" => crate::initiative_tree::both(
                crate::initiative_tree::scope_of(self.conn, s("initiative_id"))?,
                crate::initiative_tree::scope_of(self.conn, s("parent_id"))?,
            ),
            // An initiative's resource links follow the initiative (documents.rs, INIT-11).
            "project_links" if s("initiative_id").is_some() => crate::initiative_tree::scope_of(self.conn, s("initiative_id"))?,
            "comments" if s("initiative_id").is_some() => crate::initiative_tree::scope_of(self.conn, s("initiative_id"))?,
            "comments" if s("initiative_update_id").is_some() => {
                let i = crate::initiatives::update_initiative(self.conn, s("initiative_update_id").unwrap_or_default())?;
                crate::initiative_tree::scope_of(self.conn, i.as_deref())?
            }
            "views" => team("team_id").unwrap_or(Scope::NonGuest),
            // Dashboards (dashboards.rs): personal ones by audience; a team's members; never guests.
            "dashboards" | "dashboard_tiles" => crate::dashboards::row_scope(entity, row),
            "issue_subscriptions" | "attachments" | "media_captions" => self.of_issue(s("issue_id"))?,
            // Comments and reactions sit on one target (targets.rs) and follow it.
            // A discussion thread on a project follows the project; on an initiative, non-guests.
            "comments" if s("project_id").is_some() => self.project(s("project_id"))?,
            "comments" if s("document_id").is_some() => self.document(s("document_id"))?,
            // Pages (documents.rs): their place plus their own people; their rows follow them.
            "documents" => crate::documents::row_scope(self, self.conn, row)?,
            "document_shares" | "document_subscriptions" => self.document(s("document_id"))?,
            "comments" if s("issue_id").is_none() => self.of_update(s("project_update_id"))?,
            "comments" => self.of_issue(s("issue_id"))?,
            "reactions" => match (s("issue_id"), s("comment_id"), s("project_update_id"), s("initiative_update_id")) {
                (Some(i), _, _, _) => self.of_issue(Some(i))?,
                (_, Some(c), _, _) => self.of_comment(Some(c))?,
                (_, _, Some(u), _) => self.of_update(Some(u))?,
                // A reaction on an initiative update follows the initiative (INIT-17).
                (_, _, _, Some(u)) => {
                    let i = crate::initiatives::update_initiative(self.conn, u)?;
                    crate::initiative_tree::scope_of(self.conn, i.as_deref())?
                }
                _ => Scope::NonGuest,
            },
            "project_updates" | "project_subscriptions" => self.project(s("project_id"))?,
            // A relation shows only to people who see both of its issues.
            "issue_relations" => {
                let (a, b) = (self.issue_team(s("issue_id"))?, self.issue_team(s("related_issue_id"))?);
                match (a, b) {
                    (Some(a), Some(b)) if a == b => Scope::Teams(vec![a]),
                    (Some(a), Some(b)) => Scope::AllOf(vec![a, b]),
                    _ => Scope::NonGuest,
                }
            }
            "thread_subscriptions" => self.of_comment(s("comment_id"))?,
            "notifications" if s("document_id").is_some() => self.document(s("document_id"))?,
            "notifications" => match (s("issue_id"), s("project_update_id"), s("project_id")) {
                (Some(i), _, _) => self.of_issue(Some(i))?,
                (_, Some(u), _) => self.of_update(Some(u))?,
                (_, _, Some(p)) => self.project(Some(p))?,
                _ => Scope::All,
            },
            "projects" => project_scope(row),
            "milestones" | "project_links" => self.project(s("project_id"))?,
            "github_installations" => Scope::NonGuest,
            // People and workspace-wide lists every member works with. Favorites are private (audience).
            // Project labels and statuses: a team's follow the team (private teams' stay with
            // their members); the workspace's are everyone's (project_taxonomy.rs).
            "project_labels" | "project_statuses" => team("team_id").unwrap_or(Scope::All),
            // A dependency shows to people who see both projects' lead teams.
            "project_relations" => {
                let (a, b) = (self.project_lead_team(s("project_id"))?, self.project_lead_team(s("related_project_id"))?);
                match (a, b) {
                    (Some(a), Some(b)) if a == b => Scope::Teams(vec![a]),
                    (Some(a), Some(b)) => Scope::AllOf(vec![a, b]),
                    _ => Scope::NonGuest,
                }
            }
            // Agents say what they work on in their profile (agent_identity.rs): members only.
            "agent_identities" => Scope::NonGuest,
            // Which agents are in a team (agent_teams.rs): who sees the team, never guests.
            "agent_teams" => members_only(team("team_id").unwrap_or(Scope::NonGuest)),
            // A pin on the workspace home names an issue or a project: it follows that, and stays
            // kept from guests like the rest of that home (team_home.rs).
            "home_resources" if s("team_id").is_none() && s("issue_id").is_some() => members_only(self.of_issue(s("issue_id"))?),
            "home_resources" if s("team_id").is_none() && s("project_id").is_some() => members_only(self.project(s("project_id"))?),
            "users" | "favorites" | "custom_emoji" | "workspace" => Scope::All,
            // Personal settings: the audience (`user_id`) alone decides, guests' own included.
            "user_preferences" | "user_settings" => Scope::All,
            // Following a view, and display options (saved_views.rs): a person's own rows are
            // theirs alone (audience); a workspace display default is kept from guests.
            "view_subscriptions" => Scope::All,
            // A team's or project's page default (`team/<id>`, `triage/<id>`, `project/<id>…`)
            // follows that team or project; other keys are kept from guests.
            "view_preferences" if row.get("user_id").is_some_and(Json::is_null) => match crate::saved_views::key_target(s("view_key").unwrap_or_default()) {
                Some(crate::saved_views::KeyTarget::Team(t)) => Scope::Teams(vec![t]),
                Some(crate::saved_views::KeyTarget::Project(p)) => self.project(Some(&p))?,
                None => Scope::NonGuest,
            },
            "view_preferences" => Scope::All,
            // Issue templates (templates.rs): a team's follow the team; workspace ones are kept
            // from guests, like workspace views.
            "templates" => team("team_id").unwrap_or(Scope::NonGuest),
            // Drafts are private (audience `user_id`) and also follow what they are about, so a
            // draft in a team its owner left goes away with the team.
            "drafts" => match (s("issue_id"), team("team_id")) {
                (Some(i), _) => self.of_issue(Some(i))?,
                (None, Some(t)) => t,
                (None, None) => Scope::All,
            },
            // Reminders are private (audience `user_id`) and follow their issue or project.
            "reminders" => match (s("issue_id"), s("project_id"), s("document_id"), s("initiative_id")) {
                (Some(i), ..) => self.of_issue(Some(i))?,
                (None, Some(p), ..) => self.project(Some(p))?,
                (None, None, Some(d), _) => self.document(Some(d))?,
                (None, None, None, Some(i)) => crate::initiative_tree::scope_of(self.conn, Some(i))?,
                (None, None, None, None) => Scope::NonGuest,
            },
            // Anything else fails closed: a row tied to a team, issue or project follows it, and the
            // rest is kept from guests. A new entity that guests should see must be listed above.
            _ => {
                if let Some(t) = team("team_id") {
                    t
                } else if s("issue_id").is_some() {
                    self.of_issue(s("issue_id"))?
                } else if s("project_id").is_some() {
                    self.project(s("project_id"))?
                } else {
                    Scope::NonGuest
                }
            }
        })
    }
}

/// A comment's target ids (`Resolver::comment_target`).
#[derive(Clone, Debug)]
struct CommentTarget {
    issue: Option<String>,
    update: Option<String>,
    project: Option<String>,
    document: Option<String>,
    /// The initiative of a comment on an initiative or an initiative update ("" when gone).
    initiative: Option<String>,
}

/// `scope`, never for guests.
fn members_only(scope: Scope) -> Scope {
    match scope {
        Scope::Teams(ids) => Scope::Members(ids),
        Scope::All => Scope::NonGuest,
        // People an issue is shared with never see what is kept from guests (customer data).
        Scope::Users { base: Some(base), users: _ } if matches!(*base, Scope::Teams(_)) => members_only(*base),
        other => other,
    }
}

fn project_scope(row: &Json) -> Scope {
    let teams: Vec<String> = row["team_ids"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect();
    if teams.is_empty() { Scope::NonGuest } else { Scope::Teams(teams) }
}

/// Gives every op without a scope (written before access control) the scope of its row, so an
/// upgraded database does not show older private-team history to outsiders. Deletes, whose row is
/// gone, take the scope of the entity's last op with data, or fail closed.
pub(crate) fn backfill_op_scopes(conn: &Connection) -> rusqlite::Result<usize> {
    let pending: Vec<(i64, String, String, Option<String>)> = conn
        .prepare("SELECT seq, entity, entity_id, data FROM ops WHERE scope IS NULL ORDER BY seq")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if pending.is_empty() {
        return Ok(0);
    }
    let mut r = Resolver::new(conn);
    let mut last: HashMap<(String, String), String> = HashMap::new();
    let mut update = conn.prepare("UPDATE ops SET scope = ?2 WHERE seq = ?1")?;
    for (seq, entity, id, data) in &pending {
        let row = data.as_deref().and_then(|d| serde_json::from_str::<Json>(d).ok());
        let scope = match row {
            Some(row) => r.scope(entity, &row)?.encode().unwrap_or_default(),
            None => last.get(&(entity.clone(), id.clone())).cloned().unwrap_or_else(|| "[]".into()),
        };
        last.insert((entity.clone(), id.clone()), scope.clone());
        update.execute(params![seq, scope])?;
    }
    Ok(pending.len())
}

/// The scope to store on an op: the row's own, or for a delete the scope its last op had.
pub(crate) fn op_scope(conn: &Connection, entity: &Entity, id: &str, data: Option<&Json>) -> rusqlite::Result<Option<String>> {
    match data {
        Some(row) => Ok(Resolver::new(conn).scope(entity.name, row)?.encode()),
        None => {
            let public = conn
                .query_row(
                    "SELECT scope FROM ops WHERE entity = ?1 AND entity_id = ?2 AND audience IS NULL ORDER BY seq DESC LIMIT 1",
                    params![entity.name, id],
                    |r| r.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten();
            // A draft never has a public op: its delete takes the scope of its owner's last op
            // (not a per-person access op), so the owner's devices receive it.
            if public.is_none() && matches!(entity.name, "drafts" | "reminders" | "automation_runs") {
                return Ok(conn
                    .query_row(
                        "SELECT scope FROM ops WHERE entity = ?1 AND entity_id = ?2 AND data IS NOT NULL AND client_id IS NOT 'access' ORDER BY seq DESC LIMIT 1",
                        params![entity.name, id],
                        |r| r.get::<_, Option<String>>(0),
                    )
                    .optional()?
                    .flatten());
            }
            Ok(public)
        }
    }
}

// ---- writes ------------------------------------------------------------------------------

fn db_err(m: &Mutation) -> impl Fn(rusqlite::Error) -> MutationError + '_ {
    move |e| MutationError { mutation_id: m.mutation_id.clone(), message: format!("database error: {e}") }
}

/// Refuse writes into what the actor cannot see, and assignments of private-team issues to
/// people outside the team. Runs before every mutation (`store::apply`).
pub(crate) fn check_write(tx: &Transaction<'_>, ctx: &Ctx<'_>, m: &Mutation, entity: &Entity, data: &Map<String, Json>) -> Result<(), MutationError> {
    if ctx.actor_id.is_empty() {
        return Ok(());
    }
    let db = db_err(m);
    let before = read_row(tx, entity, &m.id).map_err(&db)?;
    let mut after = before.clone().unwrap_or_else(|| Json::Object(Map::new()));
    if m.kind != "delete"
        && let Some(obj) = after.as_object_mut()
    {
        obj.insert("id".into(), Json::String(m.id.clone()));
        for (k, v) in data {
            obj.insert(k.clone(), v.clone());
        }
    }
    let access = Access::for_user(tx, ctx.actor_id).map_err(&db)?;
    // A parent link names two initiatives: one the writer can't see reads as one that doesn't
    // exist (initiative_tree.rs), before the scope check below could tell them apart.
    if entity.name == "initiative_parents" {
        crate::initiative_tree::check_link_sight(tx, &access, m, before.as_ref(), data)?;
    }
    // Admins add people to private teams (themselves included) and switch teams private.
    let admin_exempt = access.admin && matches!(entity.name, "teams" | "team_members");
    // Whoever may create a team becomes its first member (`auth::add_creator_membership`).
    let creating_team = entity.name == "teams" && m.kind == "create";
    // Parent members join a restricted sub-team they find (subteams.rs, TEAM-22).
    let joining_found = entity.name == "team_members"
        && m.kind == "create"
        && after["user_id"].as_str() == Some(ctx.actor_id)
        && after["team_id"].as_str().is_some_and(|t| access.discover.contains(t));
    // Pages check their own place and rights (documents.rs): a page may leave its writer's sight
    // (an editor making a team page private again), and a new page's creator is set later.
    let page = entity.name == "documents";
    if (!access.sees_all() || crate::documents::may_be_private(entity.name, &after)) && !admin_exempt && !creating_team && !joining_found {
        let mut r = Resolver::new(tx);
        if let Some(b) = &before
            && !access.sees(&r.scope(entity.name, b).map_err(&db)?)
        {
            return fail(m, "you don't have access to that team");
        }
        if m.kind != "delete" && !page && !access.sees(&r.scope(entity.name, &after).map_err(&db)?) {
            return fail(m, if access.guest { "guests can only work in the teams they were added to" } else { "you don't have access to that team" });
        }
    }
    if entity.name == "issues"
        && m.kind != "delete"
        && let (Some(assignee), Some(team)) = (after["assignee_id"].as_str(), after["team_id"].as_str())
        && (data.contains_key("assignee_id") || data.contains_key("team_id"))
    {
        if !can_assign_issue(tx, team, assignee, &after).map_err(&db)? {
            return fail(m, "a restricted team's issues can only be assigned to its members or people the issue is shared with");
        }
        // Suspension keeps past work attributed. Only a new assignment needs an active account.
        if data.contains_key("assignee_id")
            && before.as_ref().and_then(|row| row["assignee_id"].as_str()) != Some(assignee)
            && tx.query_row("SELECT EXISTS(SELECT 1 FROM users WHERE id = ?1 AND active = 0)", [assignee], |r| r.get::<_, bool>(0)).map_err(&db)?
        {
            return fail(m, "you can't assign an issue to a suspended account");
        }
    }
    // Following needs the follower to see the issue, whoever asks (owners and admins included):
    // otherwise an outsider would be told about an issue they cannot open.
    if entity.name == "issue_subscriptions" && m.kind == "create" {
        let follower = after["user_id"].as_str().filter(|u| !u.is_empty()).unwrap_or(ctx.actor_id);
        if !user_sees_issue(tx, follower, after["issue_id"].as_str().unwrap_or_default()).map_err(&db)? {
            return fail(m, "that person cannot see this issue, so they cannot follow it");
        }
    }
    // Team owners (teams.rs) switch their own team too.
    if entity.name == "teams" && m.kind == "update" && data.contains_key("private") && !access.admin && !access.owned.contains(&m.id) {
        return fail(m, "only admins and team owners can make a team private or public");
    }
    Ok(())
}

/// Evaluate the proposed parent, so moving an issue and assigning it in one write
/// cannot use a share from the old tree. A share never grants the whole team.
pub(crate) fn can_assign_issue(conn: &Connection, team: &str, user: &str, issue: &Json) -> rusqlite::Result<bool> {
    if !team_is_private(conn, team)? && crate::auth::role_of(conn, user)?.as_deref() != Some("guest") {
        return Ok(true);
    }
    if is_team_member(conn, team, user)? {
        return Ok(true);
    }
    let id = issue["id"].as_str().unwrap_or_default();
    let parent = issue["parent_id"].as_str();
    // Look up just this person's grants along this path, including in bulk updates.
    conn.query_row(
        "WITH RECURSIVE path(id, depth) AS (
            SELECT ?1, 0 UNION ALL SELECT ?2, 1 WHERE ?2 IS NOT NULL
            UNION ALL SELECT i.parent_id, p.depth + 1 FROM path p JOIN issues i ON i.id = p.id
                WHERE p.depth BETWEEN 1 AND 63 AND i.parent_id IS NOT NULL
         ) SELECT EXISTS(SELECT 1 FROM path p JOIN issue_shares s ON s.issue_id = p.id WHERE s.user_id = ?3)",
        params![id, parent, user], |r| r.get(0),
    )
}

/// Whether person `user` can see issue `issue_id` (system users act for the server and see
/// everything). Used before anyone follows or is notified about an issue.
pub(crate) fn user_sees_issue(conn: &Connection, user: &str, issue_id: &str) -> rusqlite::Result<bool> {
    let access = Access::for_user(conn, user)?;
    if access.sees_all() {
        return Ok(true);
    }
    let scope = Resolver::new(conn).of_issue(Some(issue_id))?;
    Ok(access.sees(&scope))
}

/// After a write: keep replicas in step with who may now see what.
pub(crate) fn after_write(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, m: &Mutation, entity: &Entity, before: Option<&Json>) -> rusqlite::Result<()> {
    crate::audit::after_write(tx, ctx, m, entity, before)?;
    let after = read_row(tx, entity, &m.id)?;
    match entity.name {
        "teams" => {
            let was = before.and_then(|b| b["private"].as_bool()).unwrap_or(false);
            let now = after.as_ref().and_then(|a| a["private"].as_bool()).unwrap_or(false);
            if before.is_some() && after.is_some() && was != now {
                if now {
                    drop_outsiders(tx, ctx, &m.id, m.mutation_id.as_deref())?;
                }
                // Initiatives under one this team leads: who may read their `parent_id` changed.
                crate::initiative_tree::rerecord_children_of_led(tx, ctx, &m.id, m.mutation_id.as_deref())?;
                let changes = people(tx)?
                    .into_iter()
                    .map(|u| {
                        let after = Access::for_user(tx, &u)?;
                        let mut before = after.clone();
                        // Before the switch: public → everyone not a guest saw it; private → members did.
                        if now {
                            if !after.guest {
                                before.teams.insert(m.id.clone());
                            }
                        } else if !is_team_member(tx, &m.id, &u)? {
                            before.teams.remove(&m.id);
                        }
                        refresh_hidden(tx, &mut before)?;
                        Ok((u, before, after))
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                resync_users(tx, ctx, changes)?;
                // After the people who lost the team dropped its rows.
                if now {
                    crate::agent_teams::drop_outsiders(tx, ctx, &m.id, m.mutation_id.as_deref())?;
                    crate::agent_delegate::drop_outsiders(tx, ctx, &m.id, m.mutation_id.as_deref())?;
                }
            }
            // Deleting or restoring a team hides or shows its issues to everyone (teams.rs).
            let was_deleted = before.is_some_and(|b| b["deleted_at"].is_string());
            let now_deleted = after.as_ref().is_some_and(|a| a["deleted_at"].is_string());
            if before.is_some() && after.is_some() && was_deleted != now_deleted {
                let changes = people(tx)?
                    .into_iter()
                    .map(|u| {
                        let after = Access::for_user(tx, &u)?;
                        let mut before = after.clone();
                        if crate::teams::saw_before_delete_toggle(tx, &after, &m.id, now_deleted)? {
                            before.teams.insert(m.id.clone());
                        } else {
                            before.teams.remove(&m.id);
                        }
                        refresh_hidden(tx, &mut before)?;
                        Ok((u, before, after))
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                resync_users(tx, ctx, changes)?;
            }
        }
        "team_members" => {
            let row = after.as_ref().or(before);
            let (Some(team), Some(user)) = (row.and_then(|r| r["team_id"].as_str()), row.and_then(|r| r["user_id"].as_str())) else { return Ok(()) };
            let (team, user) = (team.to_string(), user.to_string());
            if tx.query_row("SELECT COUNT(*) FROM teams WHERE id = ?1", [&team], |r| r.get::<_, i64>(0))? == 0 {
                return Ok(()); // the team itself is being deleted
            }
            let now = Access::for_user(tx, &user)?;
            let mut then = now.clone();
            // Ownership changes what a person sees only of a deleted team's row.
            let was_owner = before.is_some_and(|b| b["role"].as_str() == Some("owner"));
            if was_owner {
                then.owned.insert(team.clone());
            } else {
                then.owned.remove(&team);
            }
            let private = team_is_private(tx, &team)?;
            if m.kind == "update" {
                // A role change: membership itself is unchanged.
            } else if private || now.guest {
                if after.is_some() {
                    then.teams.remove(&team);
                } else {
                    then.teams.insert(team.clone());
                }
            }
            refresh_hidden(tx, &mut then)?;
            let lost = !now.sees_team(&team);
            resync_users(tx, ctx, vec![(user, then, now)])?;
            if lost {
                crate::agent_teams::drop_outsiders(tx, ctx, &team, m.mutation_id.as_deref())?;
                crate::agent_delegate::drop_outsiders(tx, ctx, &team, m.mutation_id.as_deref())?;
            }
        }
        "issues" => {
            let (Some(b), Some(a)) = (before, after.as_ref()) else { return Ok(()) };
            let (old, new) = (b["team_id"].as_str().unwrap_or_default(), a["team_id"].as_str().unwrap_or_default());
            if old != new {
                moved_issue(tx, ctx, &m.id, old, new)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn refresh_hidden(conn: &Connection, a: &mut Access) -> rusqlite::Result<()> {
    let total: i64 = conn.query_row("SELECT COUNT(*) FROM teams", [], |r| r.get(0))?;
    a.hidden = (a.teams.len() as i64) < total;
    Ok(())
}

/// Every active person.
pub(crate) fn people(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    conn.prepare_cached("SELECT id FROM users WHERE kind = 'person' AND active = 1 ORDER BY created_at")?.query_map([], |r| r.get(0))?.collect()
}

/// A team turned private: people outside it are unassigned from its issues and unsubscribed
/// from them and their threads.
fn drop_outsiders(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, team: &str, mid: Option<&str>) -> rusqlite::Result<()> {
    let outside = "NOT IN (SELECT user_id FROM team_members WHERE team_id = ?1)";
    let issues: Vec<String> = tx
        .prepare(&format!("SELECT id FROM issues WHERE team_id = ?1 AND assignee_id IS NOT NULL AND assignee_id {outside}"))?
        .query_map([team], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let shares = crate::issue_sharing::Shares::load(tx)?;
    for id in issues {
        let recipients = shares.of_issue(&id);
        if !recipients.is_empty() {
            let assignee: String = tx.query_row("SELECT assignee_id FROM issues WHERE id = ?1", [&id], |r| r.get(0))?;
            if recipients.contains(&assignee) { continue }
        }
        tx.execute("UPDATE issues SET assignee_id = NULL, updated_at = ?2 WHERE id = ?1", params![id, ctx.ts])?;
        crate::store::record(tx, ctx, &schema::ISSUES, &id, mid)?;
    }
    let subs: Vec<String> = tx
        .prepare(&format!("SELECT s.id FROM issue_subscriptions s JOIN issues i ON i.id = s.issue_id WHERE i.team_id = ?1 AND s.user_id {outside}"))?
        .query_map([team], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in subs {
        crate::store::delete_cascading(tx, ctx, &schema::ISSUE_SUBSCRIPTIONS, &id, mid)?;
    }
    let threads: Vec<String> = tx
        .prepare(&format!(
            "SELECT s.id FROM thread_subscriptions s JOIN comments c ON c.id = s.comment_id JOIN issues i ON i.id = c.issue_id \
             WHERE i.team_id = ?1 AND s.user_id {outside}"
        ))?
        .query_map([team], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in threads {
        crate::store::delete_cascading(tx, ctx, &schema::THREAD_SUBSCRIPTIONS, &id, mid)?;
    }
    Ok(())
}

/// The rows that hang off an issue: (entity, id).
fn issue_children(conn: &Connection, issue: &str) -> rusqlite::Result<Vec<(&'static Entity, String)>> {
    let mut out = vec![];
    for (e, sql) in [
        (&schema::COMMENTS, "SELECT id FROM comments WHERE issue_id = ?1 ORDER BY created_at"),
        (&schema::ATTACHMENTS, "SELECT id FROM attachments WHERE issue_id = ?1"),
        (&schema::ISSUE_SUBSCRIPTIONS, "SELECT id FROM issue_subscriptions WHERE issue_id = ?1"),
        (&schema::ISSUE_RELATIONS, "SELECT id FROM issue_relations WHERE issue_id = ?1"),
        (&schema::THREAD_SUBSCRIPTIONS, "SELECT s.id FROM thread_subscriptions s JOIN comments c ON c.id = s.comment_id WHERE c.issue_id = ?1"),
        (&crate::asks::ASKS, "SELECT id FROM asks WHERE issue_id = ?1"),
    ] {
        let ids: Vec<String> = conn.prepare(sql)?.query_map([issue], |r| r.get(0))?.collect::<Result<_, _>>()?;
        out.extend(ids.into_iter().map(|id| (e, id)));
    }
    Ok(out)
}

/// An issue moved to another team: its rows get ops in the new scope, and people who saw the
/// old team but not the new one drop the issue and everything under it.
fn moved_issue(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, issue: &str, old: &str, new: &str) -> rusqlite::Result<()> {
    let children = issue_children(tx, issue)?;
    for (e, id) in &children {
        crate::store::record(tx, ctx, e, id, None)?;
    }
    for u in people(tx)? {
        let a = Access::for_user(tx, &u)?;
        if a.sees_team(old) && !a.sees_team(new) {
            for (e, id) in children.iter().rev() {
                crate::store::push_access_op(tx, ctx, e, id, None, &u)?;
            }
            crate::store::push_access_op(tx, ctx, &schema::ISSUES, issue, None, &u)?;
        }
    }
    Ok(())
}

/// Entities whose rows a change of access may redact differently while they stay visible.
const REREAD: &[&str] = &["initiatives", "intake_channels", "dashboards", "dashboard_tiles"];

/// Initiatives led by a private team that isn't deleted (their scope is that team's members,
/// `initiative_tree::lead_scope`): initiative id → team id.
fn private_leads(conn: &Connection) -> rusqlite::Result<HashMap<String, String>> {
    // A database still being migrated may have no initiatives yet: none are led by anyone.
    let Ok(mut stmt) = conn.prepare_cached("SELECT i.id, t.id FROM initiatives i JOIN teams t ON t.id = i.lead_team_id WHERE t.private = 1 AND t.deleted_at IS NULL") else {
        return Ok(HashMap::new());
    };
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
}

/// Send each person the rows they gained (upserts) and lost (deletes) between two accesses.
/// The ops go to that person only.
pub(crate) fn resync_users(tx: &Transaction<'_>, ctx: &mut Ctx<'_>, changes: Vec<(String, Access, Access)>) -> rusqlite::Result<()> {
    let changes: Vec<_> = changes.into_iter().filter(|(_, b, a)| b != a).collect();
    if changes.is_empty() {
        return Ok(());
    }
    let mut r = Resolver::new(tx);
    let mut gained: Vec<(&Entity, Json, &str)> = vec![];
    let mut lost: Vec<(&Entity, String, &str)> = vec![];
    for e in schema::ENTITIES {
        for row in read_all(tx, e)? {
            let scope = r.scope(e.name, &row)?;
            let audience = audience_of(e.name, &row);
            for (u, before, after) in &changes {
                if audience.as_deref().is_some_and(|a| a != u) {
                    continue;
                }
                match (before.sees(&scope), after.sees(&scope)) {
                    (false, true) => gained.push((e, row.clone(), u)),
                    (true, false) => lost.push((e, row["id"].as_str().unwrap_or_default().to_string(), u)),
                    // Still seen, but read differently (an initiative's parent came into or out
                    // of sight): send it again.
                    (true, true) if REREAD.contains(&e.name) && before.redact(e.name, row.clone()) != after.redact(e.name, row.clone()) => gained.push((e, row.clone(), u)),
                    _ => {}
                }
            }
        }
    }
    // Parents first for upserts, children first for deletes (`ENTITIES` is in parent order).
    for (e, row, u) in gained {
        let id = row["id"].as_str().unwrap_or_default().to_string();
        crate::store::push_access_op(tx, ctx, e, &id, Some(row), u)?;
    }
    for (e, id, u) in lost.into_iter().rev() {
        crate::store::push_access_op(tx, ctx, e, &id, None, u)?;
    }
    Ok(())
}

/// The access a person has now, for code that changes it and then calls [`resync_users`].
pub(crate) fn snapshot(conn: &Connection, user: &str) -> rusqlite::Result<Access> {
    let mut a = Access::for_user(conn, user)?;
    // A suspended person sees nothing; keep their snapshot comparable either way.
    if crate::auth::role_of(conn, user)?.is_none() {
        a.teams.clear();
        a.guest = true;
    }
    Ok(a)
}

/// The rows of `entity` that `access` may see, read with `clause`.
pub fn rows_for(conn: &Connection, access: &Access, entity: &Entity, clause: &str, p: impl rusqlite::Params) -> rusqlite::Result<Vec<Json>> {
    let rows = crate::compat::db::rows(conn, entity, clause, p)?;
    access.filter_rows(conn, entity.name, rows)
}
