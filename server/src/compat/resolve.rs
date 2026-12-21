//! The one resolver every schema field uses. It answers from `model.rs`; for a short, explicit
//! list of fields describing features Tangent does not have (cycles, projects, SLAs, …) it
//! returns the empty value that is true for Tangent (`null`, `false`, `0`, `[]`, `{}`).
//! Anything else is a clear "not supported" error rather than made-up data.

use super::model::{self, Obj, Out};
use super::schema::{FieldMeta, Shape};
use super::{Env, internal, unsupported};
use async_graphql::dynamic::{FieldValue, ResolverContext};
use async_graphql::{Name, Result, Value};
use serde_json::{Map, Value as Json};

/// Fields whose feature does not exist in Tangent, so their empty value is the truth.
const NOT_APPLICABLE: &[(&str, &str)] = &[
    (
        "User",
        "description statusEmoji avatarUrl lastSeen disableReason statusLabel statusUntilAt gitHubUserId title timezone \
         archivedAt calendarHash app supportsAgentSessions guest",
    ),
    (
        "Team",
        "description cycleLockToActive securitySettings \
         integrationsSettings scimGroupName defaultTemplateForMembers \
         defaultTemplateForNonMembers defaultIssueEstimate defaultTemplateForMembersId defaultTemplateForNonMembersId \
         ledInitiativeCount parent defaultProjectTemplate retiredAt \
         viewerMembership mergeWorkflowState draftWorkflowState startWorkflowState mergeableWorkflowState \
         reviewWorkflowState archivedAt allMembersCanJoin requirePriorityToLeaveTriage autoCloseChildIssues \
         cycleIssueAutoAssignCompleted autoCloseParentIssues cycleIssueAutoAssignStarted initiativesEnabled scimManaged \
         inheritIssueEstimation inheritWorkflowStatuses viewerCanJoin viewerCanLeave \
         aiDiscussionSummariesEnabled aiThreadSummariesEnabled \
         groupIssueHistory slackIssueComments slackNewIssue slackIssueStatuses markedAsDuplicateWorkflowState \
         issueOrderingNoPriorityFirst issueSortOrderDefaultToBottom",
    ),
    ("WorkflowState", "description inheritedFrom archivedAt"),
    ("IssueLabel", "groupType inheritedFrom creator retiredBy lastAppliedAt retiredAt"),
    (
        "Issue",
        "slaBreachesAt reactionData slaType customerTicketCount reactions delegate \
         botActor favorite sourceComment syncedWith externalUserCreator asksExternalUserRequester \
         integrationSourceType asksRequester lastAppliedTemplate recurringIssueTemplate \
         addedToProjectAt autoArchivedAt autoClosedAt snoozedBy slaHighRiskAt slaMediumRiskAt slaStartedAt triagedAt \
         startedTriageAt snoozedUntilAt",
    ),
    (
        "Comment",
        "reactionData reactions documentContentId initiativeId initiativeUpdateId projectId botActor \
         documentContent agentSession externalThread syncedWith externalUser initiative initiativeUpdate project \
         resolvingComment quotedText resolvedAt onBehalfOf resolvingUser resolvingCommentId \
         archivedAt",
    ),
    ("Webhook", "archivedAt"),
    (
        "Project",
        "content convertedFromIssue documentContent favorite \
         integrationsSettings lastAppliedTemplate microsoftTeamsChannelId projectUpdateRemindersPausedUntilAt \
         slackChannelId syncedWith updateReminderFrequency updateReminderFrequencyInWeeks updateRemindersDay \
         updateRemindersHour startedAt completedIssueCountHistory completedScopeHistory inProgressScopeHistory \
         issueCountHistory scopeHistory slackIssueComments slackIssueStatuses slackNewIssue",
    ),
    (
        "Cycle",
        "archivedAt autoArchivedAt description inheritedFrom",
    ),
    ("ProjectMilestone", "archivedAt documentContent"),
    ("ProjectUpdate", "archivedAt shortSummary"),
    ("IssueRelation", "archivedAt"),
    (
        "CustomView",
        "archivedAt feedItemFilterData filterTimezone initiativeFilterData organizationViewPreferences projectFilterData \
         userViewPreferences viewPreferencesValues updatedBy",
    ),
    (
        "IssueNotification",
        "archivedAt botActor emailedAt externalUserActor parentComment parentCommentId reactionEmoji subscriptions unsnoozedAt",
    ),
    (
        "Favorite",
        "archivedAt customer document folderName initiative initiativeTab liveFolderDefinition liveFolderPreset parent \
         pipelineTab predefinedViewTeam predefinedViewType projectTab projectTeam release releaseNote releasePipeline \
         workflowDefinition",
    ),
    ("Attachment", "archivedAt bodyData externalUserCreator originalIssue"),
    ("EntityExternalLink", "archivedAt creator initiative"),
    ("ProjectLabel", "archivedAt creator description groupType inheritedFrom lastAppliedAt parent retiredBy team"),
    ("TeamMembership", "archivedAt"),
    ("ProjectStatus", "archivedAt description"),
    (
        "Organization",
        "allowedFileUploadContentTypes authSettings customersConfiguration defaultFeedSummarySchedule previousUrlKeys \
         periodUploadVolume securitySettings slackProjectChannelIntegration logoUrl initiativeUpdateRemindersHour \
         projectUpdateRemindersHour defaultHomeView defaultHomeViewTargetId customerCount \
         deletionRequestedAt trialStartsAt trialEndsAt initiativeUpdateReminderFrequencyInWeeks \
         projectUpdateReminderFrequencyInWeeks projectStatuses subscription fiscalYearStartMonth archivedAt \
         hipaaComplianceEnabled samlEnabled scimEnabled roadmapEnabled gitLinkbackDescriptionsEnabled releasesEnabled \
         customersEnabled gitLinkbackMessagesEnabled gitPublicLinkbackMessagesEnabled feedEnabled \
         suggestedBranchNameEnabled pullRequestTourEnabled aiDiscussionSummariesEnabled aiThreadSummariesEnabled \
         hideNonPrimaryOrganizations allowMembersToInvite restrictTeamCreationToAdmins restrictLabelManagementToAdmins \
         allowedAuthServices",
    ),
];

/// Schema types answered by the same Tangent object as another type.
fn canonical(ty: &str) -> &str {
    match ty {
        "IssueSearchResult" => "Issue",
        "DocumentSearchResult" => "Document",
        "ProjectSearchResult" => "Project",
        other => other,
    }
}

pub fn not_applicable(ty: &str, field: &str) -> bool {
    let ty = canonical(ty);
    NOT_APPLICABLE.iter().any(|(t, fields)| *t == ty && fields.split_whitespace().any(|f| f == field))
}

fn empty(meta: &FieldMeta) -> Result<Option<FieldValue<'static>>> {
    Ok(match meta.ret {
        Shape::Nullable => None,
        Shape::List => Some(FieldValue::list(Vec::<FieldValue>::new())),
        Shape::Bool => Some(FieldValue::value(false)),
        Shape::Number => Some(FieldValue::value(0)),
        Shape::JsonObject => Some(FieldValue::value(Value::Object(Default::default()))),
        Shape::Other => return Err(internal(format!("{}.{} has no empty value", meta.ty, meta.field))),
    })
}

/// Arguments as JSON; explicit `null` arguments are treated as absent.
pub fn args(ctx: &ResolverContext<'_>) -> Map<String, Json> {
    ctx.args
        .iter()
        .filter_map(|(k, v)| {
            let j = v.as_value().clone().into_json().ok()?;
            (!j.is_null()).then(|| (k.to_string(), j))
        })
        .collect()
}

/// An object resolved with its own `Env` rather than the request's. Subscription events carry
/// the caller's access as it was when the event arrived, and so does everything nested in them.
pub struct Scoped {
    pub env: std::sync::Arc<Env>,
    pub obj: Obj,
}

/// An object for the next selection. Fields typed as an interface (`Notification`) need the
/// concrete type named.
pub(crate) fn object(obj: Obj, iface: bool, scope: Option<&std::sync::Arc<Env>>) -> FieldValue<'static> {
    let name = match (&obj, iface) {
        // Union members are named; a concrete type kept as `Typed` must not be wrapped.
        (Obj::Typed(name, _), _) if *name != super::triage_api::TYPE => Some(*name),
        (Obj::Row(kind, _), true) => Some(kind.linear_name()),
        _ => None,
    };
    let value = match scope {
        Some(env) => FieldValue::owned_any(Scoped { env: env.clone(), obj }),
        None => FieldValue::owned_any(obj),
    };
    match name {
        Some(name) => value.with_type(name),
        None => value,
    }
}

fn into_field(out: Out, iface: bool, scope: Option<&std::sync::Arc<Env>>) -> Result<Option<FieldValue<'static>>> {
    Ok(match out {
        Out::Null => None,
        Out::Val(Json::Null) => None,
        Out::Val(j) => Some(FieldValue::value(Value::from_json(j).map_err(internal)?)),
        Out::Enum(e) => Some(FieldValue::value(Value::Enum(Name::new(e)))),
        Out::One(obj) => Some(object(obj, iface, scope)),
        Out::Many(objs) => Some(FieldValue::list(objs.into_iter().map(|o| object(o, iface, scope)))),
    })
}

pub fn field<'a>(ctx: &ResolverContext<'a>, meta: &'static FieldMeta) -> Result<Option<FieldValue<'a>>> {
    let scoped = ctx.parent_value.downcast_ref::<Scoped>();
    let env = match scoped {
        Some(s) => &*s.env,
        None => ctx.data::<Env>()?,
    };
    let scope = scoped.map(|s| &s.env);
    let args = args(ctx);
    let out = match meta.ty {
        // This request's own budgets, as the HTTP handler measured them (`limits::Status`).
        "Query" if meta.field == "rateLimitStatus" => ctx.data_opt::<super::limits::Status>().map(|s| Out::One(Obj::Plain(s.0.clone()))),
        "Query" => super::query::root(env, &args, meta.field)?,
        "Mutation" => super::mutation::root(env, &args, meta.field)?,
        _ => {
            let parent = match scoped {
                Some(s) => &s.obj,
                None => ctx.parent_value.try_downcast_ref::<Obj>()?,
            };
            model::field(env, &args, parent, meta.field)?
        }
    };
    match out {
        Some(out) => into_field(out, meta.iface, scope),
        None if not_applicable(meta.ty, meta.field) => empty(meta),
        None => Err(unsupported(format!(
            "Tangent does not support `{}.{}` yet (see docs/integrations/linear-compat.md)",
            meta.ty, meta.field
        ))),
    }
}
