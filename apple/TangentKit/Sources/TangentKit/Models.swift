import Foundation

public protocol Record: Identifiable, Hashable, Sendable where ID == String {
    static var entity: String { get }
    init?(row: Row)
}

public enum Dates {
    nonisolated(unsafe) static let fractional: ISO8601DateFormatter = {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return f
    }()
    nonisolated(unsafe) static let plain = ISO8601DateFormatter()

    public static func parse(_ s: String?) -> Date? {
        guard let s else { return nil }
        return fast(s) ?? fractional.date(from: s) ?? plain.date(from: s)
    }

    /// Parses the server's fixed format `YYYY-MM-DDTHH:MM:SS(.mmm)Z` without a formatter.
    static func fast(_ s: String) -> Date? {
        var u = s.utf8.makeIterator()
        func num(_ n: Int) -> Int? {
            var v = 0
            for _ in 0..<n { guard let c = u.next(), c >= 48, c <= 57 else { return nil }; v = v * 10 + Int(c - 48) }
            return v
        }
        func expect(_ ch: UInt8) -> Bool { u.next() == ch }
        guard let y = num(4), expect(45), let mo = num(2), expect(45), let d = num(2), expect(84),
              let h = num(2), expect(58), let mi = num(2), expect(58), let sec = num(2) else { return nil }
        var ms = 0
        var next = u.next()
        if next == 46 { // '.'
            var digits = 0
            while let c = u.next() {
                if c >= 48, c <= 57 { if digits < 3 { ms = ms * 10 + Int(c - 48) }; digits += 1 } else { next = c; break }
            }
            for _ in digits..<3 where digits < 3 { ms *= 10 }
        }
        guard next == 90 /* Z */ else { return nil }
        // Days from civil (Howard Hinnant).
        let yy = mo <= 2 ? y - 1 : y
        let era = (yy >= 0 ? yy : yy - 399) / 400
        let yoe = yy - era * 400
        let doy = (153 * (mo + (mo > 2 ? -3 : 9)) + 2) / 5 + d - 1
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy
        let days = era * 146_097 + doe - 719_468
        let t = Double(days * 86_400 + h * 3600 + mi * 60 + sec) + Double(ms) / 1000
        return Date(timeIntervalSince1970: t)
    }

    static func now() -> String { fractional.string(from: Date()) }
}

public struct User: Record {
    public static let entity = "users"
    public let id: String
    public var name: String
    public var email: String?
    public var color: String
    /// `person`, or `system` for the actors integrations write as (GitHub, Inbound).
    public var kind: String
    /// `owner`, `admin`, `member` or `guest`. Read-only over sync; admins change it over HTTP
    /// (`MemberAdminAPI`).
    public var role: String
    /// Suspended and departed people keep their history but can't sign in.
    public var active: Bool
    /// When they left or were removed from the workspace (departed), if they did.
    public var departedAt: String?
    /// Their own unique handle and uploaded picture (`Account.swift`).
    public var handle: String?
    public var avatarUrl: String?
    /// The name they set. `name` is how I see them: this, or their handle when my settings
    /// say so (`Workspace.displayed`).
    public var fullName: String
    /// Away until then: triage duty's round robin skips them meanwhile (`Workspace+Rules.swift`).
    public var awayUntil: Date? = nil
    /// An installed agent app's user (`AgentSessions.swift`): mentionable and delegatable,
    /// never a member. `agentTeams` nil: every team its install sees.
    public var isAgent: Bool = false
    public var agentTeams: [String]? = nil
    /// What the install's scopes allow: `app:mentionable` (offered in @-mentions) and
    /// `app:assignable` (offered in the Delegate menu). A server that doesn't send them
    /// leaves both on.
    public var agentMentionable: Bool = true
    public var agentAssignable: Bool = true
    /// The one person who may give this agent work, or nil for everyone in its teams.
    public var agentOnlyFor: String? = nil
    /// Its owner paused it: it gets no work.
    public var agentPaused: Bool = false
    /// The person who installed it.
    public var agentOwnerId: String? = nil

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.name = name
        self.fullName = name
        self.handle = row["handle"]?.string
        self.avatarUrl = row["avatar_url"]?.string
        self.email = row["email"]?.string
        self.color = row["color"]?.string ?? "#8A8F98"
        self.kind = row["kind"]?.string ?? "person"
        self.role = row["role"]?.string ?? "member"
        self.active = row["active"]?.bool ?? true
        self.departedAt = row["departed_at"]?.string
        self.awayUntil = Dates.parse(row["away_until"]?.string)
        if let agent = row["agent"]?.object {
            self.isAgent = true
            self.agentTeams = agent["teams"]?.array?.compactMap(\.string)
            self.agentMentionable = agent["mentionable"]?.bool ?? true
            self.agentAssignable = agent["assignable"]?.bool ?? true
            self.agentOnlyFor = agent["only_for"]?.string
            self.agentPaused = agent["paused"]?.bool ?? false
            self.agentOwnerId = agent["owner_id"]?.string
        }
    }

    /// Owners and admins run the workspace.
    public var isAdmin: Bool { role == "owner" || role == "admin" }
    public var isOwner: Bool { role == "owner" }
    /// Guests reach only the teams they were added to.
    public var isGuest: Bool { role == "guest" }
    /// Active, suspended or departed (pending people are invites, not users).
    public var memberState: MemberState { active ? .active : (departedAt == nil ? .suspended : .departed) }

    /// Integration actors: shown on what they did, never offered as assignees or mentions.
    public var isSystem: Bool { kind == "system" }

    /// From the name they set, even when I see people by handle (PREF-02).
    public var initials: String {
        let parts = fullName.split(separator: " ").prefix(2)
        return parts.compactMap { $0.first.map(String.init) }.joined().uppercased()
    }
}

public struct Team: Record {
    public static let entity = "teams"
    public let id: String
    public var key: String
    public var name: String
    public var color: String
    public var issueSeq: Int
    /// A symbol name or one emoji; nil shows the first letter.
    public var icon: String?
    /// What the team is for.
    public var description: String? = nil
    /// IANA time zone name, e.g. "Europe/Zurich". Cycles start and end at midnight in it.
    public var timezone: String
    public var cyclesEnabled: Bool
    /// Someone switched cycles off here. False: they never ran, so the Cycles page offers to
    /// start them. Nil on a server from before the difference.
    public var cyclesOff: Bool?
    /// Whether the team's Cycles page is in the sidebar and menus.
    public var showsCycles: Bool { cyclesEnabled || cyclesOff == false }
    public var cycleDurationWeeks: Int
    /// 0 = Sunday … 6 = Saturday.
    public var cycleStartDay: Int
    public var cycleCooldownWeeks: Int
    public var upcomingCycleCount: Int
    /// Keys this team had before; identifiers using them still refer to its issues.
    public var previousKeys: [String]
    /// Record minor changes (titles, estimates, labels…) in issue history, not just status
    /// and assignee.
    public var verboseHistory: Bool
    /// Pull request stage → state id the connector moves linked issues to. A `nil` value means
    /// "do nothing"; a missing `merged` key means the team's first completed state.
    public var githubPRStates: [String: String?]
    /// Overrides of `githubPRStates` for pull requests into matching target branches
    /// (`github_pr_states.branches`, see `PRBranchRule`).
    public var prBranchRules: [PRBranchRule] = []
    /// The backlog or unstarted status new issues start in; nil means the first unstarted one.
    public var defaultStateId: String?
    /// Estimate settings (see `EstimateSettings`).
    public var estimates: EstimateSettings
    /// Private teams: only their members (and admins, who manage them) see their issues.
    public var isPrivate: Bool
    /// The directory group this team's members come from while SCIM is on (SEC-14); nil when
    /// people join and leave it in Tangent.
    public var idpGroup: String? = nil
    /// Sub-issue status sync: close a parent once all its sub-issues are closed, and close a
    /// closing parent's open sub-issues (`server/src/relations.rs`).
    public var autoCloseParent: Bool
    public var autoCloseChildren: Bool
    /// Cycles begin no earlier than this date ("YYYY-MM-DD", snapped to the start day).
    public var cycleFirstStart: String?
    /// Started issues without a cycle join the current (else next) cycle.
    public var cycleAutoAddStarted: Bool
    /// Completed issues without a cycle join the current (else just-ended) cycle.
    public var cycleAutoAddCompleted: Bool
    /// Issues finished between cycles count for the cycle that just ended.
    public var cycleLateCredit: Bool
    /// Triage duty (`server/src/triage_duty.rs`): who looks after the triage queue now. An
    /// unassigned issue that lands in triage is assigned to the first of them.
    public var triageOwnerIds: [String]
    /// The on-call schedule (name or id) whose shift changes set `triageOwnerIds`.
    public var triageSchedule: String?
    /// Triage responsibility and SLAs (`Workspace+Rules.swift`): assign in turn or alert, who
    /// was assigned last, and the team's SLA settings.
    public var triageDutyMode: TriageDutyMode = .assign
    public var triageRotationLast: String? = nil
    public var slaEnabled = false
    public var slaWorkWeek: SLAWorkWeek = .monFri
    public var slaStartAtCreation = false
    /// The triage queue (`server/src/triage.rs`): on when the team has its triage status. New
    /// issues from integrations and from people outside the team start there.
    public var triageEnabled: Bool
    /// An issue needs a priority before it is accepted out of triage.
    public var triageRequirePriority: Bool
    /// An AI recap is written when a thread on the team's issues is resolved (ISS-30).
    public var resolvedThreadSummaries = false
    /// Templates applied to new issues: by the team's members, and by everyone else.
    public var defaultTemplateId: String?
    public var nonmemberTemplateId: String?
    /// Team owners' settings (`server/src/teams.rs`, `TeamRules`): `open` or `invite` joining,
    /// whether ordinary members add and remove people, and owner-only configuration.
    public var joinPolicy: String
    public var membersManage: Bool
    public var ownerOnlyConfig: Bool
    /// Per-area owner-only settings (MEM-11, `TeamArea`) and who shares single issues outside
    /// the team (`IssueSharing.swift`): `members`/`owners`, and `off`/`owners`/`members`.
    public var labelManagement = "members"
    public var templateManagement = "members"
    public var viewManagement = "members"
    public var issueSharing = "off"
    /// Only the team's name and key reach me, for an issue shared with me (TEAM-17); the team
    /// itself stays out of every list.
    public var sharedOnly = false
    /// Retired teams are read-only and leave the sidebar; deleted ones sit in Recently deleted.
    public var retiredAt: Date?
    public var deletedAt: Date?
    /// Issue lifecycle (`server/src/lifecycle.rs`): close open issues idle this many 30-day
    /// months into `autoCloseStateId` (else the first canceled status), and archive finished
    /// ones idle this long. 0 is off.
    public var autoCloseMonths: Int = 0
    public var autoCloseStateId: String? = nil
    public var autoArchiveMonths: Int = 6
    /// The team has its own project statuses instead of the workspace's (`ProjectTaxonomy.swift`).
    public var projectStatusesCustom = false
    /// Sub-teams (`SubTeams.swift`, `server/src/subteams.rs`): the parent team, whether the
    /// parent's workflow and estimates are used, and who finds it under a private parent
    /// (`restricted` or `private`).
    public var parentTeamId: String? = nil
    public var inheritWorkflow = false
    public var inheritEstimates = false
    public var subteamAccess = "restricted"
    /// How many people are in the team (`teams.member_count`, kept by the server). People who
    /// find a restricted sub-team without being in it get the number, not the members.
    public var memberCount: Int? = nil

    /// The stages of `githubPRStates`, in order.
    public static let prStages = ["draft", "open", "review_requested", "ready_to_merge", "merged"]

    public init?(row: Row) {
        guard let id = row["id"]?.string, let key = row["key"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.key = key
        self.name = name
        self.color = row["color"]?.string ?? "#6E79D6"
        self.projectStatusesCustom = row["project_statuses_custom"]?.bool ?? false
        self.issueSeq = row["issue_seq"]?.int ?? 0
        self.icon = row["icon"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        self.description = row["description"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        self.timezone = row["timezone"]?.string ?? "UTC"
        self.cyclesEnabled = row["cycles_enabled"]?.bool ?? false
        self.cyclesOff = row["cycles_off"]?.bool
        self.cycleDurationWeeks = row["cycle_duration_weeks"]?.int ?? 2
        self.cycleStartDay = row["cycle_start_day"]?.int ?? 1
        self.cycleCooldownWeeks = row["cycle_cooldown_weeks"]?.int ?? 0
        self.upcomingCycleCount = row["upcoming_cycle_count"]?.int ?? 2
        self.previousKeys = row["previous_keys"]?.array?.compactMap(\.string) ?? []
        self.verboseHistory = row["verbose_history"]?.bool ?? false
        let prRules = row["github_pr_states"]?.object ?? [:]
        self.githubPRStates = prRules.filter { $0.key != "branches" }.mapValues { $0.string }
        self.prBranchRules = (prRules["branches"]?.array ?? []).compactMap(PRBranchRule.init(json:))
        self.defaultStateId = row["default_state_id"]?.string
        self.estimates = EstimateSettings(row: row)
        self.isPrivate = row["private"]?.bool ?? false
        self.idpGroup = row["idp_group"]?.string
        self.autoCloseParent = row["auto_close_parent"]?.bool ?? false
        self.autoCloseChildren = row["auto_close_children"]?.bool ?? false
        self.cycleFirstStart = row["cycle_first_start"]?.string
        self.cycleAutoAddStarted = row["cycle_auto_add_started"]?.bool ?? false
        self.cycleAutoAddCompleted = row["cycle_auto_add_completed"]?.bool ?? false
        self.cycleLateCredit = row["cycle_late_credit"]?.bool ?? false
        self.triageOwnerIds = row["triage_owner_ids"]?.array?.compactMap(\.string) ?? []
        self.triageSchedule = row["triage_schedule"]?.string
        self.triageDutyMode = row["triage_duty_mode"]?.string.flatMap(TriageDutyMode.init(rawValue:)) ?? .assign
        self.triageRotationLast = row["triage_rotation_last"]?.string
        self.slaEnabled = row["sla_enabled"]?.bool ?? false
        self.slaWorkWeek = row["sla_work_week"]?.string.flatMap(SLAWorkWeek.init(rawValue:)) ?? .monFri
        self.slaStartAtCreation = row["sla_start_at_creation"]?.bool ?? false
        self.triageEnabled = row["triage_enabled"]?.bool ?? true
        self.triageRequirePriority = row["triage_require_priority"]?.bool ?? false
        self.resolvedThreadSummaries = row["resolved_thread_summaries"]?.bool ?? false
        self.defaultTemplateId = row["default_template_id"]?.string
        self.nonmemberTemplateId = row["nonmember_template_id"]?.string
        self.joinPolicy = row["join_policy"]?.string ?? "open"
        self.membersManage = row["members_manage"]?.bool ?? false
        self.ownerOnlyConfig = row["owner_only_config"]?.bool ?? false
        self.labelManagement = row["label_management"]?.string ?? "members"
        self.templateManagement = row["template_management"]?.string ?? "members"
        self.viewManagement = row["view_management"]?.string ?? "members"
        self.issueSharing = row["issue_sharing"]?.string ?? "off"
        self.sharedOnly = row["shared_only"]?.bool ?? false
        self.retiredAt = Dates.parse(row["retired_at"]?.string)
        self.deletedAt = Dates.parse(row["deleted_at"]?.string)
        self.autoCloseMonths = row["auto_close_months"]?.int ?? 0
        self.autoCloseStateId = row["auto_close_state_id"]?.string
        self.autoArchiveMonths = row["auto_archive_months"]?.int ?? 6
        self.parentTeamId = row["parent_team_id"]?.string
        self.inheritWorkflow = row["inherit_workflow"]?.bool ?? false
        self.inheritEstimates = row["inherit_estimates"]?.bool ?? false
        self.subteamAccess = row["subteam_access"]?.string ?? "restricted"
        self.memberCount = row["member_count"]?.int
    }
}

public enum StateType: String, CaseIterable, Sendable {
    case triage, backlog, unstarted, started, completed, canceled

    /// Display order of groups in lists.
    public var rank: Int {
        switch self {
        case .triage: 0
        case .started: 1
        case .unstarted: 2
        case .backlog: 3
        case .completed: 4
        case .canceled: 5
        }
    }

    public var isClosed: Bool { self == .completed || self == .canceled }

    /// Order of categories in a workflow (settings, pickers): triage first, canceled last.
    public var order: Int { Self.allCases.firstIndex(of: self) ?? 0 }

    public var categoryTitle: String {
        switch self {
        case .triage: "Triage"
        case .backlog: "Backlog"
        case .unstarted: "Unstarted"
        case .started: "Started"
        case .completed: "Completed"
        case .canceled: "Canceled"
        }
    }

    public var defaultColor: String {
        switch self {
        case .triage: "#FC7840"
        case .backlog: "#8A8F98"
        case .unstarted: "#C9CBD1"
        case .started: "#F0BF00"
        case .completed: "#6E79D6"
        case .canceled: "#8A8F98"
        }
    }
}

public struct WorkflowState: Record {
    public static let entity = "workflow_states"
    public let id: String
    public var teamId: String
    public var name: String
    public var type: StateType
    public var color: String
    public var position: Double
    public var description: String?
    /// The reserved Duplicate status: it cannot be renamed, recategorised or deleted.
    public var locked: Bool
    /// The parent team's status this one mirrors, in a sub-team that uses its parent's workflow.
    public var inheritedFrom: String? = nil

    public init?(row: Row) {
        guard let id = row["id"]?.string, let teamId = row["team_id"]?.string, let name = row["name"]?.string,
              let type = row["type"]?.string.flatMap(StateType.init(rawValue:)) else { return nil }
        self.id = id
        self.teamId = teamId
        self.name = name
        self.type = type
        self.color = row["color"]?.string ?? "#8A8F98"
        self.position = row["position"]?.double ?? 0
        self.description = row["description"]?.string
        self.locked = row["locked"]?.bool ?? false
        self.inheritedFrom = row["inherited_from"]?.string
    }

    /// Fraction of the circle filled in the status icon for started states.
    public var progress: Double {
        switch type {
        case .started: name.lowercased().contains("review") ? 0.75 : 0.5
        case .completed: 1
        default: 0
        }
    }
}

public struct Label: Record {
    public static let entity = "labels"
    public let id: String
    public var teamId: String?
    public var name: String
    public var color: String
    /// A short explanation, shown on hover wherever the label is applied.
    public var description: String?
    /// The group this label sits in (one level deep).
    public var parentId: String?
    /// A group holds labels and is never applied itself.
    public var isGroup: Bool
    /// A single-pick group: an issue carries at most one of its labels.
    public var exclusive: Bool
    /// Archived labels stay on issues but cannot be newly applied.
    public var archivedAt: Date?
    public var createdAt: Date?

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.teamId = row["team_id"]?.string
        self.name = name
        self.color = row["color"]?.string ?? "#8A8F98"
        self.description = row["description"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        self.parentId = row["parent_id"]?.string
        self.isGroup = row["is_group"]?.bool ?? (row["is_group"]?.int == 1)
        self.exclusive = row["exclusive"]?.bool ?? (row["exclusive"]?.int == 1)
        self.archivedAt = Dates.parse(row["archived_at"]?.string)
        self.createdAt = Dates.parse(row["created_at"]?.string)
    }

    public var isArchived: Bool { archivedAt != nil }
}

public enum Priority: Int, CaseIterable, Sendable {
    case none = 0, urgent = 1, high = 2, medium = 3, low = 4

    public var title: String {
        switch self {
        case .none: "No priority"
        case .urgent: "Urgent"
        case .high: "High"
        case .medium: "Medium"
        case .low: "Low"
        }
    }

    /// Sort rank: urgent first, no priority last.
    public var rank: Int { self == .none ? 5 : rawValue }

    /// Menu order used by pickers.
    public static let menuOrder: [Priority] = [.none, .urgent, .high, .medium, .low]
}

public struct Issue: Record {
    public static let entity = "issues"
    /// Identifier and reporting fields only. The description has not been fetched.
    public var isArchiveReference = false
    /// The description is on the server but not in memory: `description` is empty and says
    /// nothing. Show a quiet placeholder, never "No description" (`Workspace+Details.swift`).
    public var isTextMissing = false
    public let id: String
    public var teamId: String
    public var number: Int?
    public var title: String
    public var description: String
    public var stateId: String
    public var priority: Priority
    public var assigneeId: String?
    /// Waiting for someone invited who has not joined yet (`server/src/invite_assign.rs`).
    public var pendingAssigneeEmail: String? = nil
    public var creatorId: String?
    public var estimate: Int?
    public var dueDate: String?
    public var parentId: String?
    /// The cycle this issue is planned in (`cycles`), if any.
    public var cycleId: String?
    /// When the issue joined its cycle; after the cycle's start means it was added mid-cycle.
    public var cycleAddedAt: Date?
    /// The project this issue belongs to (`projects`), if any.
    public var projectId: String?
    public var milestoneId: String?
    public var labelIds: [String]
    public var sortOrder: Double
    /// Shared rank in priority-ordered views (`priority_sort_order`); defaults to `sortOrder`.
    public var prioritySortOrder: Double
    public var createdAt: Date
    public var updatedAt: Date
    public var startedAt: Date?
    public var completedAt: Date?
    public var canceledAt: Date?
    /// Set when the issue was archived (today only through the GraphQL API).
    public var archivedAt: Date?
    /// The outside person an installed app filed this for (`createAsUser`, `APIAccess.swift`).
    public var createdAs: OutsideAuthor?
    /// The app a person filed this through with their own OAuth grant (`created_via`): the
    /// activity reads "Ada created the issue via CodeRabbit".
    public var createdVia: OutsideAuthor? = nil
    /// The creator's agent that filed it (`AgentIdentity.swift`).
    public var agentId: String? = nil
    /// The template that made it (kept after the template is deleted), and where it came in
    /// (`IssueSource`). Fixed when the issue is created.
    public var templateId: String?
    public var source: String?
    /// Snoozed in triage until then (or until new activity), for everyone; and by whom.
    public var snoozedUntil: Date? = nil
    public var snoozedBy: String? = nil
    /// In the trash since then (`Workspace+Lifecycle.swift`); purged 30 days later.
    public var trashedAt: Date? = nil
    /// Identifiers it had in teams it moved away from ("ENG-12"); they still open it.
    public var previousIdentifiers: [String] = []
    /// The recurring series that filed it, or that it was turned into.
    public var recurringId: String? = nil
    /// SLA (`Workspace+Rules.swift`): when it started, when it breaches, its risk points, and
    /// the rule that set it ("manual" by hand, "none" removed by hand).
    public var slaStartedAt: Date? = nil
    public var slaBreachesAt: Date? = nil
    public var slaMediumRiskAt: Date? = nil
    public var slaHighRiskAt: Date? = nil
    public var slaRuleId: String? = nil
    /// The agent working on it while a person stays assignee (`AgentSessions.swift`).
    public var delegateId: String? = nil
    /// Or one of a person's own agents (`AgentDelegates.swift`).
    public var delegateAgentId: String? = nil

    public init?(row: Row) {
        guard let id = row["id"]?.string, let teamId = Shared.id(row["team_id"]), let title = row["title"]?.string,
              let stateId = Shared.id(row["state_id"]) else { return nil }
        self.isArchiveReference = row["archive_ref"]?.bool == true
        self.isTextMissing = isArchiveReference || row["body_ref"] != nil
        self.id = id
        self.teamId = teamId
        self.number = row["number"]?.int
        self.title = title
        self.description = row["description"]?.string ?? ""
        self.stateId = stateId
        self.priority = Priority(rawValue: row["priority"]?.int ?? 0) ?? .none
        self.assigneeId = Shared.id(row["assignee_id"])
        self.pendingAssigneeEmail = row["pending_assignee_email"]?.string
        self.creatorId = Shared.id(row["creator_id"])
        self.estimate = row["estimate"]?.int
        self.dueDate = row["due_date"]?.string
        self.parentId = row["parent_id"]?.string
        self.cycleId = Shared.id(row["cycle_id"])
        self.cycleAddedAt = Dates.parse(row["cycle_added_at"]?.string)
        self.projectId = Shared.id(row["project_id"])
        self.milestoneId = Shared.id(row["milestone_id"])
        self.labelIds = row["label_ids"]?.array?.compactMap { Shared.id($0) } ?? []
        self.sortOrder = row["sort_order"]?.double ?? 0
        self.prioritySortOrder = row["priority_sort_order"]?.double ?? self.sortOrder
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.updatedAt = Dates.parse(row["updated_at"]?.string) ?? self.createdAt
        self.startedAt = Dates.parse(row["started_at"]?.string)
        self.completedAt = Dates.parse(row["completed_at"]?.string)
        self.canceledAt = Dates.parse(row["canceled_at"]?.string)
        self.archivedAt = Dates.parse(row["archived_at"]?.string)
        self.createdAs = OutsideAuthor(row["created_as"])
        self.createdVia = OutsideAuthor(row["created_via"])
        self.agentId = Shared.id(row["agent_id"])
        self.templateId = Shared.id(row["template_id"])
        self.source = row["source"]?.string
        self.snoozedUntil = Dates.parse(row["snoozed_until"]?.string)
        self.snoozedBy = row["snoozed_by"]?.string
        self.trashedAt = Dates.parse(row["trashed_at"]?.string)
        self.previousIdentifiers = row["previous_identifiers"]?.array?.compactMap(\.string) ?? []
        self.recurringId = row["recurring_id"]?.string
        self.slaStartedAt = Dates.parse(row["sla_started_at"]?.string)
        self.slaBreachesAt = Dates.parse(row["sla_breaches_at"]?.string)
        self.slaMediumRiskAt = Dates.parse(row["sla_medium_risk_at"]?.string)
        self.slaHighRiskAt = Dates.parse(row["sla_high_risk_at"]?.string)
        self.slaRuleId = Shared.id(row["sla_rule_id"])
        self.delegateId = Shared.id(row["delegate_id"])
        self.delegateAgentId = Shared.id(row["delegate_agent_id"])
    }
}

public struct Comment: Record {
    public static let entity = "comments"
    public let id: String
    /// The issue it is on; nil for a comment on a project update.
    public var issueId: String?
    /// The project update it is on (exactly one target is set).
    public var projectUpdateId: String?
    /// A discussion thread on a project or an initiative, or a comment on an initiative update
    /// (`Workspace+Initiatives.swift`).
    public var projectId: String?
    public var initiativeId: String?
    public var initiativeUpdateId: String?
    /// A comment on a page, inline or not (`Workspace+Documents.swift`).
    public var documentId: String?
    public var userId: String?
    public var body: String
    /// The top-level comment this one replies to; nil for a top-level comment.
    public var parentId: String?
    public var createdAt: Date
    /// Set when the author revised the comment after posting it.
    public var updatedAt: Date?
    /// The outside person an installed app wrote this for (`createAsUser`, `APIAccess.swift`).
    public var createdAs: OutsideAuthor?
    /// The person's agent that wrote it, and who else changed its text (`AgentIdentity.swift`).
    public var agentId: String?
    public var editedBy: CommentEditor?
    /// A resolved thread (set on its top-level comment): when, by whom, and the reply that settled it.
    public var resolvedAt: Date?
    public var resolvedBy: String?
    public var resolvedByAgentId: String?
    public var resolvingCommentId: String?
    /// The recap written when the thread was resolved, if the team asks for one (ISS-30).
    public var threadSummary: ThreadSummary?
    /// An inline comment: the description text it was left on and where that started (UTF-16).
    public var anchorQuote: String?
    public var anchorOffset: Int?

    public var isResolved: Bool { resolvedAt != nil }
    public var isInline: Bool { anchorQuote?.isEmpty == false }

    /// The target column and id a reply to this comment carries.
    public var targetField: Row {
        if let issueId { return ["issue_id": .string(issueId)] }
        if let projectId { return ["project_id": .string(projectId)] }
        if let initiativeId { return ["initiative_id": .string(initiativeId)] }
        if let initiativeUpdateId { return ["initiative_update_id": .string(initiativeUpdateId)] }
        if let documentId { return ["document_id": .string(documentId)] }
        return ["project_update_id": .from(projectUpdateId)]
    }

    /// Revised after it was posted.
    public var isEdited: Bool { updatedAt.map { $0 > createdAt } ?? false }

    public init?(row: Row) {
        guard let id = row["id"]?.string, let body = row["body"]?.string else { return nil }
        self.issueId = row["issue_id"]?.string
        self.projectUpdateId = row["project_update_id"]?.string
        self.projectId = row["project_id"]?.string
        self.initiativeId = row["initiative_id"]?.string
        self.initiativeUpdateId = row["initiative_update_id"]?.string
        self.documentId = row["document_id"]?.string
        guard issueId != nil || projectUpdateId != nil || projectId != nil || initiativeId != nil || initiativeUpdateId != nil || documentId != nil else { return nil }
        self.id = id
        self.userId = Shared.id(row["user_id"])
        self.body = body
        self.parentId = row["parent_id"]?.string
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.updatedAt = Dates.parse(row["updated_at"]?.string)
        self.createdAs = OutsideAuthor(row["created_as"])
        self.agentId = row["agent_id"]?.string
        self.editedBy = CommentEditor(row["edited_by"])
        self.resolvedAt = Dates.parse(row["resolved_at"]?.string)
        self.resolvedBy = row["resolved_by"]?.string
        self.resolvedByAgentId = row["resolved_by_agent_id"]?.string
        self.resolvingCommentId = row["resolving_comment_id"]?.string
        self.threadSummary = ThreadSummary(row["thread_summary"])
        self.anchorQuote = row["anchor_quote"]?.string
        self.anchorOffset = row["anchor_offset"]?.int
    }
}

/// One change produced by the server. `data` is the full row after the change.
public struct Op: Codable, Sendable, Equatable {
    public var seq: Int
    public var entity: String
    public var id: String
    public var kind: String
    public var data: Row?
    public var mutation_id: String?
    public var client_id: String?

    public init(seq: Int, entity: String, id: String, kind: String, data: Row?, mutation_id: String? = nil, client_id: String? = nil) {
        self.seq = seq
        self.entity = entity
        self.id = id
        self.kind = kind
        self.data = data
        self.mutation_id = mutation_id
        self.client_id = client_id
    }
}

/// A change made on this device, waiting in the outbox until the server accepts it.
public struct Mutation: Codable, Sendable, Equatable {
    public var mutation_id: String
    public var entity: String
    public var id: String
    public var kind: String
    public var data: Row
    /// Mutations written together (`Workspace.submit` of several) share a batch id: the server
    /// applies one request in one transaction, so the outbox sends a batch whole and, when the
    /// server refuses it, drops it whole. Kept in the outbox only; never sent.
    public var batch: String?

    public init(entity: String, id: String, kind: String, data: Row = [:]) {
        self.mutation_id = "m-" + UUID().uuidString.lowercased()
        self.entity = entity
        self.id = id
        self.kind = kind
        self.data = data
    }
}
