//! Entity definitions shared by the store, the API and the sync protocol.
//!
//! Every syncable table is described here once. The store uses this to validate
//! mutations generically, so adding an entity is mostly adding a spec and a migration.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Int,
    Real,
    /// Stored as TEXT, exchanged as a JSON value (arrays/objects).
    Json,
    /// Stored as INTEGER 0/1, exchanged as a JSON boolean.
    Bool,
}

#[derive(Debug)]
pub struct Field {
    pub name: &'static str,
    pub kind: Kind,
    /// Clients may set this field in create/update mutations.
    pub writable: bool,
    /// A create mutation must include this field.
    pub required: bool,
}

#[derive(Debug)]
pub struct Entity {
    pub name: &'static str,
    pub fields: &'static [Field],
}

impl Entity {
    pub fn field(&self, name: &str) -> Option<&'static Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    pub fn is_json(&self, column: &str) -> bool {
        self.field(column).is_some_and(|f| f.kind == Kind::Json)
    }
}

pub(crate) const fn w(name: &'static str, kind: Kind) -> Field {
    Field { name, kind, writable: true, required: false }
}
pub(crate) const fn req(name: &'static str, kind: Kind) -> Field {
    Field { name, kind, writable: true, required: true }
}
pub(crate) const fn ro(name: &'static str, kind: Kind) -> Field {
    Field { name, kind, writable: false, required: false }
}

use Kind::*;

pub static USERS: Entity = Entity {
    name: "users",
    fields: &[
        req("name", Text),
        // Changed only by confirming both addresses (account.rs), never by sync.
        ro("email", Text),
        w("color", Text),
        // Your own profile (account.rs): a unique lower-case handle and an uploaded picture.
        w("handle", Text),
        w("avatar_url", Text),
        ro("created_at", Text),
        ro("kind", Text),
        // Membership (auth.rs): changed only through the admin endpoint, never by sync.
        ro("role", Text),
        ro("active", Bool),
        // Set when someone leaves or is removed from the workspace (auth.rs).
        ro("departed_at", Text),
        // Away until then (rules.rs): triage duty's round robin skips you meanwhile.
        w("away_until", Text),
        // An installed agent app's user (agent_apps/): `{teams, client_id}`, else null.
        ro("agent", Json),
    ],
};

/// A user's membership of a team (auth.rs checks who may add and remove them).
pub static TEAM_MEMBERS: Entity = Entity {
    name: "team_members",
    // `role`: member or owner (teams.rs).
    fields: &[req("team_id", Text), w("user_id", Text), ro("created_at", Text), w("role", Text)],
};

pub static TEAMS: Entity = Entity {
    name: "teams",
    fields: &[
        req("key", Text),
        req("name", Text),
        w("color", Text),
        // A symbol name or one emoji, as for projects.
        w("icon", Text),
        // What the team is for: a problem, a part of the product, a role.
        w("description", Text),
        ro("issue_seq", Int),
        ro("created_at", Text),
        w("timezone", Text),
        w("cycles_enabled", Bool),
        // Someone switched cycles off on purpose (cycles.rs): the apps then hide the Cycles page.
        // A team that never had cycles keeps it, with a prompt to start.
        ro("cycles_off", Bool),
        w("cycle_duration_weeks", Int),
        w("cycle_start_day", Int),
        w("cycle_cooldown_weeks", Int),
        w("upcoming_cycle_count", Int),
        w("verbose_history", Bool),
        ro("previous_keys", Json),
        w("github_pr_states", Json),
        // Workflow and estimates (workflow.rs).
        w("default_state_id", Text),
        w("estimates_enabled", Bool),
        w("estimate_scale", Text),
        w("estimate_extended", Bool),
        w("estimate_allow_zero", Bool),
        w("estimate_blank_as_one", Bool),
        // Numbers this team's projects (`projects.identifier`, P-KEY-n).
        ro("project_seq", Int),
        // Private teams (access.rs): only members see their issues. Admins switch it.
        w("private", Bool),
        // The directory group whose members this team's are while SCIM is on (identity/scim.rs,
        // SEC-14): set by the server; the apps hide Join and Leave while it is set.
        ro("idp_group", Text),
        // Parent/child status sync (relations.rs).
        w("auto_close_parent", Bool),
        w("auto_close_children", Bool),
        // Cycles (cycles.rs): the first start date, auto-add rules and late completion credit.
        w("cycle_first_start", Text),
        w("cycle_auto_add_started", Bool),
        w("cycle_auto_add_completed", Bool),
        w("cycle_auto_add_existing", Text),
        w("cycle_late_credit", Bool),
        // Triage duty (triage_duty.rs): who is on it, and the on-call schedule that sets it.
        w("triage_owner_ids", Json),
        w("triage_schedule", Text),
        // Triage responsibility and SLAs (rules.rs): assign the person on duty (in turn) or alert
        // everyone on duty, who was assigned last, and the team's SLA settings.
        w("triage_duty_mode", Text),
        ro("triage_rotation_last", Text),
        w("sla_enabled", Bool),
        w("sla_work_week", Text),
        w("sla_start_at_creation", Bool),
        // The triage queue (triage.rs): on or off (adds or removes the triage status), and
        // whether an issue needs a priority before it leaves triage.
        w("triage_enabled", Bool),
        w("triage_require_priority", Bool),
        // ISS-30: an AI recap is written when a thread on the team's issues is resolved.
        w("resolved_thread_summaries", Bool),
        // Issue templates (templates.rs): applied to new issues by team members and by others.
        w("default_template_id", Text),
        w("nonmember_template_id", Text),
        // Team owners' settings (teams.rs): who joins, whether members manage membership,
        // owner-only configuration, and retiring or deleting the team.
        w("join_policy", Text),
        w("members_manage", Bool),
        w("owner_only_config", Bool),
        // Who creates, changes and deletes the team's automations and shared agent skills:
        // `members` or `owners` (automations/mod.rs, MEM-12).
        w("automation_management", Text),
        w("skill_management", Text),
        // Who edits team labels, team templates and the team's pinned (shared) views:
        // `members` or `owners` (teams.rs, MEM-11); and who may share single issues with people
        // outside the team: `off`, `owners` or `members` (issue_sharing.rs, TEAM-17, MEM-15).
        w("label_management", Text),
        w("template_management", Text),
        w("view_management", Text),
        w("issue_sharing", Text),
        w("retired_at", Text),
        w("deleted_at", Text),
        // Issue lifecycle (lifecycle.rs): close idle open issues and archive finished ones after
        // this many 30-day months (auto-close 0: off; auto-archive is always on, 1/3/6/9/12,
        // default 6), and the closed status auto-close uses.
        w("auto_close_months", Int),
        w("auto_close_state_id", Text),
        w("auto_archive_months", Int),
        // Project templates (project_templates.rs): the one "New project" starts from here.
        w("default_project_template_id", Text),
        // Replaced by `skill_management` (moved over once on upgrade, `agent::skills::migrate`);
        // kept read-only so older replicas still decode, never written.
        ro("agent_skills_owner_only", Bool),
        // Its own project statuses instead of the workspace's (project_taxonomy.rs).
        w("project_statuses_custom", Bool),
        // Sub-teams (subteams.rs): the parent team, whether its workflow and estimates are the
        // parent's, who finds it under a private parent (`restricted` or `private`), and the
        // nest plan, a command that is never stored.
        w("parent_team_id", Text),
        w("inherit_workflow", Bool),
        w("inherit_estimates", Bool),
        w("subteam_access", Text),
        w("nest_plan", Json),
        // How many people are in the team, kept by triggers (`teams::migrate`). People who find a
        // restricted sub-team without being in it see the number, not the members.
        ro("member_count", Int),
    ],
};

pub static WORKFLOW_STATES: Entity = Entity {
    name: "workflow_states",
    fields: &[
        req("team_id", Text),
        req("name", Text),
        req("type", Text),
        w("color", Text),
        w("position", Real),
        w("description", Text),
        // The reserved Duplicate status: set by the server, never by clients.
        ro("locked", Bool),
        // The parent team's status this one mirrors (subteams.rs), for a sub-team that uses its
        // parent's workflow.
        ro("inherited_from", Text),
    ],
};

pub static LABELS: Entity = Entity {
    name: "labels",
    fields: &[
        w("team_id", Text),
        req("name", Text),
        w("color", Text),
        // labels.rs: groups (one level, single- or multi-pick), descriptions and archiving.
        w("description", Text),
        w("parent_id", Text),
        w("is_group", Bool),
        w("exclusive", Bool),
        w("archived_at", Text),
        ro("created_at", Text),
        // A command, not a column: `{"merge_into": <label id>}` moves this label's issues to that
        // label and deletes this one (labels.rs). Never stored, so rows never carry it.
        w("merge_into", Text),
    ],
};

pub static ISSUES: Entity = Entity {
    name: "issues",
    fields: &[
        req("team_id", Text),
        ro("number", Int),
        req("title", Text),
        w("description", Text),
        w("state_id", Text),
        w("priority", Int),
        w("assignee_id", Text),
        ro("creator_id", Text),
        w("estimate", Int),
        w("due_date", Text),
        w("parent_id", Text),
        w("label_ids", Json),
        w("sort_order", Real),
        // Shared rank inside priority-ordered views (dragging there writes it); defaults to
        // `sort_order` on create. Ties within one priority fall back to `sort_order`.
        w("priority_sort_order", Real),
        ro("created_at", Text),
        ro("updated_at", Text),
        ro("started_at", Text),
        ro("completed_at", Text),
        ro("canceled_at", Text),
        w("archived_at", Text),
        w("cycle_id", Text),
        w("project_id", Text),
        w("milestone_id", Text),
        // When the issue joined its current cycle (cycles.rs); later than the cycle's start
        // means it was added after the cycle began.
        ro("cycle_added_at", Text),
        // `{name, icon_url}`: an installed app filed this for an outside person (`createAsUser`).
        ro("created_as", Json),
        // `{client_id, name, icon_url}`: the OAuth app a person filed this through (their grant,
        // not an `actor=app` install), so activity reads "created the issue via <app>"
        // (`store::Ctx::via`, set in the create itself).
        ro("created_via", Json),
        // The creator's agent that filed it (agent_identity.rs).
        ro("agent_id", Text),
        // Provenance (templates.rs): the template that made it (kept after the template is
        // deleted) and where it came in (`ISSUE_SOURCES`). Set on create only.
        w("template_id", Text),
        w("source", Text),
        // Assigned to someone invited who has not joined yet (invite_assign.rs).
        w("pending_assignee_email", Text),
        // Triage (triage.rs): hidden from the queue until then, or until new activity; and who
        // snoozed it. `merge_into` is a command, never stored: mark this a duplicate of that
        // issue and move its attachments there.
        w("snoozed_until", Text),
        ro("snoozed_by", Text),
        w("merge_into", Text),
        // Lifecycle (lifecycle.rs): in the trash since then (purged 30 days later), the
        // identifiers it had in teams it moved away from, and the recurring series it came from.
        w("trashed_at", Text),
        ro("previous_identifiers", Json),
        ro("recurring_id", Text),
        // SLA (rules.rs): set by a team's SLA rules, or by hand through `sla_breaches_at`
        // (`sla_rule_id` "manual"). Risk thresholds are fixed when the SLA is applied.
        ro("sla_started_at", Text),
        w("sla_breaches_at", Text),
        ro("sla_medium_risk_at", Text),
        ro("sla_high_risk_at", Text),
        ro("sla_rule_id", Text),
        // The agent working on the issue while a person stays assignee (agent_apps/).
        w("delegate_id", Text),
        // Or one of a person's own agents (agent_delegate.rs). At most one of the two is set.
        w("delegate_agent_id", Text),
    ],
};

/// A comment on exactly one target: an issue or a project update (`targets::COMMENT_TARGETS`).
pub static COMMENTS: Entity = Entity {
    name: "comments",
    fields: &[
        w("issue_id", Text),
        ro("user_id", Text),
        req("body", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
        w("parent_id", Text),
        // `{name, icon_url}`: an installed app wrote this for an outside person (`createAsUser`).
        ro("created_as", Json),
        w("project_update_id", Text),
        // Discussions (initiatives.rs): a thread on a project or an initiative, a comment on an
        // initiative update, and a resolved thread (who resolved it is set by the server).
        w("project_id", Text),
        w("initiative_id", Text),
        w("initiative_update_id", Text),
        w("resolved_at", Text),
        ro("resolved_by", Text),
        // Resolved threads and inline comments (comments.rs): only on a top-level comment.
        w("resolving_comment_id", Text),
        // ISS-30: the recap of a resolved thread, when its team asks for one
        // (`{status: pending|ready|failed, text?, model?, error?, at?}`, thread_summaries.rs).
        ro("thread_summary", Json),
        w("anchor_quote", Text),
        w("anchor_offset", Int),
        // A comment on a page (documents.rs).
        w("document_id", Text),
        // The author's agent that wrote it (agent_identity.rs), and `{agent_id}` when the text
        // was last changed by someone else on the author's side (null: by the person).
        ro("agent_id", Text),
        ro("edited_by", Json),
        ro("resolved_by_agent_id", Text),
    ],
};

/// A workspace's own emoji (comments.rs): an image an admin uploaded through `/api/files`,
/// used as `:name:` in reactions and text.
pub static CUSTOM_EMOJI: Entity = Entity {
    name: "custom_emoji",
    fields: &[req("name", Text), req("file_id", Text), ro("url", Text), ro("creator_id", Text), ro("created_at", Text)],
};

pub static CYCLES: Entity = Entity {
    name: "cycles",
    fields: &[
        w("archived_at", Text),
        ro("updated_at", Text),
        req("team_id", Text),
        ro("number", Int),
        w("name", Text),
        req("starts_at", Text),
        req("ends_at", Text),
        ro("completed_at", Text),
        ro("created_at", Text),
        w("description", Text),
    ],
};

/// One day of a cycle's progress (cycles.rs): scope, started and completed work, in points
/// when the team estimates and in issues otherwise. Written only by the server; frozen once
/// the cycle completes.
pub static CYCLE_SNAPSHOTS: Entity = Entity {
    name: "cycle_snapshots",
    fields: &[
        ro("cycle_id", Text),
        ro("team_id", Text),
        ro("day", Text),
        ro("scope", Real),
        ro("started", Real),
        ro("completed", Real),
        ro("unit", Text),
        ro("updated_at", Text),
    ],
};

pub static PROJECTS: Entity = Entity {
    name: "projects",
    fields: &[
        req("name", Text),
        w("description", Text),
        // One line under the name (projects::check_summary).
        w("summary", Text),
        w("icon", Text),
        w("color", Text),
        w("status", Text),
        w("lead_id", Text),
        w("team_ids", Json),
        w("start_date", Text),
        w("target_date", Text),
        w("sort_order", Real),
        ro("created_at", Text),
        ro("updated_at", Text),
        ro("completed_at", Text),
        ro("canceled_at", Text),
        w("label_ids", Json),
        // projects.rs: identifier, priority, lead team, members, fuzzy dates, soft delete.
        ro("identifier", Text),
        ro("creator_id", Text),
        w("lead_team_id", Text),
        w("priority", Int),
        w("member_ids", Json),
        // agent_instructions.rs: agents that joined, and the AGENTS.md they get.
        w("agent_ids", Json),
        w("agent_instructions", Text),
        w("start_date_resolution", Text),
        w("target_date_resolution", Text),
        w("deleted_at", Text),
        // project_updates.rs: the latest update's health and time, staleness against the reminder
        // schedule (null: none applies, "current", "overdue", "missing"), and this project's own
        // schedule (null: the workspace's; {"weeks": 0}: never; {"weeks", "day", "hour"}: its own).
        ro("health", Text),
        ro("last_update_at", Text),
        ro("update_staleness", Text),
        w("update_schedule", Json),
        ro("update_reminded_at", Text),
        ro("update_nudged_at", Text),
        // Led by someone invited who has not joined yet (invite_assign.rs).
        w("pending_lead_email", Text),
        // Archived (projects.rs): the tick archives closed projects after the lead team's
        // auto-archive period; clients can only clear it (restore).
        w("archived_at", Text),
        ro("auto_archived_at", Text),
        // The project template that made it (project_templates.rs); fixed at create.
        w("template_id", Text),
        // Its status in the project's set (project_taxonomy.rs); `status` is that status's type.
        w("status_id", Text),
    ],
};

/// A status report on a project (project_updates.rs): health, Markdown body (files embed through
/// `/api/files`), and what changed since the previous update. Only the author edits it.
pub static PROJECT_UPDATES: Entity = Entity {
    name: "project_updates",
    fields: &[
        req("project_id", Text),
        ro("user_id", Text),
        w("health", Text),
        w("body", Text),
        ro("snapshot", Json),
        ro("diff", Json),
        ro("created_at", Text),
        ro("updated_at", Text),
        ro("edited_at", Text),
        ro("agent_id", Text),
    ],
};

/// Following a project: inbox alerts on new issues, description edits, closure and updates.
pub static PROJECT_SUBSCRIPTIONS: Entity = Entity {
    name: "project_subscriptions",
    fields: &[req("project_id", Text), w("user_id", Text), ro("created_at", Text)],
};

/// One person's emoji on one target (`targets::REACTION_TARGETS`): an issue, a comment or a
/// project update. Any Unicode emoji; one row per (person, target, emoji).
pub static REACTIONS: Entity = Entity {
    name: "reactions",
    fields: &[
        req("emoji", Text),
        ro("user_id", Text),
        w("issue_id", Text),
        w("comment_id", Text),
        w("project_update_id", Text),
        ro("created_at", Text),
        w("initiative_update_id", Text),
    ],
};

pub static VIEWS: Entity = Entity {
    name: "views",
    fields: &[
        req("name", Text),
        w("description", Text),
        w("icon", Text),
        w("color", Text),
        w("team_id", Text),
        // Defaults to the creator; reassignable on a shared view (saved_views.rs).
        w("owner_id", Text),
        w("shared", Bool),
        w("filters", Json),
        w("display", Json),
        ro("created_at", Text),
        ro("updated_at", Text),
        // View tabs (project_page.rs): "issues" or "projects"; a project's tab; a tab on the
        // workspace Projects page; the order of a page's tabs.
        w("kind", Text),
        w("project_id", Text),
        w("pinned", Bool),
        w("sort_order", Real),
        // A view on an initiative (VIEW-09; project_page.rs): visible like the initiative.
        w("initiative_id", Text),
    ],
};

/// Private to `user_id`: following a saved view, to hear when issues enter it or close in it
/// (saved_views.rs).
pub static VIEW_SUBSCRIPTIONS: Entity = Entity {
    name: "view_subscriptions",
    fields: &[req("view_id", Text), w("user_id", Text), ro("created_at", Text)],
};

/// Display options for one view key (`team/<id>`, `view/<id>`, `mine/assigned`, …; the
/// client's `AppModel.viewKey`). With `user_id`: that person's own tweaks, private to them.
/// Without: the workspace default everyone starts from (saved_views.rs).
pub static VIEW_PREFERENCES: Entity = Entity {
    name: "view_preferences",
    fields: &[w("user_id", Text), req("view_key", Text), w("display", Json), ro("created_at", Text), ro("updated_at", Text)],
};

pub static ISSUE_SUBSCRIPTIONS: Entity = Entity {
    name: "issue_subscriptions",
    fields: &[req("issue_id", Text), w("user_id", Text), ro("created_at", Text)],
};

pub static ATTACHMENTS: Entity = Entity {
    name: "attachments",
    fields: &[
        req("issue_id", Text),
        req("kind", Text),
        w("title", Text),
        w("subtitle", Text),
        w("url", Text),
        w("file_id", Text),
        w("metadata", Json),
        ro("creator_id", Text),
        ro("created_at", Text),
        // An http(s) icon an integration shows beside the attachment.
        w("icon_url", Text),
        // The product an external link points into, and the record's id there (external_links.rs).
        w("source", Text),
        w("external_id", Text),
    ],
};

/// A GitHub App installation and the repositories it covers. Written only by the GitHub
/// connector (`github.rs`); clients read it.
pub static GITHUB_INSTALLATIONS: Entity = Entity {
    name: "github_installations",
    fields: &[
        ro("installation_id", Int),
        ro("account_login", Text),
        ro("account_type", Text),
        ro("repository_selection", Text),
        ro("repositories", Json),
        ro("suspended_at", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
        // Which GitHub the installation is on: github.com, a ghe.com domain or a GitHub
        // Enterprise Server host (github_app.rs). Null on rows from before: github.com.
        ro("host", Text),
    ],
};

/// Private to `user_id`: never sent to anyone else (see `store::audience_of`).
pub static NOTIFICATIONS: Entity = Entity {
    name: "notifications",
    fields: &[
        ro("user_id", Text),
        ro("actor_id", Text),
        ro("kind", Text),
        ro("issue_id", Text),
        ro("comment_id", Text),
        ro("data", Json),
        // Notifications about a project or a project update (project_updates.rs).
        ro("project_id", Text),
        ro("project_update_id", Text),
        ro("created_at", Text),
        w("read_at", Text),
        // Notifications about an initiative or an initiative update (initiatives.rs).
        ro("initiative_id", Text),
        ro("initiative_update_id", Text),
        w("snoozed_until", Text),
        w("deleted_at", Text),
        // Notifications about a page (documents.rs).
        ro("document_id", Text),
        // The actor's agent that did it (agent_identity.rs).
        ro("agent_id", Text),
    ],
};

/// A link between two issues. `blocks`: `issue_id` blocks `related_issue_id`; `duplicate`:
/// `issue_id` is a duplicate of `related_issue_id`; `related`: undirected.
pub static ISSUE_RELATIONS: Entity = Entity {
    name: "issue_relations",
    fields: &[req("issue_id", Text), req("related_issue_id", Text), req("type", Text), ro("creator_id", Text), ro("created_at", Text)],
};

/// A checkpoint inside a project. Issues of the project point at it with `milestone_id`.
pub static MILESTONES: Entity = Entity {
    name: "milestones",
    fields: &[req("project_id", Text), req("name", Text), w("description", Text), w("target_date", Text), w("sort_order", Real), ro("created_at", Text)],
};

/// A project resource: a labelled URL shown on the project page.
pub static PROJECT_LINKS: Entity = Entity {
    name: "project_links",
    // On a project or (documents.rs) an initiative: exactly one of the two.
    fields: &[w("project_id", Text), w("label", Text), req("url", Text), w("sort_order", Real), ro("created_at", Text), w("initiative_id", Text)],
};

/// Workspace-wide labels for projects (`projects.label_ids`), separate from issue labels.
pub static PROJECT_LABELS: Entity = Entity {
    name: "project_labels",
    fields: &[
        req("name", Text),
        w("color", Text),
        ro("created_at", Text),
        // Groups, descriptions and team labels (project_taxonomy.rs).
        w("description", Text),
        w("parent_id", Text),
        w("is_group", Bool),
        w("exclusive", Bool),
        w("team_id", Text),
    ],
};

/// Private to `user_id`: a sidebar shortcut to an issue, project, view, cycle, team, label,
/// customer, document, initiative, dashboard, release, pull request or a built-in page
/// (`target_id` such as "inbox", "mine" or "team:<id>:active"), or a named folder of them
/// (`kind` "folder", `target_id` its own id, `name`). `folder_id` files a favorite into one
/// of its owner's folders (keyboard_nav.rs).
pub static FAVORITES: Entity = Entity {
    name: "favorites",
    fields: &[
        w("user_id", Text),
        req("kind", Text),
        req("target_id", Text),
        w("sort_order", Real),
        w("folder_id", Text),
        w("name", Text),
        ro("created_at", Text),
    ],
};

/// Private to `user_id`: following one reply thread (`comment_id` is its top-level comment).
pub static THREAD_SUBSCRIPTIONS: Entity = Entity {
    name: "thread_subscriptions",
    fields: &[req("comment_id", Text), w("user_id", Text), ro("created_at", Text)],
};

/// Private to `user_id`: one personal setting (`key`) that follows its owner to every device,
/// such as the sub-issue list options (`sub_issue_list`). `value` is the client's JSON.
pub static USER_PREFERENCES: Entity = Entity {
    name: "user_preferences",
    fields: &[w("user_id", Text), req("key", Text), w("value", Json), ro("created_at", Text), ro("updated_at", Text)],
};

/// An issue template (templates.rs): workspace-wide (`team_id` null) or one team's. `fields`
/// holds issue presets, `children` sub-issues created with it, `form` the inputs of a form
/// template (`kind` "form").
pub static TEMPLATES: Entity = Entity {
    name: "templates",
    fields: &[
        req("name", Text),
        w("description", Text),
        w("team_id", Text),
        w("kind", Text),
        w("title", Text),
        w("body", Text),
        w("fields", Json),
        w("children", Json),
        w("form", Json),
        w("sort_order", Real),
        ro("creator_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

/// Private to `user_id` (drafts.rs): an issue saved as a draft, or an unsent comment
/// (`kind` "comment", on `issue_id`, replying in the thread `parent_id`). Purged by the server
/// `DRAFT_EXPIRY_DAYS` after its last edit.
pub static DRAFTS: Entity = Entity {
    name: "drafts",
    fields: &[
        ro("user_id", Text),
        req("kind", Text),
        w("team_id", Text),
        w("issue_id", Text),
        w("parent_id", Text),
        w("title", Text),
        w("body", Text),
        w("fields", Json),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

/// Private to `user_id` (reminders.rs): "remind me" about one issue, project, page or
/// initiative at `remind_at`.
/// The server tick turns a due reminder into a `reminder` notification and deletes the row.
/// One per person and target; reschedule by updating `remind_at`, cancel by deleting.
pub static REMINDERS: Entity = Entity {
    name: "reminders",
    fields: &[ro("user_id", Text), w("issue_id", Text), w("project_id", Text), w("document_id", Text), w("initiative_id", Text), req("remind_at", Text), ro("created_at", Text), ro("updated_at", Text)],
};

/// An issue the server files again on a cadence (recurring.rs).
pub static RECURRING_ISSUES: Entity = Entity {
    name: "recurring_issues",
    fields: &[
        req("team_id", Text),
        req("title", Text),
        w("description", Text),
        w("priority", Int),
        w("assignee_id", Text),
        w("state_id", Text),
        w("label_ids", Json),
        w("estimate", Int),
        w("project_id", Text),
        req("starts_on", Text),
        w("every", Int),
        w("unit", Text),
        w("due_in_days", Int),
        w("paused", Bool),
        w("source_issue_id", Text),
        ro("next_on", Text),
        ro("last_issue_id", Text),
        ro("spawned_count", Int),
        ro("creator_id", Text),
        ro("created_at", Text),
        ro("updated_at", Text),
    ],
};

/// Entities in dependency order (parents first), which is also bootstrap order.
pub static ENTITIES: &[&Entity] = &[
    &USERS,
    // The agents that work for them (agent_identity.rs).
    &crate::agent_identity::AGENT_IDENTITIES,
    // The workspace's own settings row (workspace.rs).
    &crate::workspace::WORKSPACE,
    &TEAMS,
    &TEAM_MEMBERS,
    // The teams their agents are in (agent_teams.rs).
    &crate::agent_teams::AGENT_TEAMS,
    &WORKFLOW_STATES,
    &LABELS,
    &PROJECT_LABELS,
    &crate::store::project_taxonomy::PROJECT_STATUSES,
    &CYCLES,
    &CYCLE_SNAPSHOTS,
    &PROJECTS,
    &crate::store::project_taxonomy::PROJECT_RELATIONS,
    &MILESTONES,
    &PROJECT_LINKS,
    &PROJECT_UPDATES,
    &PROJECT_SUBSCRIPTIONS,
    &crate::initiatives::INITIATIVES,
    &crate::initiatives::INITIATIVE_PROJECTS,
    &crate::initiatives::INITIATIVE_UPDATES,
    &crate::initiative_tree::INITIATIVE_PARENTS,
    &crate::initiative_tree::INITIATIVE_LABELS,
    // Customers (customers.rs): the switch, tiers, statuses and customers before requests.
    &crate::customers::CUSTOMER_SETTINGS,
    &crate::customers::CUSTOMER_TIERS,
    &crate::customers::CUSTOMER_STATUSES,
    &crate::customers::CUSTOMERS,
    &crate::customers::CUSTOMER_SUBSCRIPTIONS,
    &TEMPLATES,
    // Asks (asks.rs): settings and intake channels after templates, Asks after issues.
    &crate::asks::ASKS_SETTINGS,
    &crate::asks::INTAKE_CHANNELS,
    &crate::store::project_templates::PROJECT_TEMPLATES,
    &crate::store::project_templates::DOCUMENT_TEMPLATES,
    // Releases (releases.rs): pipelines and their stages before releases, issues before links.
    &crate::releases::RELEASE_PIPELINES,
    &crate::releases::RELEASE_STAGES,
    &crate::releases::RELEASES,
    &crate::releases::RELEASE_NOTES,
    &crate::releases::RELEASE_STATUS_RULES,
    &ISSUES,
    // Single issues shared with people outside their team (issue_sharing.rs).
    &crate::issue_sharing::ISSUE_SHARES,
    &crate::asks::ASKS,
    &crate::releases::ISSUE_RELEASES,
    &RECURRING_ISSUES,
    &crate::store::rules::RULES,
    &crate::store::rules::TRIAGE_SHIFTS,
    &ISSUE_RELATIONS,
    &crate::customers::CUSTOMER_REQUESTS,
    &crate::documents::DOCUMENTS,
    &crate::documents::DOCUMENT_SHARES,
    &crate::documents::DOCUMENT_SUBSCRIPTIONS,
    // Team and workspace homes: sections and pinned pages and links (team_home.rs).
    &crate::team_home::HOME_SECTIONS,
    &crate::team_home::HOME_RESOURCES,
    &crate::home::layout::HOME_LAYOUTS,
    &COMMENTS,
    &REACTIONS,
    &CUSTOM_EMOJI,
    &ISSUE_SUBSCRIPTIONS,
    &THREAD_SUBSCRIPTIONS,
    &ATTACHMENTS,
    // Video captions (captions.rs, EDIT-26): follow their issue.
    &crate::captions::MEDIA_CAPTIONS,
    &VIEWS,
    &VIEW_SUBSCRIPTIONS,
    &VIEW_PREFERENCES,
    // Dashboards and their tiles (dashboards.rs).
    &crate::dashboards::DASHBOARDS,
    &crate::dashboards::DASHBOARD_TILES,
    &FAVORITES,
    &USER_PREFERENCES,
    &crate::account::USER_SETTINGS,
    &DRAFTS,
    &REMINDERS,
    &NOTIFICATIONS,
    &GITHUB_INSTALLATIONS,
    // Reviews (reviews.rs): personal settings, and each person's pull requests.
    &crate::reviews::REVIEW_SETTINGS,
    &crate::reviews::PULL_REQUESTS,
    // Automations and their runs (automations/).
    &crate::automations::AUTOMATIONS,
    &crate::automations::AUTOMATION_RUNS,
    // Agent sessions and their activities (agent_apps/).
    &crate::agent_apps::AGENT_SESSIONS,
    &crate::agent_apps::AGENT_ACTIVITIES,
];

pub fn entity(name: &str) -> Option<&'static Entity> {
    ENTITIES.iter().copied().find(|e| e.name == name)
}

pub const STATE_TYPES: &[&str] = &["triage", "backlog", "unstarted", "started", "completed", "canceled"];
pub const PROJECT_STATUSES: &[&str] = &["backlog", "planned", "started", "paused", "completed", "canceled"];
pub const ATTACHMENT_KINDS: &[&str] = &["file", "link", "pull_request", "commit"];
pub const PROJECT_HEALTHS: &[&str] = &["on_track", "at_risk", "off_track"];
pub const RELATION_TYPES: &[&str] = &["blocks", "related", "duplicate"];
pub const FAVORITE_KINDS: &[&str] =
    &["issue", "project", "view", "cycle", "team", "label", "page", "folder", "customer", "document", "initiative", "dashboard", "release", "pull_request"];

/// The favorite `kind` that points at rows of `entity`, so deleting the row drops favorites.
pub fn favorite_kind(entity: &str) -> Option<&'static str> {
    Some(match entity {
        "issues" => "issue",
        "projects" => "project",
        "views" => "view",
        "cycles" => "cycle",
        "teams" => "team",
        "labels" | "project_labels" => "label",
        "customers" => "customer",
        "documents" => "document",
        "initiatives" => "initiative",
        "dashboards" => "dashboard",
        "releases" => "release",
        "pull_requests" => "pull_request",
        _ => return None,
    })
}

/// JSON-array columns that hold ids of `entity`: deleting the row removes its id from them.
pub fn id_list_refs(entity: &str) -> &'static [(&'static Entity, &'static str)] {
    static LABEL_REFS: [(&Entity, &str); 1] = [(&ISSUES, "label_ids")];
    static PROJECT_LABEL_REFS: [(&Entity, &str); 1] = [(&PROJECTS, "label_ids")];
    static TEAM_REFS: [(&Entity, &str); 2] = [(&PROJECTS, "team_ids"), (&crate::releases::RELEASE_PIPELINES, "team_ids")];
    static RELEASE_REFS: [(&Entity, &str); 1] = [(&crate::releases::RELEASE_NOTES, "release_ids")];
    match entity {
        "releases" => &RELEASE_REFS,
        "labels" => &LABEL_REFS,
        "teams" => &TEAM_REFS,
        "project_labels" => &PROJECT_LABEL_REFS,
        _ => &[],
    }
}

/// What deleting a row does to rows that point at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnDelete {
    Cascade,
    SetNull,
}

type Dependents = [(&'static Entity, &'static str, OnDelete)];
// Issues go first: they point at the team's statuses and cycles. Only a team in Recently
// deleted, or one without issues, is ever removed (teams.rs).
static TEAM_DEPS: [(&Entity, &str, OnDelete); 25] = [
    (&crate::agent_teams::AGENT_TEAMS, "team_id", OnDelete::Cascade),
    // A team's dashboards (and their tiles) go with it (dashboards.rs).
    (&crate::dashboards::DASHBOARDS, "team_id", OnDelete::Cascade),
    (&crate::team_home::HOME_RESOURCES, "team_id", OnDelete::Cascade),
    (&crate::team_home::HOME_SECTIONS, "team_id", OnDelete::Cascade),
    (&crate::home::layout::HOME_LAYOUTS, "team_id", OnDelete::Cascade),
    // A team's automations and their runs go with it (each recorded, so replicas drop them).
    (&crate::automations::AUTOMATIONS, "team_id", OnDelete::Cascade),
    (&ISSUES, "team_id", OnDelete::Cascade),
    (&crate::store::rules::RULES, "team_id", OnDelete::Cascade),
    (&crate::store::rules::TRIAGE_SHIFTS, "team_id", OnDelete::Cascade),
    // A team's release automations (releases.rs, RLS-10) go with it.
    (&crate::releases::RELEASE_STATUS_RULES, "team_id", OnDelete::Cascade),
    (&crate::documents::DOCUMENTS, "team_id", OnDelete::SetNull),
    (&crate::initiatives::INITIATIVES, "lead_team_id", OnDelete::SetNull),
    (&RECURRING_ISSUES, "team_id", OnDelete::Cascade),
    (&TEMPLATES, "team_id", OnDelete::Cascade),
    (&crate::store::project_templates::PROJECT_TEMPLATES, "team_id", OnDelete::Cascade),
    (&crate::store::project_templates::DOCUMENT_TEMPLATES, "team_id", OnDelete::Cascade),
    (&DRAFTS, "team_id", OnDelete::Cascade),
    (&PROJECTS, "lead_team_id", OnDelete::SetNull),
    (&TEAM_MEMBERS, "team_id", OnDelete::Cascade),
    (&WORKFLOW_STATES, "team_id", OnDelete::Cascade),
    (&LABELS, "team_id", OnDelete::Cascade),
    (&PROJECT_LABELS, "team_id", OnDelete::Cascade),
    (&crate::store::project_taxonomy::PROJECT_STATUSES, "team_id", OnDelete::Cascade),
    (&CYCLES, "team_id", OnDelete::Cascade),
    (&VIEWS, "team_id", OnDelete::Cascade),
];
/// Deleting a team's default status clears the setting (new issues fall back to the first
/// unstarted or backlog status); release automations moving issues to it go with it.
static STATE_DEPS: [(&Entity, &str, OnDelete); 3] = [
    (&TEAMS, "default_state_id", OnDelete::SetNull),
    (&TEAMS, "auto_close_state_id", OnDelete::SetNull),
    (&crate::releases::RELEASE_STATUS_RULES, "state_id", OnDelete::Cascade),
];
static ISSUE_DEPS: [(&Entity, &str, OnDelete); 17] = [
    (&crate::team_home::HOME_RESOURCES, "issue_id", OnDelete::Cascade),
    (&crate::asks::ASKS, "issue_id", OnDelete::Cascade),
    (&crate::customers::CUSTOMER_REQUESTS, "issue_id", OnDelete::Cascade),
    (&crate::issue_sharing::ISSUE_SHARES, "issue_id", OnDelete::Cascade),
    (&crate::releases::ISSUE_RELEASES, "issue_id", OnDelete::Cascade),
    (&crate::agent_apps::AGENT_SESSIONS, "issue_id", OnDelete::Cascade),
    (&crate::documents::DOCUMENTS, "issue_id", OnDelete::SetNull),
    (&REMINDERS, "issue_id", OnDelete::Cascade),
    (&REACTIONS, "issue_id", OnDelete::Cascade),
    (&DRAFTS, "issue_id", OnDelete::Cascade),
    (&ISSUE_RELATIONS, "issue_id", OnDelete::Cascade),
    (&ISSUE_RELATIONS, "related_issue_id", OnDelete::Cascade),
    (&COMMENTS, "issue_id", OnDelete::Cascade),
    (&ISSUE_SUBSCRIPTIONS, "issue_id", OnDelete::Cascade),
    (&ATTACHMENTS, "issue_id", OnDelete::Cascade),
    (&NOTIFICATIONS, "issue_id", OnDelete::Cascade),
    (&ISSUES, "parent_id", OnDelete::SetNull),
];
static COMMENT_DEPS: [(&Entity, &str, OnDelete); 5] = [
    (&COMMENTS, "parent_id", OnDelete::Cascade),
    (&COMMENTS, "resolving_comment_id", OnDelete::SetNull),
    (&REACTIONS, "comment_id", OnDelete::Cascade),
    (&THREAD_SUBSCRIPTIONS, "comment_id", OnDelete::Cascade),
    (&NOTIFICATIONS, "comment_id", OnDelete::Cascade),
];
static CYCLE_DEPS: [(&Entity, &str, OnDelete); 4] = [
    (&CYCLE_SNAPSHOTS, "cycle_id", OnDelete::Cascade),
    (&ISSUES, "cycle_id", OnDelete::SetNull),
    // A cycle's links go with it; its pages stay on the team (team_home.rs).
    (&crate::team_home::HOME_RESOURCES, "cycle_id", OnDelete::Cascade),
    (&crate::documents::DOCUMENTS, "cycle_id", OnDelete::SetNull),
];
// Milestones go first: their issues lose `milestone_id` before they lose `project_id`.
static PROJECT_DEPS: [(&Entity, &str, OnDelete); 15] = [
    (&crate::team_home::HOME_RESOURCES, "project_id", OnDelete::Cascade),
    (&crate::customers::CUSTOMER_REQUESTS, "project_id", OnDelete::Cascade),
    (&crate::store::project_taxonomy::PROJECT_RELATIONS, "project_id", OnDelete::Cascade),
    (&crate::store::project_taxonomy::PROJECT_RELATIONS, "related_project_id", OnDelete::Cascade),
    (&crate::documents::DOCUMENTS, "project_id", OnDelete::SetNull),
    (&REMINDERS, "project_id", OnDelete::Cascade),
    (&crate::initiatives::INITIATIVE_PROJECTS, "project_id", OnDelete::Cascade),
    (&COMMENTS, "project_id", OnDelete::Cascade),
    (&VIEWS, "project_id", OnDelete::Cascade),
    (&MILESTONES, "project_id", OnDelete::Cascade),
    (&PROJECT_LINKS, "project_id", OnDelete::Cascade),
    (&PROJECT_UPDATES, "project_id", OnDelete::Cascade),
    (&PROJECT_SUBSCRIPTIONS, "project_id", OnDelete::Cascade),
    (&NOTIFICATIONS, "project_id", OnDelete::Cascade),
    (&ISSUES, "project_id", OnDelete::SetNull),
];
static PROJECT_UPDATE_DEPS: [(&Entity, &str, OnDelete); 3] = [
    (&COMMENTS, "project_update_id", OnDelete::Cascade),
    (&REACTIONS, "project_update_id", OnDelete::Cascade),
    (&NOTIFICATIONS, "project_update_id", OnDelete::Cascade),
];
static MILESTONE_DEPS: [(&Entity, &str, OnDelete); 1] = [(&ISSUES, "milestone_id", OnDelete::SetNull)];
/// Deleting a template clears it as a team default. Issues keep `template_id` (no reference).
static TEMPLATE_DEPS: [(&Entity, &str, OnDelete); 2] =
    [(&TEAMS, "default_template_id", OnDelete::SetNull), (&TEAMS, "nonmember_template_id", OnDelete::SetNull)];
/// Deleting a saved view drops who followed it.
static VIEW_DEPS: [(&Entity, &str, OnDelete); 2] = [(&VIEW_SUBSCRIPTIONS, "view_id", OnDelete::Cascade), (&crate::team_home::HOME_RESOURCES, "view_id", OnDelete::Cascade)];
/// Deleting a label group leaves its labels, ungrouped.
static LABEL_DEPS: [(&Entity, &str, OnDelete); 1] = [(&LABELS, "parent_id", OnDelete::SetNull)];
/// Deleting a favorite folder keeps its favorites, back at the top level.
static FAVORITE_DEPS: [(&Entity, &str, OnDelete); 1] = [(&FAVORITES, "folder_id", OnDelete::SetNull)];

/// Rows that reference `entity` and what happens to them when it is deleted. SQLite applies
/// the same rules through foreign keys; the store applies them first so each one is an op.
pub fn dependents(entity: &str) -> &'static Dependents {
    match entity {
        "teams" => &TEAM_DEPS,
        "issues" => &ISSUE_DEPS,
        "comments" => &COMMENT_DEPS,
        "cycles" => &CYCLE_DEPS,
        "projects" => &PROJECT_DEPS,
        "project_updates" => &PROJECT_UPDATE_DEPS,
        "milestones" => &MILESTONE_DEPS,
        "workflow_states" => &STATE_DEPS,
        "labels" => &LABEL_DEPS,
        "project_labels" => &crate::store::project_taxonomy::LABEL_DEPS,
        "project_statuses" => &crate::store::project_taxonomy::STATUS_DEPS,
        "templates" => &TEMPLATE_DEPS,
        "project_templates" => &crate::store::project_templates::PROJECT_TEMPLATE_DEPS,
        "initiatives" => &crate::initiatives::INITIATIVE_DEPS,
        "initiative_updates" => &crate::initiatives::INITIATIVE_UPDATE_DEPS,
        "initiative_labels" => &crate::initiative_tree::LABEL_DEPS,
        "views" => &VIEW_DEPS,
        "dashboards" => &crate::dashboards::DASHBOARD_DEPS,
        "favorites" => &FAVORITE_DEPS,
        "documents" => &crate::documents::DOCUMENT_DEPS,
        "home_sections" => &crate::team_home::SECTION_DEPS,
        "automations" => &crate::automations::AUTOMATION_DEPS,
        "agent_sessions" => &crate::agent_apps::SESSION_DEPS,
        "customers" => &crate::customers::CUSTOMER_DEPS,
        "customer_tiers" => &crate::customers::TIER_DEPS,
        "customer_statuses" => &crate::customers::STATUS_DEPS,
        "release_pipelines" => &crate::releases::PIPELINE_DEPS,
        "releases" => &crate::releases::RELEASE_DEPS,
        _ => &[],
    }
}

/// Columns added after v1 shipped: (table, column, declaration). `Store::open` adds any that a
/// database created by an older server lacks.
pub const ADDED_COLUMNS: &[(&str, &str, &str)] = &[
    // Agent apps (agent_apps/).
    ("users", "agent", "TEXT"),
    ("issues", "delegate_id", "TEXT"),
    ("issues", "delegate_agent_id", "TEXT"),
    // Which of a person's agents wrote it (agent_identity.rs).
    ("ops", "agent_id", "TEXT"),
    ("issues", "agent_id", "TEXT"),
    ("comments", "agent_id", "TEXT"),
    ("comments", "edited_by", "TEXT"),
    ("comments", "resolved_by_agent_id", "TEXT"),
    ("notifications", "agent_id", "TEXT"),
    // Project statuses, label groups and team labels (project_taxonomy.rs).
    ("teams", "project_statuses_custom", "INTEGER NOT NULL DEFAULT 0"),
    ("projects", "status_id", "TEXT"),
    ("project_labels", "description", "TEXT"),
    ("project_labels", "parent_id", "TEXT"),
    ("project_labels", "is_group", "INTEGER NOT NULL DEFAULT 0"),
    ("project_labels", "exclusive", "INTEGER NOT NULL DEFAULT 0"),
    ("project_labels", "team_id", "TEXT"),
    // Project templates (project_templates.rs).
    ("teams", "default_project_template_id", "TEXT"),
    ("projects", "template_id", "TEXT"),
    ("favorites", "folder_id", "TEXT"),
    ("favorites", "name", "TEXT"),
    ("teams", "join_policy", "TEXT NOT NULL DEFAULT 'open'"),
    ("teams", "members_manage", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "owner_only_config", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "agent_skills_owner_only", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "retired_at", "TEXT"),
    ("teams", "idp_group", "TEXT"),
    ("teams", "deleted_at", "TEXT"),
    ("teams", "description", "TEXT"),
    ("issues", "pending_assignee_email", "TEXT"),
    ("projects", "pending_lead_email", "TEXT"),
    ("issues", "archived_at", "TEXT"),
    ("issues", "cycle_id", "TEXT REFERENCES cycles(id) ON DELETE SET NULL"),
    ("issues", "project_id", "TEXT REFERENCES projects(id) ON DELETE SET NULL"),
    ("teams", "timezone", "TEXT NOT NULL DEFAULT 'UTC'"),
    ("teams", "cycles_enabled", "INTEGER NOT NULL DEFAULT 0"),
    // Null until `cycles::migrate` has looked at the team's past.
    ("teams", "cycles_off", "INTEGER"),
    ("teams", "cycle_duration_weeks", "INTEGER NOT NULL DEFAULT 2"),
    ("teams", "cycle_start_day", "INTEGER NOT NULL DEFAULT 1"),
    ("teams", "cycle_cooldown_weeks", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "upcoming_cycle_count", "INTEGER NOT NULL DEFAULT 2"),
    ("teams", "previous_keys", "TEXT NOT NULL DEFAULT '[]'"),
    ("ops", "audience", "TEXT"),
    ("users", "kind", "TEXT NOT NULL DEFAULT 'person'"),
    ("teams", "github_pr_states", "TEXT NOT NULL DEFAULT '{}'"),
    ("teams", "verbose_history", "INTEGER NOT NULL DEFAULT 0"),
    ("issues", "milestone_id", "TEXT REFERENCES milestones(id) ON DELETE SET NULL"),
    ("comments", "parent_id", "TEXT REFERENCES comments(id) ON DELETE CASCADE"),
    ("issues", "created_as", "TEXT"),
    ("issues", "created_via", "TEXT"),
    ("comments", "created_as", "TEXT"),
    ("projects", "label_ids", "TEXT NOT NULL DEFAULT '[]'"),
    ("teams", "default_state_id", "TEXT"),
    ("teams", "estimates_enabled", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "estimate_scale", "TEXT NOT NULL DEFAULT 'fibonacci'"),
    ("teams", "estimate_extended", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "estimate_allow_zero", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "estimate_blank_as_one", "INTEGER NOT NULL DEFAULT 0"),
    ("workflow_states", "description", "TEXT"),
    ("workflow_states", "locked", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "project_seq", "INTEGER NOT NULL DEFAULT 0"),
    ("projects", "identifier", "TEXT"),
    ("projects", "creator_id", "TEXT"),
    ("projects", "lead_team_id", "TEXT REFERENCES teams(id) ON DELETE SET NULL"),
    ("projects", "priority", "INTEGER NOT NULL DEFAULT 0"),
    ("projects", "member_ids", "TEXT NOT NULL DEFAULT '[]'"),
    ("projects", "summary", "TEXT NOT NULL DEFAULT ''"),
    ("projects", "agent_ids", "TEXT NOT NULL DEFAULT '[]'"),
    ("projects", "agent_instructions", "TEXT NOT NULL DEFAULT ''"),
    ("projects", "start_date_resolution", "TEXT"),
    ("projects", "target_date_resolution", "TEXT"),
    ("projects", "deleted_at", "TEXT"),
    ("projects", "archived_at", "TEXT"),
    ("projects", "auto_archived_at", "TEXT"),
    ("ops", "scope", "TEXT"),
    ("teams", "private", "INTEGER NOT NULL DEFAULT 0"),
    ("users", "departed_at", "TEXT"),
    // GraphQL attachments (compat/entities.rs): the icon an integration shows.
    ("attachments", "icon_url", "TEXT"),
    ("github_installations", "host", "TEXT"),
    // External links (external_links.rs): the product a link points into and its record id.
    ("attachments", "source", "TEXT"),
    ("attachments", "external_id", "TEXT"),
    ("labels", "description", "TEXT"),
    ("labels", "parent_id", "TEXT REFERENCES labels(id) ON DELETE SET NULL"),
    ("labels", "is_group", "INTEGER NOT NULL DEFAULT 0"),
    ("labels", "exclusive", "INTEGER NOT NULL DEFAULT 0"),
    ("labels", "archived_at", "TEXT"),
    ("labels", "created_at", "TEXT"),
    ("teams", "auto_close_parent", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "auto_close_children", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "cycle_first_start", "TEXT"),
    // Shared priority rank (PROP-06); back-filled from `sort_order` when added (store.rs).
    ("issues", "priority_sort_order", "REAL NOT NULL DEFAULT 0"),
    ("teams", "cycle_auto_add_started", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "cycle_auto_add_completed", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "cycle_auto_add_existing", "TEXT"),
    ("teams", "cycle_late_credit", "INTEGER NOT NULL DEFAULT 0"),
    ("issues", "cycle_added_at", "TEXT"),
    ("cycles", "description", "TEXT"),
    ("cycles", "archived_at", "TEXT"),
    ("cycles", "updated_at", "TEXT"),
    // Alert intake (alerts.rs): the generic body's lifecycle keys are opt-in per address, and
    // each alert source on an issue is open or closed (NULL: not an alert, e.g. a form reply).
    ("inbound_token_settings", "allquiet_region", "TEXT"),
    ("inbound_token_settings", "allquiet_key", "TEXT"),
    ("inbound_token_settings", "alert_lifecycle", "INTEGER NOT NULL DEFAULT 0"),
    ("inbound_sources", "alert_state", "TEXT"),
    // Team and template intake email (intake_addresses.rs): which kind of address, and the
    // issue template whose properties a template address applies.
    ("inbound_token_settings", "intake_kind", "TEXT"),
    ("inbound_token_settings", "template_id", "TEXT"),
    ("teams", "triage_owner_ids", "TEXT NOT NULL DEFAULT '[]'"),
    ("teams", "triage_schedule", "TEXT"),
    // Project updates (project_updates.rs). Comments become generic: `targets::migrate_comments`
    // also drops NOT NULL from `comments.issue_id` on older databases.
    ("comments", "project_update_id", "TEXT REFERENCES project_updates(id) ON DELETE CASCADE"),
    ("notifications", "project_id", "TEXT REFERENCES projects(id) ON DELETE CASCADE"),
    ("notifications", "project_update_id", "TEXT REFERENCES project_updates(id) ON DELETE CASCADE"),
    ("projects", "health", "TEXT"),
    ("projects", "last_update_at", "TEXT"),
    ("projects", "update_staleness", "TEXT"),
    ("projects", "update_schedule", "TEXT"),
    ("projects", "update_reminded_at", "TEXT"),
    ("projects", "update_nudged_at", "TEXT"),
    // Issue templates and provenance (templates.rs). No reference on issues: provenance stays
    // when a template is deleted.
    ("issues", "template_id", "TEXT"),
    ("issues", "source", "TEXT"),
    ("teams", "default_template_id", "TEXT REFERENCES templates(id) ON DELETE SET NULL"),
    ("teams", "nonmember_template_id", "TEXT REFERENCES templates(id) ON DELETE SET NULL"),
    // Triage (triage.rs). `triage_enabled` follows whether the team has a triage status.
    ("teams", "triage_enabled", "INTEGER NOT NULL DEFAULT 1"),
    ("teams", "triage_require_priority", "INTEGER NOT NULL DEFAULT 0"),
    ("issues", "snoozed_until", "TEXT"),
    ("issues", "snoozed_by", "TEXT"),
    // Initiatives and discussions (initiatives.rs creates the tables after these columns).
    ("comments", "project_id", "TEXT REFERENCES projects(id) ON DELETE CASCADE"),
    ("comments", "initiative_id", "TEXT REFERENCES initiatives(id) ON DELETE CASCADE"),
    ("comments", "initiative_update_id", "TEXT REFERENCES initiative_updates(id) ON DELETE CASCADE"),
    ("comments", "resolved_at", "TEXT"),
    ("comments", "resolved_by", "TEXT"),
    ("reactions", "initiative_update_id", "TEXT REFERENCES initiative_updates(id) ON DELETE CASCADE"),
    ("notifications", "initiative_id", "TEXT REFERENCES initiatives(id) ON DELETE CASCADE"),
    ("notifications", "initiative_update_id", "TEXT REFERENCES initiative_updates(id) ON DELETE CASCADE"),
    // Issue lifecycle (lifecycle.rs, recurring.rs).
    ("issues", "trashed_at", "TEXT"),
    ("issues", "previous_identifiers", "TEXT NOT NULL DEFAULT '[]'"),
    ("issues", "recurring_id", "TEXT"),
    ("teams", "auto_close_months", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "auto_close_state_id", "TEXT"),
    ("teams", "auto_archive_months", "INTEGER NOT NULL DEFAULT 6"),
    // Resolved threads, inline comments and custom emoji (comments.rs).
    ("comments", "resolving_comment_id", "TEXT REFERENCES comments(id) ON DELETE SET NULL"),
    ("comments", "anchor_quote", "TEXT"),
    ("comments", "anchor_offset", "INTEGER"),
    // Resolved thread summaries (ISS-30, thread_summaries.rs).
    ("comments", "thread_summary", "TEXT"),
    ("teams", "resolved_thread_summaries", "INTEGER NOT NULL DEFAULT 0"),
    ("files", "image_type", "TEXT"),
    ("teams", "automation_management", "TEXT NOT NULL DEFAULT 'members'"),
    ("teams", "skill_management", "TEXT NOT NULL DEFAULT 'members'"),
    // Per-area team permissions and issue sharing (teams.rs, issue_sharing.rs).
    ("teams", "label_management", "TEXT NOT NULL DEFAULT 'members'"),
    ("teams", "template_management", "TEXT NOT NULL DEFAULT 'members'"),
    ("teams", "view_management", "TEXT NOT NULL DEFAULT 'members'"),
    ("teams", "issue_sharing", "TEXT NOT NULL DEFAULT 'off'"),
    ("teams", "parent_team_id", "TEXT"),
    ("teams", "inherit_workflow", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "inherit_estimates", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "subteam_access", "TEXT NOT NULL DEFAULT 'restricted'"),
    ("teams", "member_count", "INTEGER NOT NULL DEFAULT 0"),
    ("workflow_states", "inherited_from", "TEXT"),
    // Triage responsibility and SLAs (rules.rs).
    ("users", "away_until", "TEXT"),
    ("teams", "triage_duty_mode", "TEXT NOT NULL DEFAULT 'assign'"),
    ("teams", "triage_rotation_last", "TEXT"),
    ("teams", "sla_enabled", "INTEGER NOT NULL DEFAULT 0"),
    ("teams", "sla_work_week", "TEXT NOT NULL DEFAULT 'mon_fri'"),
    ("teams", "sla_start_at_creation", "INTEGER NOT NULL DEFAULT 0"),
    ("issues", "sla_started_at", "TEXT"),
    ("issues", "sla_breaches_at", "TEXT"),
    ("issues", "sla_medium_risk_at", "TEXT"),
    ("issues", "sla_high_risk_at", "TEXT"),
    ("issues", "sla_rule_id", "TEXT"),
    // Reminders on pages and initiatives (reminders.rs, INBOX-10).
    ("reminders", "document_id", "TEXT"),
    ("reminders", "initiative_id", "TEXT"),
];

/// `issues.source`: where an issue came in. People's apps send `app`, `link` or `form`; the
/// server sets the others from who is writing (`templates::check_issue_create`).
pub const ISSUE_SOURCES: &[&str] = &["app", "link", "form", "api", "mcp", "inbound", "email", "github", "import", "slack", "teams", "discord", "zendesk", "intercom", "front", "jira", "salesforce"];
/// The sources a person's client may claim.
pub const CLIENT_ISSUE_SOURCES: &[&str] = &["app", "link", "form"];
/// `templates.kind`.
pub const TEMPLATE_KINDS: &[&str] = &["standard", "form"];
/// Input types of a form template (`templates.form[].type`).
pub const FORM_INPUT_TYPES: &[&str] = &["text", "textarea", "dropdown", "checkboxes", "date", "upload", "instructions"];
/// Days after its last edit that the server deletes a draft (about six months).
pub const DRAFT_EXPIRY_DAYS: i64 = 183;

/// How exact a project date is: a whole year, half, quarter or month, or one day.
pub const DATE_RESOLUTIONS: &[&str] = &["year", "half", "quarter", "month", "day"];

/// Days a soft-deleted project waits in "Recently deleted" before the server purges it.
pub const PROJECT_PURGE_DAYS: i64 = 30;

/// `users.kind`: a person, or a system actor such as the GitHub connector. System users
/// cannot sign in, are not assignable and do not count as members.
pub const USER_KINDS: &[&str] = &["person", "system"];

/// Keys of `teams.github_pr_states`: the pull request stages a team can map to a state.
pub const PR_STAGES: &[&str] = &["draft", "open", "review_requested", "ready_to_merge", "merged"];

pub const MIGRATIONS: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS users (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  email TEXT,
  color TEXT,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS tokens (
  token_hash TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  label TEXT,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS teams (
  id TEXT PRIMARY KEY,
  key TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  color TEXT,
  icon TEXT,
  issue_seq INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS workflow_states (
  id TEXT PRIMARY KEY,
  team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  type TEXT NOT NULL,
  color TEXT,
  position REAL NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS labels (
  id TEXT PRIMARY KEY,
  team_id TEXT REFERENCES teams(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  color TEXT
);

CREATE TABLE IF NOT EXISTS issues (
  id TEXT PRIMARY KEY,
  team_id TEXT NOT NULL REFERENCES teams(id),
  number INTEGER NOT NULL,
  title TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  state_id TEXT NOT NULL REFERENCES workflow_states(id),
  priority INTEGER NOT NULL DEFAULT 0,
  assignee_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  estimate INTEGER,
  due_date TEXT,
  parent_id TEXT REFERENCES issues(id) ON DELETE SET NULL,
  label_ids TEXT NOT NULL DEFAULT '[]',
  sort_order REAL NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  started_at TEXT,
  completed_at TEXT,
  canceled_at TEXT,
  archived_at TEXT,
  UNIQUE (team_id, number)
);

CREATE TABLE IF NOT EXISTS comments (
  id TEXT PRIMARY KEY,
  issue_id TEXT REFERENCES issues(id) ON DELETE CASCADE,
  user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  body TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS ops (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  entity TEXT NOT NULL,
  entity_id TEXT NOT NULL,
  kind TEXT NOT NULL,
  data TEXT,
  actor_id TEXT,
  client_id TEXT,
  mutation_id TEXT,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS cycles (
  id TEXT PRIMARY KEY,
  team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  number INTEGER NOT NULL,
  name TEXT,
  starts_at TEXT NOT NULL,
  ends_at TEXT NOT NULL,
  completed_at TEXT,
  created_at TEXT NOT NULL,
  UNIQUE (team_id, number)
);

CREATE TABLE IF NOT EXISTS projects (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  icon TEXT,
  color TEXT,
  status TEXT NOT NULL DEFAULT 'backlog',
  lead_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  team_ids TEXT NOT NULL DEFAULT '[]',
  start_date TEXT,
  target_date TEXT,
  sort_order REAL NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  completed_at TEXT,
  canceled_at TEXT
);

CREATE TABLE IF NOT EXISTS views (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  description TEXT,
  icon TEXT,
  color TEXT,
  team_id TEXT REFERENCES teams(id) ON DELETE CASCADE,
  owner_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  shared INTEGER NOT NULL DEFAULT 0,
  filters TEXT NOT NULL DEFAULT '{"match":"all","conditions":[]}',
  display TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS view_subscriptions (
  id TEXT PRIMARY KEY,
  view_id TEXT NOT NULL REFERENCES views(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL,
  UNIQUE (view_id, user_id)
);

CREATE TABLE IF NOT EXISTS view_preferences (
  id TEXT PRIMARY KEY,
  user_id TEXT REFERENCES users(id) ON DELETE CASCADE,
  view_key TEXT NOT NULL,
  display TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS view_preferences_key ON view_preferences(COALESCE(user_id, ''), view_key);

CREATE TABLE IF NOT EXISTS issue_subscriptions (
  id TEXT PRIMARY KEY,
  issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL,
  UNIQUE (issue_id, user_id)
);

-- Uploaded files. Server-side metadata like `tokens`: not synced. Blobs live on disk,
-- content-addressed by sha256 (see files.rs).
CREATE TABLE IF NOT EXISTS files (
  id TEXT PRIMARY KEY,
  sha256 TEXT NOT NULL,
  size INTEGER NOT NULL,
  content_type TEXT NOT NULL,
  filename TEXT NOT NULL,
  uploader_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS attachments (
  id TEXT PRIMARY KEY,
  issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  title TEXT,
  subtitle TEXT,
  url TEXT,
  file_id TEXT REFERENCES files(id),
  metadata TEXT NOT NULL DEFAULT '{}',
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS notifications (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  actor_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  kind TEXT NOT NULL,
  issue_id TEXT REFERENCES issues(id) ON DELETE CASCADE,
  comment_id TEXT REFERENCES comments(id) ON DELETE CASCADE,
  data TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  read_at TEXT,
  snoozed_until TEXT,
  deleted_at TEXT
);

-- One per (host, installation_id): github_app::migrate adds the unique index (and rebuilds
-- tables from before, whose installation ids were unique across hosts).
CREATE TABLE IF NOT EXISTS github_installations (
  id TEXT PRIMARY KEY,
  installation_id INTEGER NOT NULL,
  account_login TEXT NOT NULL,
  account_type TEXT,
  repository_selection TEXT NOT NULL DEFAULT 'selected',
  repositories TEXT NOT NULL DEFAULT '[]',
  suspended_at TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);

-- Per-team tokens for POST /api/inbound/<token>. Server-side like `tokens`: not synced.
CREATE TABLE IF NOT EXISTS inbound_tokens (
  id TEXT PRIMARY KEY,
  token_hash TEXT NOT NULL UNIQUE,
  team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  label TEXT,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  last_used_at TEXT
);

CREATE TABLE IF NOT EXISTS issue_relations (
  id TEXT PRIMARY KEY,
  issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
  related_issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
  type TEXT NOT NULL,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  UNIQUE (issue_id, related_issue_id, type)
);

CREATE TABLE IF NOT EXISTS milestones (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  description TEXT,
  target_date TEXT,
  sort_order REAL NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS project_links (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  label TEXT NOT NULL,
  url TEXT NOT NULL,
  sort_order REAL NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS project_labels (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  color TEXT,
  created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS favorites (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  target_id TEXT NOT NULL,
  sort_order REAL NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  UNIQUE (user_id, kind, target_id)
);

CREATE TABLE IF NOT EXISTS user_preferences (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  key TEXT NOT NULL,
  value TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE (user_id, key)
);

CREATE TABLE IF NOT EXISTS thread_subscriptions (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  comment_id TEXT NOT NULL REFERENCES comments(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL,
  UNIQUE (comment_id, user_id)
);

-- Per-address settings for an inbound token (inbound.rs, email_intake.rs): its email
-- address local part and the issue presets (a template) every issue through it gets.
CREATE TABLE IF NOT EXISTS inbound_token_settings (
  token_id TEXT PRIMARY KEY REFERENCES inbound_tokens(id) ON DELETE CASCADE,
  email_alias TEXT UNIQUE,
  template TEXT NOT NULL DEFAULT '{}',
  signing_secret TEXT
);

-- What each inbound delivery became, so a redelivered form response or email (same source
-- and external id) returns the issue it already created instead of filing a duplicate.
CREATE TABLE IF NOT EXISTS inbound_sources (
  team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  source TEXT NOT NULL,
  external_id TEXT NOT NULL,
  issue_id TEXT NOT NULL REFERENCES issues(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL,
  PRIMARY KEY (team_id, source, external_id)
);

-- Link previews an outside app holds (notion.rs, INT-79): one row per app, person and address
-- it asked to preview, until the app says the preview was removed (`deleted_at`).
CREATE TABLE IF NOT EXISTS link_unfurls (
  client_id TEXT NOT NULL,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  uri TEXT NOT NULL,
  kind TEXT NOT NULL,
  created_at TEXT NOT NULL,
  refreshed_at TEXT NOT NULL,
  deleted_at TEXT,
  PRIMARY KEY (client_id, user_id, uri)
);

-- Notification delivery (notify_delivery.rs), server-only: the phones that get push alerts,
-- and what became of each notification on each outside channel (email, push), so nothing is
-- sent twice and a digest knows what it already covered.
-- One row per person per device token (notify_delivery.rs `add_device`): registering never
-- changes someone else's row. A token's alerts go to its latest registration whose session
-- (`session_hash`, the `tokens` row that registered it) still exists. A registration that would
-- take a token from someone else's live session waits for the device check (`verify_hash`, the
-- hash of the code sent to the phone in a silent push) and delivers nothing until the app echoes it.
CREATE TABLE IF NOT EXISTS push_devices (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  token TEXT NOT NULL,
  platform TEXT NOT NULL DEFAULT 'ios',
  environment TEXT NOT NULL DEFAULT 'production',
  topic TEXT,
  name TEXT,
  created_at TEXT NOT NULL,
  last_sent_at TEXT,
  session_hash TEXT,
  registered_at TEXT,
  verify_hash TEXT,
  verify_sent_at TEXT,
  UNIQUE (user_id, token)
);
CREATE TABLE IF NOT EXISTS notification_deliveries (
  notification_id TEXT NOT NULL,
  channel TEXT NOT NULL,
  state TEXT NOT NULL,
  reason TEXT,
  at TEXT NOT NULL,
  PRIMARY KEY (notification_id, channel)
);

CREATE TABLE IF NOT EXISTS cycle_snapshots (
  id TEXT PRIMARY KEY,
  cycle_id TEXT NOT NULL REFERENCES cycles(id) ON DELETE CASCADE,
  team_id TEXT NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
  day TEXT NOT NULL,
  scope REAL NOT NULL DEFAULT 0,
  started REAL NOT NULL DEFAULT 0,
  completed REAL NOT NULL DEFAULT 0,
  unit TEXT NOT NULL DEFAULT 'issues',
  updated_at TEXT NOT NULL,
  UNIQUE (cycle_id, day)
);

CREATE TABLE IF NOT EXISTS project_updates (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  user_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  health TEXT NOT NULL DEFAULT 'on_track',
  body TEXT NOT NULL DEFAULT '',
  snapshot TEXT NOT NULL DEFAULT '{}',
  diff TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  edited_at TEXT
);

CREATE TABLE IF NOT EXISTS project_subscriptions (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL,
  UNIQUE (project_id, user_id)
);

-- One target column is set per row; NULLs are distinct in UNIQUE, so each target has its own
-- partial unique index (targets.rs).
CREATE TABLE IF NOT EXISTS reactions (
  id TEXT PRIMARY KEY,
  emoji TEXT NOT NULL,
  user_id TEXT REFERENCES users(id) ON DELETE CASCADE,
  issue_id TEXT REFERENCES issues(id) ON DELETE CASCADE,
  comment_id TEXT REFERENCES comments(id) ON DELETE CASCADE,
  project_update_id TEXT REFERENCES project_updates(id) ON DELETE CASCADE,
  created_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS reactions_issue ON reactions(issue_id, user_id, emoji) WHERE issue_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS reactions_comment ON reactions(comment_id, user_id, emoji) WHERE comment_id IS NOT NULL;
-- A workspace's own emoji (comments.rs). Names are unique.
CREATE TABLE IF NOT EXISTS custom_emoji (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  file_id TEXT NOT NULL REFERENCES files(id),
  url TEXT,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS reactions_project_update ON reactions(project_update_id, user_id, emoji) WHERE project_update_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS project_updates_project ON project_updates(project_id, created_at);
CREATE INDEX IF NOT EXISTS project_subscriptions_project ON project_subscriptions(project_id);

CREATE TABLE IF NOT EXISTS templates (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  description TEXT,
  team_id TEXT REFERENCES teams(id) ON DELETE CASCADE,
  kind TEXT NOT NULL DEFAULT 'standard',
  title TEXT,
  body TEXT NOT NULL DEFAULT '',
  fields TEXT NOT NULL DEFAULT '{}',
  children TEXT NOT NULL DEFAULT '[]',
  form TEXT NOT NULL DEFAULT '[]',
  sort_order REAL NOT NULL DEFAULT 0,
  creator_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS drafts (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  team_id TEXT REFERENCES teams(id) ON DELETE CASCADE,
  issue_id TEXT REFERENCES issues(id) ON DELETE CASCADE,
  parent_id TEXT,
  title TEXT NOT NULL DEFAULT '',
  body TEXT NOT NULL DEFAULT '',
  fields TEXT NOT NULL DEFAULT '{}',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS drafts_user ON drafts(user_id, updated_at);
CREATE TABLE IF NOT EXISTS reminders (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  issue_id TEXT REFERENCES issues(id) ON DELETE CASCADE,
  project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
  remind_at TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS reminders_due ON reminders(remind_at);
CREATE INDEX IF NOT EXISTS templates_team ON templates(team_id);
CREATE INDEX IF NOT EXISTS issue_relations_issue ON issue_relations(issue_id);
CREATE INDEX IF NOT EXISTS issue_relations_related ON issue_relations(related_issue_id);
CREATE INDEX IF NOT EXISTS milestones_project ON milestones(project_id);
CREATE INDEX IF NOT EXISTS project_links_project ON project_links(project_id);
CREATE INDEX IF NOT EXISTS favorites_user ON favorites(user_id);
CREATE INDEX IF NOT EXISTS thread_subscriptions_comment ON thread_subscriptions(comment_id);
CREATE INDEX IF NOT EXISTS issues_team ON issues(team_id);
CREATE INDEX IF NOT EXISTS cycles_team ON cycles(team_id, number);
CREATE INDEX IF NOT EXISTS notifications_user ON notifications(user_id);
CREATE INDEX IF NOT EXISTS subscriptions_issue ON issue_subscriptions(issue_id);
CREATE INDEX IF NOT EXISTS attachments_issue ON attachments(issue_id);
CREATE INDEX IF NOT EXISTS comments_issue ON comments(issue_id);
CREATE INDEX IF NOT EXISTS ops_entity ON ops(entity, entity_id, seq);
"#;
