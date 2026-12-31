//! The same connection fields must be selected on the inline page and on
//! every continuation. Keep the nested first pages small: the source charges
//! for the product of the page sizes, even when all the lists are empty.
use super::{Http, Json, gql, json};
use std::collections::HashSet;

pub(super) struct Connection {
    operation: &'static str,
    parent: &'static str,
    field: &'static str,
    size: usize,
    fields: &'static str,
    nested: &'static [Connection],
}

const fn connection(operation: &'static str, parent: &'static str, field: &'static str, size: usize, fields: &'static str, nested: &'static [Connection]) -> Connection {
    Connection { operation, parent, field, size, fields, nested }
}

const COMMENT: &str = "id body createdAt user { id } parent { id }";
const UPDATE: &str = "id body health createdAt archivedAt user { id }";
const HISTORY: &str = "id createdAt actor { id name } botActor { name userDisplayName type } descriptionUpdatedBy { name }
    actorId fromStateId toStateId fromAssigneeId toAssigneeId fromProjectId toProjectId
    fromTeamId toTeamId fromCycleId toCycleId fromParentId toParentId
    fromState { name } toState { name }
    fromAssignee { name } toAssignee { name } fromPriority toPriority fromTitle toTitle
    fromEstimate toEstimate addedLabels { name } removedLabels { name } fromDueDate toDueDate
    fromCycle { number name } toCycle { number name } fromProject { name } toProject { name }
    fromProjectMilestone { name } toProjectMilestone { name } fromTeam { name } toTeam { name }
    fromParent { identifier } toParent { identifier } fromDelegate { name } toDelegate { name }
    fromSlaBreached toSlaBreached fromSlaStartedAt toSlaStartedAt fromSlaBreachesAt toSlaBreachesAt fromSlaType toSlaType
    addedLabelIds removedLabelIds addedToReleaseIds removedFromReleaseIds addedToReleases { name } removedFromReleases { name }
    toConvertedProject { name } toConvertedProjectId attachment { title } attachmentId issueImport { displayName }
    triageResponsibilityTeam { name } triageResponsibilityAutoAssigned triageResponsibilityNotifiedUsers { name }
    updatedDescription archived trashed autoArchived autoClosed relationChanges { identifier type }";

pub(super) const TEMPLATES: Connection =
    connection("TeamTemplates", "team", "templates", 100, "id team { id } type name description icon content sortOrder hasFormFields templateData", &[]);
pub(super) const MEMBERS: Connection = connection("TeamMembers", "team", "members", 100, "id", &[]);
pub(super) const STATES: Connection = connection("TeamStates", "team", "states", 100, "id name type color description position", &[]);
pub(super) const LABELS: Connection = connection("TeamLabels", "team", "labels", 100, LABEL, &[]);
/// A null team in a response may mean hidden access, so the source filters.
pub(super) const WORKSPACE_LABELS: Connection = connection("WorkspaceLabels", "", "issueLabels", 100, LABEL, &[]);
const LABEL: &str = "id name color description isGroup groupType archivedAt retiredBy { id } parent { id } inheritedFrom { id }";
/// Project views name a status by its id; the importer keeps the status category.
pub(super) const PROJECT_STATUSES: Connection = connection("ProjectStatuses", "", "projectStatuses", 100, "id name type", &[]);
pub(super) const TEAMS: Connection = connection("Teams", "", "teams", 100, "id key name visibility parent { id } inheritWorkflowStatuses inheritIssueEstimation defaultIssueState { id } triageEnabled requirePriorityToLeaveTriage
    issueEstimationType issueEstimationAllowZero issueEstimationExtended
    cyclesEnabled timezone cycleDuration cycleCooldownTime cycleStartDay upcomingCycleCount cycleIssueAutoAssignStarted cycleIssueAutoAssignCompleted", &[]);
pub(super) const USERS: Connection = connection("Users", "", "users", 100, "id name displayName email active app admin guest owner", &[]);
const VIEW: &str = "id name description modelName shared team { id } filterData";
pub(super) const TEAM_TABS: Connection = connection("TeamTabs", "", "customViews", 100, VIEW, &[]);
pub(super) const PAGE_TABS: Connection = connection("PageTabs", "", "customViews", 100, VIEW, &[]);
pub(super) const VIEWS: Connection = connection("Views", "", "customViews", 100, VIEW, &[]);
const PERSONAL: &str = "id name description modelName shared team { id } owner { id } filterData";
pub(super) const PRIVATE_VIEWS: Connection = connection("PrivateViews", "", "customViews", 100, PERSONAL, &[]);
pub(super) const PRIVATE_WORKSPACE_VIEWS: Connection = connection("PrivateWorkspaceViews", "", "customViews", 100, PERSONAL, &[]);
const PERSONAL_PROJECT: &str = "id name description modelName shared team { id } owner { id } projectFilterData";
pub(super) const PRIVATE_INITIATIVE_VIEWS: Connection = connection(
    "PrivateInitiativeViews", "", "customViews", 100,
    "id name description modelName shared team { id } owner { id } initiativeFilterData viewPreferencesValues { initiativeGrouping initiativesViewOrdering }",
    &[],
);
pub(super) const PRIVATE_PROJECT_VIEWS: Connection = connection("PrivateProjectViews", "", "customViews", 100, PERSONAL_PROJECT, &[]);
pub(super) const PRIVATE_ISSUE_TABS: Connection = connection("PrivateIssueTabs", "", "customViews", 100, PERSONAL, &[]);
pub(super) const PRIVATE_PROJECT_TABS: Connection = connection("PrivateProjectTabs", "", "customViews", 100, PERSONAL_PROJECT, &[]);
pub(super) const PRIVATE_TEAM_PROJECT_VIEWS: Connection = connection("PrivateTeamProjectViews", "", "customViews", 100, PERSONAL_PROJECT, &[]);
pub(super) const WORKSPACE_VIEWS: Connection = connection("WorkspaceViews", "", "customViews", 100, VIEW, &[]);
pub(super) const CYCLES: Connection = connection("Cycles", "team", "cycles", 100, "id number name description startsAt endsAt completedAt archivedAt
    scopeHistory inProgressScopeHistory completedScopeHistory", &[]);
pub(super) const ISSUES: Connection = connection(
    "Issues",
    "team",
    "issues",
    12,
    "id identifier number title description priority estimate dueDate createdAt updatedAt archivedAt url
    state { id name type } assignee { id } creator { id } parent { id } project { id } cycle { id } projectMilestone { id }",
    &[
        connection("IssueLabels", "issue", "labels", 5, "id name color", &[]),
        connection("IssueComments", "issue", "comments", 5, COMMENT, &[]),
        connection("IssueAttachments", "issue", "attachments", 4, "id title url", &[]),
        connection("IssueRelations", "issue", "relations", 4, "id type relatedIssue { id }", &[]),
        connection("IssueHistory", "issue", "history", 5, HISTORY, &[]),
    ],
);
pub(super) const PROJECTS: Connection = connection(
    "Projects",
    "team",
    "projects",
    10,
    "id name description content archivedAt trashed state status { type } priority lead { id } startDate targetDate",
    &[
        connection("ProjectMilestones", "project", "projectMilestones", 10, "id name description targetDate", &[]),
        connection("ProjectUpdates", "project", "projectUpdates", 5, UPDATE, &[connection("ProjectUpdateComments", "projectUpdate", "comments", 5, COMMENT, &[])]),
        connection("ProjectComments", "project", "comments", 5, COMMENT, &[]),
    ],
);
pub(super) const INITIATIVES: Connection = connection(
    "Initiatives",
    "",
    "initiatives",
    10,
    "id name description content archivedAt trashed status priority owner { id } targetDate targetDateResolution visibility leadTeam { id visibility }",
    &[
        connection("InitiativeProjects", "initiative", "projects", 10, "id", &[]),
        connection("InitiativeUpdates", "initiative", "initiativeUpdates", 5, UPDATE, &[connection("InitiativeUpdateComments", "initiativeUpdate", "comments", 5, COMMENT, &[])]),
    ],
);
pub(super) const DISCUSSION: Connection = connection("InitiativeComments", "", "comments", 100, COMMENT, &[]);
pub(super) const DOCUMENTS: Connection = connection(
    "Documents",
    "",
    "documents",
    20,
    "id title content documentContentId archivedAt trashed isWorkspaceLevel personalUser { id } parentDocument { id }
    project { id } initiative { id } issue { id } team { id } cycle { id team { id } } release { id }",
    &[connection("DocumentComments", "document", "comments", 5, COMMENT, &[])],
);

impl Connection {
    fn selection(&self, inline: bool) -> String {
        let args = match self.operation {
            "Issues" => ", includeArchived: true, includeSubTeams: false",
            // A null team in a response may mean hidden access. Filter on the source,
            // excluding attached tabs (including project and initiative facets).
            "PrivateIssueTabs" => r#", filter: { team: { null: false }, hasFacet: true, shared: { eq: false }, modelName: { eq: "Issue" } }"#,
            "PrivateProjectTabs" => r#", filter: { team: { null: false }, hasFacet: true, shared: { eq: false }, modelName: { eq: "Project" } }"#,
            "TeamTabs" => r#", filter: { team: { null: false }, hasFacet: true, shared: { eq: true }, modelName: { in: ["Issue", "Project"] } }"#,
            "PageTabs" => r#", filter: { team: { null: true }, hasFacet: true, shared: { eq: true }, modelName: { in: ["Issue", "Project"] } }"#,
            // Shared views of any kind: one Tangent has no view for is counted, not dropped here.
            "Views" => ", filter: { team: { null: false }, hasFacet: false, shared: { eq: true } }",
            "PrivateViews" => r#", filter: { team: { null: false }, hasFacet: false, shared: { eq: false }, modelName: { eq: "Issue" } }"#,
            "PrivateWorkspaceViews" => r#", filter: { team: { null: true }, hasFacet: false, shared: { eq: false }, modelName: { eq: "Issue" } }"#,
            "PrivateTeamProjectViews" => r#", filter: { team: { null: false }, hasFacet: false, shared: { eq: false }, modelName: { eq: "Project" } }"#,
            "PrivateInitiativeViews" => r#", filter: { team: { null: true }, hasFacet: false, shared: { eq: false }, modelName: { eq: "Initiative" } }"#,
            "PrivateProjectViews" => r#", filter: { team: { null: true }, hasFacet: false, shared: { eq: false }, modelName: { eq: "Project" } }"#,
            "WorkspaceViews" => ", filter: { team: { null: true }, hasFacet: false, shared: { eq: true } }",
            // Lists leave archived rows out unless asked. A deleted row never comes back this way.
            "Cycles" | "Projects" | "ProjectMilestones" | "ProjectUpdates" | "Initiatives" | "InitiativeProjects" | "InitiativeUpdates" | "Documents" | "TeamLabels" | "ProjectStatuses" => ", includeArchived: true",
            "WorkspaceLabels" => ", filter: { team: { null: true } }, includeArchived: true",
            "Users" => ", includeDisabled: true",
            "InitiativeComments" => ", filter: { initiative: { id: { eq: $id } } }",
            _ => "",
        };
        let (size, after) = if inline {
            (self.size, "")
        } else if self.operation == "IssueHistory" {
            // Many fields can change at once. Bound the cost of standalone history pages.
            (50, ", after: $after")
        } else if self.nested.is_empty() {
            (100, ", after: $after")
        } else {
            (self.size, ", after: $after")
        };
        let mut fields = self.fields.to_string();
        match self.operation {
            "WorkspaceViews" => fields.push_str(&format!(" projectFilterData initiativeFilterData organizationViewPreferences {{ preferences {{ {} {} initiativeGrouping initiativesViewOrdering }} }}", super::display::FIELDS, super::project_views::FIELDS)),
            "Views" | "PageTabs" | "TeamTabs" => fields.push_str(&format!(" projectFilterData organizationViewPreferences {{ preferences {{ {} {} }} }}", super::display::FIELDS, super::project_views::FIELDS)),
            "PrivateProjectTabs" | "PrivateTeamProjectViews" | "PrivateProjectViews" => fields.push_str(&format!(" viewPreferencesValues {{ {} }}", super::project_views::FIELDS)),
            "PrivateIssueTabs" | "PrivateViews" | "PrivateWorkspaceViews" => fields.push_str(&format!(" viewPreferencesValues {{ {} }}", super::display::FIELDS)),
            _ => {}
        }
        for child in self.nested {
            fields.push(' ');
            fields.push_str(&child.selection(true));
        }
        format!("{}(first: {size}{after}{args}) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ {fields} }} }}", self.field)
    }

    fn query(&self) -> String {
        let mut selection = self.selection(false);
        let mut args = "$after: String".to_owned();
        if !self.parent.is_empty() {
            args.push_str(", $id: String!");
            selection = format!("{}(id: $id) {{ {selection} }}", self.parent);
        } else if self.operation == "InitiativeComments" {
            args.push_str(", $id: ID!");
        }
        format!("query Import{}({args}) {{ {selection} }}", self.operation)
    }

    pub(super) async fn fetch(&self, http: &Http<'_>, url: &str, id: Option<&str>) -> Result<Vec<Json>, String> {
        self.collect(http, url, id, None).await
    }

    // Recursion follows the static selection tree (at most three levels).
    // Page traversal itself is iterative, even on a very large workspace.
    async fn collect(&self, http: &Http<'_>, url: &str, id: Option<&str>, mut inline: Option<Json>) -> Result<Vec<Json>, String> {
        let mut cursors = HashSet::new();
        let mut after = None;
        let mut rows = vec![];
        loop {
            let mut page = if let Some(first) = inline.take() {
                first
            } else {
                let mut vars = json!({"after":after});
                if let Some(id) = id {
                    vars["id"] = json!(id);
                }
                let mut data = gql(http, url, &self.query(), vars).await?;
                let parent = if self.parent.is_empty() { &mut data } else { &mut data[self.parent] };
                parent.get_mut(self.field).ok_or_else(|| format!("Linear omitted {}", self.field))?.take()
            };
            after = next_cursor(&page, &mut cursors).map_err(|e| format!("Linear {}: {e}", self.field))?;
            let nodes = page["nodes"].as_array_mut().ok_or_else(|| format!("Linear omitted {} nodes", self.field))?;
            for mut node in nodes.drain(..) {
                for child in self.nested {
                    let first = node.get_mut(child.field).ok_or_else(|| format!("Linear omitted {}", child.field))?.take();
                    let id = node["id"].as_str().ok_or("Linear returned a node without an ID")?;
                    let items = Box::pin(child.collect(http, url, Some(id), Some(first))).await?;
                    node[child.field] = Json::Object([("nodes".into(), Json::Array(items))].into_iter().collect());
                }
                rows.push(node);
            }
            if after.is_none() {
                return Ok(rows);
            }
        }
    }
}

fn next_cursor(page: &Json, seen: &mut HashSet<String>) -> Result<Option<String>, &'static str> {
    let info = &page["pageInfo"];
    if !info["hasNextPage"].as_bool().ok_or("missing pagination info")? {
        return Ok(None);
    }
    let cursor = info["endCursor"].as_str().filter(|s| !s.trim().is_empty()).ok_or("missing cursor")?;
    if !seen.insert(cursor.to_owned()) {
        return Err("repeated cursor");
    }
    Ok(Some(cursor.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // With --nocapture the parity check validates these exact documents
    // against the published schema, including rarely used nested cursors.
    #[test]
    fn import_queries() {
        fn check(query: &str) {
            async_graphql::parser::parse_query(query).unwrap();
            println!("IMPORT_QUERY {}", json!(query));
        }
        fn walk(c: &Connection) {
            check(&c.query());
            for child in c.nested {
                walk(child);
            }
        }
        for c in [TEAMS, USERS, ISSUES, CYCLES, PROJECTS, INITIATIVES, DISCUSSION, DOCUMENTS, TEAM_TABS, PAGE_TABS, PRIVATE_ISSUE_TABS, PRIVATE_PROJECT_TABS, VIEWS, WORKSPACE_VIEWS, PRIVATE_VIEWS, PRIVATE_WORKSPACE_VIEWS, PRIVATE_PROJECT_VIEWS, PRIVATE_TEAM_PROJECT_VIEWS, PRIVATE_INITIATIVE_VIEWS, TEMPLATES, STATES, MEMBERS, LABELS, WORKSPACE_LABELS, PROJECT_STATUSES] {
            walk(&c);
        }
        check(super::super::DOCUMENT_HISTORY);
    }

    #[test]
    fn invalid_pagination_never_reports_a_complete_import() {
        let mut seen = HashSet::new();
        for invalid in [json!({}), json!({"hasNextPage":true}), json!({"hasNextPage":true,"endCursor":""})] {
            assert!(next_cursor(&json!({"pageInfo":invalid}), &mut seen).is_err());
        }
        let page = json!({"pageInfo":{"hasNextPage":true,"endCursor":"next"}});
        assert_eq!(next_cursor(&page, &mut seen), Ok(Some("next".into())));
        assert_eq!(next_cursor(&page, &mut seen), Err("repeated cursor"));
    }
}
