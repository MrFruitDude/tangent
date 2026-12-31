import Foundation

// Views: which issues a list shows (`ViewFilter`) and how it shows them (`DisplayOptions`).
// Both are stored as JSON on saved views (`views.filters`, `views.display`); the client
// evaluates them, the server only stores them. The format is documented in docs/sync-protocol.md.

// MARK: - Filter

/// One filter condition: `{"field": "priority", "op": "in", "values": ["1", "2"]}`.
/// `null` in `values` means "no value" (no assignee, no labels, no due date…).
public struct FilterCondition: Codable, Hashable, Sendable {
    public enum Field: String, Codable, CaseIterable, Sendable {
        case status          // workflow state id, or state name (matches across teams)
        case statusType      // triage | backlog | unstarted | started | completed | canceled
        case priority        // "0"…"4"
        case estimate        // integer points, nil for unestimated
        case assignee, creator   // user id
        case delegate        // the agent the issue is delegated to, of either kind (AgentDelegates.swift)
        case label           // label id; matches when the issue has any of the values
        case team            // team id
        case project, cycle  // project / cycle id
        case parent          // parent issue id
        case dueDate         // ISO date or relative date (see `RelativeDate`)
        case createdAt, updatedAt
        case startedAt, completedAt, canceledAt
        case title           // text; use with `contains`
        case milestone       // milestone id
        case subscriber      // user id of anyone following the issue
        case relation        // blocked | blocking | related | duplicate
        case link            // attachment kind: link | pull_request | file
        case source          // external link source: zendesk | intercom | front | discord | …
        case cycleAdded      // planned (joined before the cycle started) | added (after)
        case template        // template id the issue was made from
        case origin          // how it came in (issues.source): app | link | form | api | mcp | inbound | email | github
        case projectLabel    // project label id on the issue's project
        // Customers who asked for the issue (Customers.swift): ids, counts (use `gt`/`lt`), and
        // their tier, status, revenue and size.
        case customer, customerCount, customerImportantCount, customerTier, customerStatus, customerRevenue, customerSize
        case release, releasePipeline, releaseStage  // the issue's releases, their pipelines and stages (Releases.swift)
        // Properties of the Salesforce cases linked to the issue (SalesforceCases.swift).
        case salesforceCaseStatus, salesforceCasePriority, salesforceCaseOrigin, salesforceCaseType, salesforceCaseReason

        public var title: String {
            switch self {
            case .status: "Status"
            case .statusType: "Status type"
            case .priority: "Priority"
            case .estimate: "Estimate"
            case .assignee: "Assignee"
            case .creator: "Creator"
            case .delegate: "Delegate"
            case .label: "Labels"
            case .team: "Team"
            case .project: "Project"
            case .cycle: "Cycle"
            case .parent: "Parent issue"
            case .dueDate: "Due date"
            case .createdAt: "Created"
            case .updatedAt: "Updated"
            case .startedAt: "Started"
            case .completedAt: "Completed"
            case .canceledAt: "Canceled"
            case .title: "Title"
            case .milestone: "Milestone"
            case .subscriber: "Subscriber"
            case .relation: "Relations"
            case .link: "Links"
            case .source: "Linked from"
            case .cycleAdded: "Added to cycle"
            case .template: "Template"
            case .origin: "Source"
            case .projectLabel: "Project labels"
            case .customer: "Customers"
            case .customerCount: "Customer count"
            case .customerImportantCount: "Important customer count"
            case .customerTier: "Customer tier"
            case .customerStatus: "Customer status"
            case .customerRevenue: "Customer revenue"
            case .customerSize: "Customer size"
            case .release: "Release"
            case .releasePipeline: "Release pipeline"
            case .releaseStage: "Release stage"
            case .salesforceCaseStatus: "Case status"
            case .salesforceCasePriority: "Case priority"
            case .salesforceCaseOrigin: "Case origin"
            case .salesforceCaseType: "Case type"
            case .salesforceCaseReason: "Case reason"
            }
        }

        public var isDate: Bool { [.dueDate, .createdAt, .updatedAt, .startedAt, .completedAt, .canceledAt].contains(self) }
        /// Fields an issue can hold several values of; their operators read "includes".
        public var isMultiValue: Bool { [.label, .subscriber, .relation, .link, .source, .projectLabel, .customer, .customerTier, .customerStatus, .release, .releasePipeline, .releaseStage].contains(self) || salesforceCaseKey != nil }
        /// Number fields, compared with `gt` and `lt`.
        public var isNumeric: Bool { [.estimate, .customerCount, .customerImportantCount, .customerRevenue, .customerSize].contains(self) }
        /// Customer fields: shown only while customers are on, never to guests.
        public var isCustomer: Bool { rawValue.hasPrefix("customer") }
    }

    public enum Op: String, Codable, Sendable, CaseIterable {
        case `in`, notIn     // any of / none of `values` (multi-value fields: includes any / none)
        case includesAll     // multi-value fields: has every one of `values`
        case empty, notEmpty // has no value / has a value
        case before, after   // dates: strictly before / on or after values[0]
        case on              // dates: within the calendar day of values[0]
        case contains        // text: contains values[0], case-insensitive
        case gt, gte, lt, lte // numbers: compare each nonempty value with values[0]
    }

    public var field: Field
    public var op: Op
    public var values: [String?]

    public init(_ field: Field, _ op: Op, _ values: [String?] = []) {
        self.field = field
        self.op = op
        self.values = values
    }
}

/// Stacked conditions and nested groups; `match: all` needs every condition and group,
/// `any` at least one. `timeZone` (an IANA name) is the zone calendar-day values such as
/// `today` resolve in: the creator's zone, stamped when a view is saved.
/// One choice of the filter menu's "Status type": a workflow category (its raw value is what a
/// `.statusType` condition matches), with a status of that type for the icon.
public struct StatusTypeOption: Hashable, Sendable {
    public var type: StateType
    public var value: String { type.rawValue }
    public var title: String { type.categoryTitle }
    public var sample: WorkflowState?
}

extension Workspace {
    /// The status types the filter menu offers, in list order: those the team (or, without one,
    /// any team) has a status of.
    public func statusTypeOptions(team teamId: String?) -> [StatusTypeOption] {
        let states = teamId.map { teamStates($0) } ?? Array(states.values)
        return StateType.allCases.sorted { $0.rank < $1.rank }.compactMap { t in
            let of = states.filter { $0.type == t }.sorted { $0.position < $1.position }
            return of.isEmpty ? nil : StatusTypeOption(type: t, sample: of.first)
        }
    }
}

public struct ViewFilter: Codable, Hashable, Sendable {
    public enum Match: String, Codable, Sendable { case all, any }
    public var match: Match = .all
    public var conditions: [FilterCondition] = []
    /// Nested groups, each with its own `match` (advanced filters).
    public var groups: [ViewFilter] = []
    public var timeZone: String?

    public init(match: Match = .all, conditions: [FilterCondition] = [], groups: [ViewFilter] = [], timeZone: String? = nil) {
        self.match = match
        self.conditions = conditions
        self.groups = groups
        self.timeZone = timeZone
    }

    enum CodingKeys: String, CodingKey { case match, conditions, groups, timeZone }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        match = try c.decodeIfPresent(Match.self, forKey: .match) ?? .all
        conditions = try c.decodeIfPresent([FilterCondition].self, forKey: .conditions) ?? []
        groups = try c.decodeIfPresent([ViewFilter].self, forKey: .groups) ?? []
        timeZone = try c.decodeIfPresent(String.self, forKey: .timeZone)
    }

    /// Writes `groups` and `timeZone` only when set, so a v1 filter encodes exactly as before.
    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(match, forKey: .match)
        try c.encode(conditions, forKey: .conditions)
        if !groups.isEmpty { try c.encode(groups, forKey: .groups) }
        if let timeZone { try c.encode(timeZone, forKey: .timeZone) }
    }

    public var isEmpty: Bool { conditions.isEmpty && groups.allSatisfy(\.isEmpty) }

    /// Value-list operators the filter menu edits (`in`, `notIn`, `includesAll`).
    static let listOps: Set<FilterCondition.Op> = [.in, .notIn, .includesAll]

    /// The values of the value-list condition on `field`, if there is one (what the filter menu toggles).
    public func values(_ field: FilterCondition.Field) -> [String?] {
        conditions.first { $0.field == field && Self.listOps.contains($0.op) }?.values ?? []
    }

    /// Adds or removes one value from the value-list condition on `field`; drops the condition when empty.
    public mutating func toggle(_ field: FilterCondition.Field, _ value: String?) {
        if let i = conditions.firstIndex(where: { $0.field == field && Self.listOps.contains($0.op) }) {
            if let j = conditions[i].values.firstIndex(of: value) { conditions[i].values.remove(at: j) } else { conditions[i].values.append(value) }
            if conditions[i].values.isEmpty { conditions.remove(at: i) }
        } else {
            conditions.append(FilterCondition(field, .in, [value]))
        }
    }

    public mutating func remove(_ field: FilterCondition.Field) { conditions.removeAll { $0.field == field } }
}

/// Relative dates in filter values: an ISO 8601 duration in days or weeks from today,
/// optionally negative. `P0D` is today, `-P7D` a week ago, `P2W` two weeks from today.
/// Plain dates (`2026-12-31`) and full timestamps are accepted too.
public enum RelativeDate {
    public static func resolve(_ value: String, now: Date, calendar: Calendar = .current) -> Date? {
        if let days = FilterValue.calendarDay(value) {
            return calendar.date(byAdding: .day, value: days, to: calendar.startOfDay(for: now))
        }
        var s = Substring(value)
        var sign = 1
        if s.hasPrefix("-") { sign = -1; s = s.dropFirst() }
        if s.hasPrefix("P"), let unit = s.last, unit == "D" || unit == "W", let n = Int(s.dropFirst().dropLast()) {
            let days = sign * n * (unit == "W" ? 7 : 1)
            return calendar.date(byAdding: .day, value: days, to: calendar.startOfDay(for: now))
        }
        if value.count == 10, let d = FilterValue.civilDate(value, timeZone: calendar.timeZone) { return d }
        return Dates.parse(value)
    }

    nonisolated(unsafe) public static let dayFormatter: DateFormatter = {
        let f = DateFormatter()
        f.calendar = Calendar(identifier: .gregorian)
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd"
        return f
    }()
}

// MARK: - Display

public enum ViewLayout: String, Codable, CaseIterable, Sendable {
    case list, board
    public var title: String { self == .list ? "List" : "Board" }
}

public enum IssueGrouping: String, Codable, CaseIterable, Sendable {
    case status, assignee, priority, label, team, parent, project, cycle, milestone, focus, sla, customer, release, none

    public var title: String {
        switch self {
        case .status: "Status"
        case .assignee: "Assignee"
        case .priority: "Priority"
        case .label: "Label"
        case .team: "Team"
        case .parent: "Parent issue"
        case .project: "Project"
        case .cycle: "Cycle"
        case .milestone: "Milestone"
        case .focus: "Focus"
        case .sla: "SLA status"
        case .customer: "Customer"
        case .release: "Release"
        case .none: "No grouping"
        }
    }

    /// Groupings the current data model supports.
    public static var available: [IssueGrouping] { [.focus, .status, .assignee, .priority, .label, .project, .milestone, .cycle, .team, .parent, .sla, .customer, .release, .none] }
}

public enum IssueSort: String, Codable, CaseIterable, Sendable {
    case manual, status, priority, title, created, updated, dueDate, customerCount, customerRevenue

    public var title: String {
        switch self {
        case .manual: "Manual"
        case .status: "Status"
        case .priority: "Priority"
        case .title: "Title"
        case .created: "Created"
        case .updated: "Last updated"
        case .dueDate: "Due date"
        case .customerCount: "Customer count"
        case .customerRevenue: "Customer revenue"
        }
    }

    /// Orderings that need customers on.
    public var isCustomer: Bool { self == .customerCount || self == .customerRevenue }
}

/// How long closed (completed or canceled) issues stay visible.
public enum CompletedIssues: String, Codable, CaseIterable, Sendable {
    case all, pastDay, pastWeek, pastMonth, none

    public var title: String {
        switch self {
        case .all: "All"
        case .pastDay: "Past day"
        case .pastWeek: "Past week"
        case .pastMonth: "Past month"
        case .none: "None"
        }
    }

    var window: TimeInterval? {
        switch self {
        case .all, .none: nil
        case .pastDay: 86_400
        case .pastWeek: 7 * 86_400
        case .pastMonth: 30 * 86_400
        }
    }
}

/// Properties a list row or board card can show.
public enum DisplayField: String, Codable, CaseIterable, Sendable {
    case priority, identifier, status, labels, assignee, dueDate, estimate, created, updated
    case project, cycle, milestone, links, pullRequests, release
    /// An icon on issues that link a Sentry issue, which opens it (INT-45).
    case sentry

    public var title: String {
        switch self {
        case .priority: "Priority"
        case .identifier: "ID"
        case .status: "Status"
        case .labels: "Labels"
        case .assignee: "Assignee"
        case .dueDate: "Due date"
        case .estimate: "Estimate"
        case .created: "Created"
        case .updated: "Updated"
        case .project: "Project"
        case .cycle: "Cycle"
        case .milestone: "Milestone"
        case .links: "Links"
        case .pullRequests: "Pull requests"
        case .release: "Release"
        case .sentry: "Sentry"
        }
    }

    public static let defaults: [DisplayField] = [.priority, .identifier, .status, .labels, .assignee, .created]
}

public struct DisplayOptions: Codable, Hashable, Sendable {
    public var layout: ViewLayout = .list
    public var grouping: IssueGrouping = .status
    public var ordering: IssueSort = .manual
    public var completed: CompletedIssues = .all
    public var showSubIssues = true
    private var emptyList = false
    private var emptyBoard = false
    private var emptyListSubgroups = false
    private var emptyBoardLanes = false
    public var showEmptyGroups: Bool {
        get { layout == .board ? emptyBoard : emptyList }
        set { if layout == .board { emptyBoard = newValue } else { emptyList = newValue } }
    }
    public var showEmptySubGroups: Bool {
        get { layout == .board ? emptyBoardLanes : emptyListSubgroups }
        set { if layout == .board { emptyBoardLanes = newValue } else { emptyListSubgroups = newValue } }
    }
    public var fields: [DisplayField] = DisplayField.defaults
    /// Group headers sum estimates instead of counting issues (clicking the count switches).
    public var groupShowsEstimate = false
    /// Flips any ordering except manual.
    public var reverse = false
    /// List layout: sub-issues sit indented under their parent when it is in the same group.
    public var nestSubIssues = false
    /// Custom sequence of group sections (section ids); empty means the default order.
    public var groupOrder: [String] = []
    /// List triage issues too (VIEW-55); without it views leave them out unless a status
    /// filter names triage.
    public var showTriage = false
    /// The Triage page lists snoozed issues as well (TRI-07).
    public var showSnoozed = false
    /// Second grouping dimension: swimlanes on a board, nested sections in a list (`IssueSection.lanes`).
    public var subGrouping: IssueGrouping = .none
    /// Board columns (section ids) folded away at the end of the board; they still take drops.
    public var hiddenGroups: [String] = []

    public init(layout: ViewLayout = .list, grouping: IssueGrouping = .status, ordering: IssueSort = .manual) {
        self.layout = layout
        self.grouping = grouping
        self.ordering = ordering
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        layout = try c.decodeIfPresent(ViewLayout.self, forKey: .layout) ?? .list
        grouping = try c.decodeIfPresent(IssueGrouping.self, forKey: .grouping) ?? .status
        ordering = try c.decodeIfPresent(IssueSort.self, forKey: .ordering) ?? .manual
        completed = try c.decodeIfPresent(CompletedIssues.self, forKey: .completed) ?? .all
        showSubIssues = try c.decodeIfPresent(Bool.self, forKey: .showSubIssues) ?? true
        // Older views used one flag for both axes and both layouts.
        let empty = try c.decodeIfPresent(Bool.self, forKey: .showEmptyGroups) ?? false
        emptyList = try c.decodeIfPresent(Bool.self, forKey: .showEmptyGroupsList) ?? empty
        emptyBoard = try c.decodeIfPresent(Bool.self, forKey: .showEmptyGroupsBoard) ?? empty
        let sub = try c.decodeIfPresent(Bool.self, forKey: .showEmptySubGroups)
        emptyListSubgroups = try c.decodeIfPresent(Bool.self, forKey: .showEmptySubGroupsList) ?? sub ?? emptyList
        emptyBoardLanes = try c.decodeIfPresent(Bool.self, forKey: .showEmptySubGroupsBoard) ?? sub ?? emptyBoard
        // Unknown field names (from a newer client) are skipped rather than failing the whole decode.
        fields = try c.decodeIfPresent([String].self, forKey: .fields).map { $0.compactMap(DisplayField.init(rawValue:)) } ?? DisplayField.defaults
        reverse = try c.decodeIfPresent(Bool.self, forKey: .reverse) ?? false
        nestSubIssues = try c.decodeIfPresent(Bool.self, forKey: .nestSubIssues) ?? false
        groupOrder = try c.decodeIfPresent([String].self, forKey: .groupOrder) ?? []
        groupShowsEstimate = try c.decodeIfPresent(Bool.self, forKey: .groupShowsEstimate) ?? false
        showTriage = try c.decodeIfPresent(Bool.self, forKey: .showTriage) ?? false
        showSnoozed = try c.decodeIfPresent(Bool.self, forKey: .showSnoozed) ?? false
        subGrouping = (try? c.decodeIfPresent(IssueGrouping.self, forKey: .subGrouping)) ?? .none
        hiddenGroups = try c.decodeIfPresent([String].self, forKey: .hiddenGroups) ?? []
    }

    enum CodingKeys: String, CodingKey { case layout, grouping, ordering, completed, showSubIssues, showEmptyGroups, fields, reverse, nestSubIssues, groupOrder, groupShowsEstimate, showTriage, showSnoozed, subGrouping, hiddenGroups
        case showEmptyGroupsList, showEmptyGroupsBoard, showEmptySubGroups, showEmptySubGroupsList, showEmptySubGroupsBoard
    }

    /// The newer keys are written only when they differ from the default.
    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(layout, forKey: .layout)
        try c.encode(grouping, forKey: .grouping)
        try c.encode(ordering, forKey: .ordering)
        try c.encode(completed, forKey: .completed)
        try c.encode(showSubIssues, forKey: .showSubIssues)
        try c.encode(showEmptyGroups, forKey: .showEmptyGroups)
        if emptyList != emptyBoard {
            try c.encode(emptyList, forKey: .showEmptyGroupsList)
            try c.encode(emptyBoard, forKey: .showEmptyGroupsBoard)
        }
        if emptyListSubgroups != emptyList || emptyBoardLanes != emptyBoard {
            try c.encode(emptyListSubgroups, forKey: .showEmptySubGroupsList)
            try c.encode(emptyBoardLanes, forKey: .showEmptySubGroupsBoard)
        }
        try c.encode(fields, forKey: .fields)
        if reverse { try c.encode(reverse, forKey: .reverse) }
        if nestSubIssues { try c.encode(nestSubIssues, forKey: .nestSubIssues) }
        if !groupOrder.isEmpty { try c.encode(groupOrder, forKey: .groupOrder) }
        if groupShowsEstimate { try c.encode(groupShowsEstimate, forKey: .groupShowsEstimate) }
        if showTriage { try c.encode(showTriage, forKey: .showTriage) }
        if showSnoozed { try c.encode(showSnoozed, forKey: .showSnoozed) }
        if subGrouping != .none { try c.encode(subGrouping, forKey: .subGrouping) }
        if !hiddenGroups.isEmpty { try c.encode(hiddenGroups, forKey: .hiddenGroups) }
    }

    public func shows(_ field: DisplayField) -> Bool { fields.contains(field) }
}

/// JSON round trip for storing views.
public enum ViewJSON {
    public static func encode<T: Encodable>(_ value: T) -> String {
        let e = JSONEncoder()
        e.outputFormatting = [.sortedKeys]
        return (try? e.encode(value)).flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
    }

    public static func decode<T: Decodable>(_ type: T.Type, _ json: String) -> T? {
        try? JSONDecoder().decode(type, from: Data(json.utf8))
    }
}

// MARK: - Sections

/// What membership in a section means: the property value its issues share. Dropping an
/// issue into a section, or creating one from its "+", sets this value.
public enum SectionValue: Hashable, Sendable {
    case state(type: StateType, name: String)
    case priority(Priority)
    case assignee(String?)
    case label(String?)
    case team(String)
    case parent(String?)
    case project(String?)
    case cycle(String?)
    case milestone(String?)
    /// A My issues bucket (`FocusBucket`).
    case focus(FocusBucket)
    /// An SLA bucket (`SLAStatus`); nil for issues without an SLA (`Workspace+Rules.swift`).
    case sla(SLAStatus?)
    /// A customer who asked for the issues; nil for issues no customer asked for (Customers.swift).
    case customer(String?)
    /// A release (`Releases.swift`); nil for issues in none.
    case release(String?)
    case all
}

/// My issues' curated buckets. Each issue sits in the first one that fits, so the most
/// pressing reason to look at it wins.
public enum FocusBucket: String, CaseIterable, Hashable, Sendable {
    case urgent, sla, blocked, cycle, started, triage, todo, backlog, closed

    public var title: String {
        switch self {
        case .urgent: "Urgent"
        case .sla: "SLA at risk"
        case .blocked: "Blocked"
        case .cycle: "Current cycle"
        case .started: "In progress"
        case .triage: "Triage"
        case .todo: "Todo"
        case .backlog: "Backlog"
        case .closed: "Done and canceled"
        }
    }
}

public struct IssueSection: Identifiable, Hashable, Sendable {
    public let id: String
    public var title: String
    public var value: SectionValue
    public var issues: [Issue]
    /// A representative state, for the status icon on status sections.
    public var state: WorkflowState?
    /// Colour hint (label colour, user colour) for the section header.
    public var color: String?
    /// Nesting depth of sub-issues shown under their parent (`DisplayOptions.nestSubIssues`); absent means 0.
    public var depth: [String: Int] = [:]
    /// Sub-groups (`DisplayOptions.subGrouping`): the same lanes, in the same order, in every section.
    public var lanes: [IssueSection] = []

    public init(id: String, title: String, value: SectionValue, issues: [Issue], state: WorkflowState? = nil, color: String? = nil) {
        self.id = id
        self.title = title
        self.value = value
        self.issues = issues
        self.state = state
        self.color = color
    }
}

extension Workspace {
    /// Issues for a view: the base filter (destination and scope), the view's conditions,
    /// and the display options' closed-issue window and sub-issue setting, grouped and ordered.
    public func sections(_ base: IssueFilter, view: ViewFilter = ViewFilter(), display: DisplayOptions = DisplayOptions(),
                         now: Date = Date(), timeZone: TimeZone = .current) -> [IssueSection] {
        let cutoff = display.completed.window.map { now.addingTimeInterval(-$0) }
        // Views leave triage out unless asked (TRI-16, VIEW-55); the Triage page hides snoozes.
        let triageOut = base.scope != .triage && !base.includesTriage && !display.showTriage && !view.namesTriage(in: self)
        let matched = issues.values.filter { issue in
            guard base.matches(issue, in: self), view.matches(issue, in: self, now: now, timeZone: timeZone) else { return false }
            if triageOut, states[issue.stateId]?.type == .triage { return false }
            if base.scope == .triage, !display.showSnoozed, isSnoozed(issue, now: now) { return false }
            if !display.showSubIssues, issue.parentId != nil { return false }
            if let type = states[issue.stateId]?.type, type.isClosed {
                if display.completed == .none { return false }
                if let cutoff, (issue.completedAt ?? issue.canceledAt ?? issue.updatedAt) < cutoff { return false }
            }
            return true
        }
        var result = group(matched, by: display.grouping, teamId: base.teamId, showEmpty: display.showEmptyGroups, view: view, now: now)
        if display.completed == .none { result.removeAll { $0.state?.type.isClosed == true || $0.value == .focus(.closed) } }
        let forward = sortComparator(display.ordering)
        let less: (Issue, Issue) -> Bool = display.reverse && display.ordering != .manual ? { forward($1, $0) } : forward
        for i in result.indices { result[i].issues.sort(by: less) }
        if display.nestSubIssues && display.layout == .list && display.showSubIssues {
            for i in result.indices { nest(&result[i]) }
        }
        addLanes(&result, matched, display: display, teamId: base.teamId, view: view, now: now)
        return applyGroupOrder(result, display.groupOrder)
    }

    func group(_ list: [Issue], by grouping: IssueGrouping, teamId: String?, showEmpty: Bool, view: ViewFilter = ViewFilter(), now: Date = Date()) -> [IssueSection] {
        switch grouping {
        case .none:
            return list.isEmpty && !showEmpty ? [] : [IssueSection(id: "all", title: "All issues", value: .all, issues: list)]
        case .status:
            // Within one team, one section per state; across teams, states with the same
            // type and name merge into one section.
            // A parent team also lists its sub-teams' statuses (TEAM-21), its own first.
            let candidates = teamId.map { t in
                let rolled = teamAndSubTeams(t)
                return rolled.count == 1 ? teamStates(t) : states.values.filter { rolled.contains($0.teamId) }
                    .sorted { ($0.type.rank, $0.teamId == t ? 0 : 1, $0.position, $0.name) < ($1.type.rank, $1.teamId == t ? 0 : 1, $1.position, $1.name) }
            }
                ?? states.values.sorted { ($0.type.rank, $0.position, $0.name) < ($1.type.rank, $1.position, $1.name) }
            var byKey: [String: [Issue]] = [:]
            for issue in list {
                guard let s = states[issue.stateId] else { continue }
                byKey["\(s.type.rawValue)/\(s.name)", default: []].append(issue)
            }
            var seen = Set<String>()
            var out: [IssueSection] = []
            for s in candidates {
                let key = "\(s.type.rawValue)/\(s.name)"
                guard seen.insert(key).inserted else { continue }
                let items = byKey[key] ?? []
                if items.isEmpty && !showEmpty { continue }
                out.append(IssueSection(id: "state:" + key, title: s.name, value: .state(type: s.type, name: s.name), issues: items, state: s, color: s.color))
            }
            return out
        case .priority:
            let order: [Priority] = [.urgent, .high, .medium, .low, .none]
            let by = Dictionary(grouping: list, by: \.priority)
            return order.compactMap { p in
                let items = by[p] ?? []
                if items.isEmpty && !showEmpty { return nil }
                return IssueSection(id: "priority:\(p.rawValue)", title: p.title, value: .priority(p), issues: items)
            }
        case .assignee:
            let by = Dictionary(grouping: list) { $0.assigneeId ?? "" }
            var keys = by.keys.filter { !$0.isEmpty }.sorted { (users[$0]?.name ?? $0) < (users[$1]?.name ?? $1) }
            if showEmpty { keys = sortedUsers.map(\.id) }
            var out = keys.map { id in
                IssueSection(id: "assignee:" + id, title: users[id]?.name ?? "Unknown", value: .assignee(id), issues: by[id] ?? [], color: users[id]?.color)
            }
            if let none = by[""] ?? (showEmpty ? [] : nil) { out.append(IssueSection(id: "assignee:", title: "No assignee", value: .assignee(nil), issues: none)) }
            return out
        case .label:
            // An issue with several labels appears under each of them.
            var by: [String: [Issue]] = [:]
            for issue in list {
                if issue.labelIds.isEmpty { by["", default: []].append(issue) }
                // Same-named team labels share one section (`canonicalLabel`).
                for l in Set(issue.labelIds.compactMap(canonicalLabel)) { by[l, default: []].append(issue) }
            }
            var keys = by.keys.filter { !$0.isEmpty }.sorted { (labels[$0].map(labelPath) ?? $0) < (labels[$1].map(labelPath) ?? $1) }
            if showEmpty { keys = sortedLabelsGrouped.filter { !$0.isArchived && (teamId == nil || $0.teamId == nil || $0.teamId == teamId) }.compactMap { canonicalLabel($0.id) }.reduce(into: [String]()) { if !$0.contains($1) { $0.append($1) } } }
            var out = keys.map { id in
                IssueSection(id: "label:" + id, title: labels[id].map(labelPath) ?? "Unknown", value: .label(id), issues: by[id] ?? [], color: labels[id]?.color)
            }
            if let none = by[""] ?? (showEmpty ? [] : nil) { out.append(IssueSection(id: "label:", title: "No label", value: .label(nil), issues: none)) }
            return out
        case .team:
            let by = Dictionary(grouping: list, by: \.teamId)
            // Issues of a retired team still show under it; only teams in use get empty groups.
            return allTeamsSorted.compactMap { t in
                let items = by[t.id] ?? []
                if items.isEmpty {
                    guard showEmpty, t.isActive, view.allowsTeam(t.id, in: self) else { return nil }
                    if let teamId, teamId != t.id, !teamAncestors(t.id).contains(teamId) { return nil }
                }
                return IssueSection(id: "team:" + t.id, title: t.name, value: .team(t.id), issues: items, color: t.color)
            }
        case .parent:
            let by = Dictionary(grouping: list) { $0.parentId ?? "" }
            var keys = Set(by.keys.filter { !$0.isEmpty })
            // Empty groups: every issue in scope that has sub-issues, even when none match.
            if showEmpty {
                keys.formUnion(issues.values.filter { $0.archivedAt == nil && (teamId == nil || $0.teamId == teamId) }.compactMap(\.parentId).filter { issues[$0] != nil })
            }
            var out = keys.sorted { (issues[$0]?.sortOrder ?? 0, $0) > (issues[$1]?.sortOrder ?? 0, $1) }.map { id in
                IssueSection(id: "parent:" + id, title: issues[id].map { "\(identifier($0)) \($0.title)" } ?? "Unknown issue",
                             value: .parent(id), issues: by[id] ?? [])
            }
            if let none = by[""] ?? (showEmpty ? [] : nil) { out.append(IssueSection(id: "parent:", title: "No parent issue", value: .parent(nil), issues: none)) }
            return out
        case .project:
            let by = Dictionary(grouping: list) { $0.projectId ?? "" }
            var keys = sortedProjects.map(\.id).filter { by[$0] != nil }
            if showEmpty { keys = (teamId.map { projects(team: $0) } ?? sortedProjects).map(\.id) }
            // Issues of a project in "Recently deleted" keep their group until it is purged.
            keys += by.keys.filter { !$0.isEmpty && !keys.contains($0) }.sorted()
            var out = keys.map { id in
                IssueSection(id: "project:" + id, title: projects[id]?.name ?? "Unknown project", value: .project(id), issues: by[id] ?? [], color: projects[id]?.color)
            }
            if let none = by[""] ?? (showEmpty ? [] : nil) { out.append(IssueSection(id: "project:", title: "No project", value: .project(nil), issues: none)) }
            return out
        case .cycle:
            // Current cycle first, then upcoming ones by date, then past ones newest first.
            let by = Dictionary(grouping: list) { $0.cycleId ?? "" }
            func rank(_ c: Cycle) -> (Int, TimeInterval) {
                c.isActive(at: now) ? (0, 0) : c.isUpcoming(at: now) ? (1, c.startsAt.timeIntervalSince1970) : (2, -c.startsAt.timeIntervalSince1970)
            }
            var pool = cycles.values.filter { by[$0.id] != nil }
            if showEmpty {
                let all = teamId.map { cycles(team: $0) } ?? cycles.values.filter { $0.archivedAt == nil }
                pool = Array(Set(pool.map(\.id)).union(all.map(\.id))).compactMap { cycles[$0] }
            }
            pool.sort { let a = rank($0), b = rank($1); return (a.0, a.1, $0.teamId, $0.number) < (b.0, b.1, $1.teamId, $1.number) }
            let multiTeam = teamId == nil && Set(pool.map(\.teamId)).count > 1
            var out = pool.map { c in
                IssueSection(id: "cycle:" + c.id, title: multiTeam ? "\(teams[c.teamId]?.key ?? "") \(c.displayName)" : c.displayName,
                             value: .cycle(c.id), issues: by[c.id] ?? [])
            }
            if let none = by[""] ?? (showEmpty ? [] : nil) { out.append(IssueSection(id: "cycle:", title: "No cycle", value: .cycle(nil), issues: none)) }
            return out
        case .focus:
            var by: [FocusBucket: [Issue]] = [:]
            for issue in list { by[focusBucket(issue, at: now), default: []].append(issue) }
            return FocusBucket.allCases.compactMap { b in
                let items = by[b] ?? []
                if items.isEmpty && !showEmpty { return nil }
                return IssueSection(id: "focus:" + b.rawValue, title: b.title, value: .focus(b), issues: items)
            }
        case .sla:
            // Most pressing first; issues without an SLA last.
            let by = Dictionary(grouping: list) { slaStatus($0, now: now) }
            var out: [IssueSection] = SLAStatus.allCases.compactMap { st in
                let items = by[st] ?? []
                if items.isEmpty && !showEmpty { return nil }
                return IssueSection(id: "sla:" + st.rawValue, title: st.title, value: .sla(st), issues: items, color: st.color)
            }
            if let none = by[nil] ?? (showEmpty ? [] : nil) { out.append(IssueSection(id: "sla:", title: "No SLA", value: .sla(nil), issues: none)) }
            return out
        case .customer:
            // An issue several customers asked for appears under each; the most requests first.
            var by: [String: [Issue]] = [:]
            for issue in list {
                let ids = Set(requests(onIssue: issue.id).map(\.customerId))
                if ids.isEmpty { by["", default: []].append(issue) }
                for c in ids { by[c, default: []].append(issue) }
            }
            var keys = by.keys.filter { !$0.isEmpty && customers[$0] != nil }
            if showEmpty { keys = sortedCustomers.map(\.id) }
            keys.sort { (by[$0]?.count ?? 0, customers[$1]?.name ?? "") > (by[$1]?.count ?? 0, customers[$0]?.name ?? "") }
            var out = keys.map { id in IssueSection(id: "customer:" + id, title: customers[id]?.name ?? "Unknown customer", value: .customer(id), issues: by[id] ?? []) }
            if let none = by[""] ?? (showEmpty ? [] : nil) { out.append(IssueSection(id: "customer:", title: "No customer", value: .customer(nil), issues: none)) }
            return out
        case .release:
            return releaseSections(list, showEmpty: showEmpty)
        case .milestone:
            // By project, then the project's milestone order; issues without one last.
            let by = Dictionary(grouping: list) { $0.milestoneId.flatMap { milestones[$0] != nil ? $0 : nil } ?? "" }
            let projectRank = Dictionary(uniqueKeysWithValues: sortedProjects.enumerated().map { ($1.id, $0) })
            var pool = milestones.values.filter { by[$0.id] != nil }
            if showEmpty {
                let ids = Set(list.compactMap(\.projectId))
                pool = milestones.values.filter { by[$0.id] != nil || ids.contains($0.projectId) }
            }
            pool.sort { (projectRank[$0.projectId] ?? .max, $0.sortOrder, $0.name) < (projectRank[$1.projectId] ?? .max, $1.sortOrder, $1.name) }
            let multiProject = Set(pool.map(\.projectId)).count > 1
            var out = pool.map { m in
                IssueSection(id: "milestone:" + m.id, title: multiProject ? "\(projects[m.projectId]?.name ?? "") · \(m.name)" : m.name,
                             value: .milestone(m.id), issues: by[m.id] ?? [], color: projects[m.projectId]?.color)
            }
            if let none = by[""] ?? (showEmpty ? [] : nil) { out.append(IssueSection(id: "milestone:", title: "No milestone", value: .milestone(nil), issues: none)) }
            return out
        }
    }

    /// The first My issues bucket that fits: urgent, an SLA breached or at high risk, blocked, in the team's current cycle, then by state.
    public func focusBucket(_ issue: Issue, at now: Date = Date()) -> FocusBucket {
        let type = states[issue.stateId]?.type ?? .backlog
        if type.isClosed { return .closed }
        if issue.priority == .urgent { return .urgent }
        if slaStatus(issue, now: now)?.isAtRisk == true { return .sla }
        if isBlocked(issue.id) { return .blocked }
        if let c = issue.cycleId.flatMap({ cycles[$0] }), c.isActive(at: now) { return .cycle }
        switch type {
        case .started: return .started
        case .triage: return .triage
        case .unstarted: return .todo
        default: return .backlog
        }
    }

    func sortComparator(_ sort: IssueSort) -> (Issue, Issue) -> Bool {
        switch sort {
        case .manual: return { $0.sortOrder > $1.sortOrder }
        // The shared priority rank orders issues of one priority; no priority sinks (rank 5).
        case .priority: return { ($0.priority.rank, -$0.prioritySortOrder, -$0.sortOrder) < ($1.priority.rank, -$1.prioritySortOrder, -$1.sortOrder) }
        case .title: return { $0.title.localizedStandardCompare($1.title) == .orderedAscending }
        case .created: return { $0.createdAt > $1.createdAt }
        case .updated: return { $0.updatedAt > $1.updatedAt }
        case .dueDate: return { ($0.dueDate ?? "9999", -$0.sortOrder) < ($1.dueDate ?? "9999", -$1.sortOrder) }
        // Most customers first; then the revenue of everyone who asked, highest first.
        case .customerCount:
            let count = indexed("customerCountByIssue") { Dictionary(grouping: customerRequests.values.filter { $0.issueId != nil }, by: { $0.issueId! }).mapValues { Set($0.map(\.customerId)).count } }
            return { (count[$0.id] ?? 0, $0.sortOrder) > (count[$1.id] ?? 0, $1.sortOrder) }
        case .customerRevenue:
            let revenue = indexed("customerRevenueByIssue") {
                Dictionary(grouping: customerRequests.values.filter { $0.issueId != nil }, by: { $0.issueId! }).mapValues { reqs in
                    Set(reqs.map(\.customerId)).compactMap { customers[$0]?.revenue }.reduce(0, +)
                }
            }
            return { (revenue[$0.id] ?? 0, $0.sortOrder) > (revenue[$1.id] ?? 0, $1.sortOrder) }
        case .status:
            let st = states
            return { a, b in
                let sa = st[a.stateId], sb = st[b.stateId]
                return (sa?.type.rank ?? 9, sa?.position ?? 0, -a.sortOrder) < (sb?.type.rank ?? 9, sb?.position ?? 0, -b.sortOrder)
            }
        }
    }

    // MARK: Moving issues between sections

    /// The fields that put `issue` into a section with `value`, coming from `source`
    /// (needed for labels, where moving replaces the source label). Nil when nothing changes
    /// or the move isn't possible (moving between teams is not a drag action).
    public func fields(moving issue: Issue, to value: SectionValue, from source: SectionValue? = nil) -> Row? {
        switch value {
        // Customers and releases join through their own tables, not a field: no drag target.
        case .all, .team, .sla, .customer, .release: return nil
        case .state(let type, let name):
            let team = teamStates(issue.teamId)
            guard let target = team.first(where: { $0.type == type && $0.name == name }) ?? team.first(where: { $0.type == type }),
                  target.id != issue.stateId else { return nil }
            return ["state_id": .string(target.id)]
        case .priority(let p):
            return p == issue.priority ? nil : ["priority": .from(p.rawValue)]
        case .assignee(let id):
            return id == issue.assigneeId ? nil : ["assignee_id": .from(id)]
        case .parent(let id):
            guard id != issue.parentId, id != issue.id else { return nil }
            return ["parent_id": .from(id)]
        case .project(let id):
            return id == issue.projectId ? nil : ["project_id": .from(id)]
        case .cycle(let id):
            // A cycle belongs to one team; issues from other teams can't join it.
            guard id != issue.cycleId else { return nil }
            if let id, cycles[id]?.teamId != issue.teamId { return nil }
            return ["cycle_id": .from(id)]
        case .focus(let b):
            // Only "Urgent" is a property you can set by dropping; the rest follow from other fields.
            return b == .urgent && issue.priority != .urgent ? ["priority": .from(Priority.urgent.rawValue)] : nil
        case .milestone(let id):
            guard id != issue.milestoneId else { return nil }
            guard let id else { return ["milestone_id": .null] }
            guard let m = milestones[id] else { return nil }
            // The server needs the milestone's project on the issue, in the same write.
            return m.projectId == issue.projectId ? ["milestone_id": .string(id)] : ["milestone_id": .string(id), "project_id": .string(m.projectId)]
        case .label(let id):
            var ids = issue.labelIds
            if case .label(let from)? = source, let from { ids.removeAll { sameLabel($0, from) } }
            if let id {
                // The issue's own team's label of that name (sections stand for all of them).
                guard let own = equivalentLabel(id, team: issue.teamId) else { return nil }
                if !ids.contains(own) { ids = labelsAfterToggle(ids, own) }
            } else {
                ids = []
            }
            return ids == issue.labelIds ? nil : ["label_ids": .array(ids.map(JSON.string))]
        }
    }

    /// Moves issues into a section (board drag, bulk move) and, when `index` is given, places
    /// them at that position of `ordered` (the target's issues) by rewriting `rank`: the shared
    /// manual order, or the shared priority rank (BoardOrdering.swift). A swimlane cell also
    /// sets the lane's value. One undoable batch of mutations.
    public func move(_ ids: [String], to value: SectionValue, from source: SectionValue? = nil,
                     ordered: [Issue] = [], index: Int? = nil, lane: SectionValue? = nil, laneFrom: SectionValue? = nil,
                     rank: RankField = .manual) {
        var muts: [Mutation] = []
        // Moving into a priority group (column or lane) sets that priority; the rank follows it.
        let target = [value, lane].lazy.compactMap { v -> Priority? in if case .priority(let p)? = v { p } else { nil } }.first
        let placed = index.map { placement(ids, into: ordered, at: $0, rank: rank, target: target) }
        for id in ids {
            guard let issue = issues[id] else { continue }
            var data = fields(moving: issue, to: value, from: source) ?? [:]
            if let lane, let more = fields(moving: issue, to: lane, from: laneFrom) { data.merge(more) { old, _ in old } }
            if let placed { data.merge(placed.moved(issue)) { old, _ in old } }
            if !data.isEmpty { muts.append(Mutation(entity: Issue.entity, id: id, kind: "update", data: data)) }
        }
        muts += placed?.others ?? []
        if !muts.isEmpty { submit(muts) }
    }

    /// Sort orders for `count` issues inserted at `index` in a manually ordered list
    /// (higher sort order comes first), spaced evenly between their new neighbours.
    func manualOrders(count: Int, insertingAt index: Int, into list: [Issue]) -> [Double] {
        let i = min(max(index, 0), list.count)
        let above = i > 0 ? list[i - 1].sortOrder : nil
        let below = i < list.count ? list[i].sortOrder : nil
        let hi = above ?? ((below ?? 0) + Double(count + 1))
        let lo = below ?? ((above ?? Double(count + 1)) - Double(count + 1))
        let step = (hi - lo) / Double(count + 1)
        return (1...max(count, 1)).prefix(count).map { hi - step * Double($0) }
    }

    // MARK: Branch names

    /// A git branch name for an issue, from the workspace's branch format (GIT-08,
    /// `BranchFormat`): by default `handle/key-123-short-title`, lowercase, at most 60
    /// characters, the title cut at a word boundary. The handle is the signed-in user's.
    public func branchName(_ issue: Issue) -> String {
        branchName(issue, format: info?.gitBranchFormat)
    }

    /// `branchName` with `format` in place of the workspace's (the settings page's example).
    /// The username follows one rule everywhere, the server's included: `branchUsername`.
    public func branchName(_ issue: Issue, format: String?) -> String {
        BranchFormat.expand(format, identifier: identifier(issue), title: issue.title, username: branchUsername)
    }

    static func slug(_ s: String) -> String {
        let folded = s.folding(options: [.diacriticInsensitive, .caseInsensitive], locale: Locale(identifier: "en_US_POSIX")).lowercased()
        var out = ""
        var dash = false
        for ch in folded.unicodeScalars {
            if CharacterSet.alphanumerics.contains(ch) && ch.isASCII {
                out.unicodeScalars.append(ch)
                dash = false
            } else if !dash && !out.isEmpty {
                out += "-"
                dash = true
            }
        }
        return out.hasSuffix("-") ? String(out.dropLast()) : out
    }
}

// MARK: - Evaluation

extension ViewFilter {
    /// True when the issue passes. Calendar-day values resolve in the filter's own `timeZone`
    /// when it has one (a saved view's creator), otherwise in `timeZone` (the device's).
    @MainActor
    public func matches(_ issue: Issue, in ws: Workspace, now: Date = Date(), timeZone fallback: TimeZone = .current) -> Bool {
        let tz = timeZone.flatMap(TimeZone.init(identifier:)) ?? fallback
        return evaluate(issue, ws, now, FilterValue.calendar(tz))
    }

    /// A non-team condition might match future issues. Only rule out a lane
    /// when the team predicates alone exclude it, including in nested filters.
    @MainActor
    func allowsTeam(_ team: String, in ws: Workspace) -> Bool {
        let live = groups.filter { !$0.isEmpty }
        if conditions.isEmpty && live.isEmpty { return true }
        let possible: (FilterCondition) -> Bool = { condition in
            guard condition.field == .team else { return true }
            switch condition.op {
            case .empty: return false
            case .in, .notIn, .includesAll: return condition.matchesList([team], in: ws)
            default: return true
            }
        }
        if match == .any {
            return conditions.contains(where: possible) || live.contains { $0.allowsTeam(team, in: ws) }
        }
        return conditions.allSatisfy(possible) && live.allSatisfy { $0.allowsTeam(team, in: ws) }
    }

    /// Nested groups inherit the outermost time zone; empty groups are ignored.
    @MainActor
    func evaluate(_ issue: Issue, _ ws: Workspace, _ now: Date, _ cal: Calendar) -> Bool {
        let live = groups.filter { !$0.isEmpty }
        guard !conditions.isEmpty || !live.isEmpty else { return true }
        switch match {
        case .all:
            return conditions.allSatisfy { $0.matches(issue, in: ws, now: now, calendar: cal) } && live.allSatisfy { $0.evaluate(issue, ws, now, cal) }
        case .any:
            return conditions.contains { $0.matches(issue, in: ws, now: now, calendar: cal) } || live.contains { $0.evaluate(issue, ws, now, cal) }
        }
    }
}

extension FilterCondition {
    @MainActor
    public func matches(_ issue: Issue, in ws: Workspace, now: Date, calendar cal: Calendar = FilterValue.calendar(.current)) -> Bool {
        let have = Self.values(of: field, issue, ws)
        switch op {
        case .empty: return have == [nil]
        case .notEmpty: return have != [nil]
        case .in, .notIn, .includesAll:
            return matchesList(have, in: ws)
        case .contains:
            guard let needle = values.first ?? nil, !needle.isEmpty else { return true }
            return have.contains { $0?.localizedCaseInsensitiveContains(needle) == true }
        case .gt, .gte, .lt, .lte:
            guard let raw = values.first ?? nil, let bound = Double(raw.trimmingCharacters(in: .whitespaces)) else { return false }
            return have.compactMap { $0.flatMap(Double.init) }.contains { value in
                switch op {
                case .gt: value > bound
                case .gte: value >= bound
                case .lte: value <= bound
                default: value < bound
                }
            }
        case .before, .after, .on:
            guard let raw = values.first ?? nil, let bound = FilterValue.bound(raw, now: now, calendar: cal),
                  let v = have.first ?? nil, let date = FilterValue.instant(v, calendar: cal) else { return false }
            switch op {
            case .before: return date < bound.start
            case .after: return date >= bound.start
            default: return date >= bound.day.lowerBound && date < bound.day.upperBound
            }
        }
    }

    @MainActor
    fileprivate func matchesList(_ have: [String?], in ws: Workspace) -> Bool {
        let want = FilterValue.expand(values, in: ws)
        if op == .includesAll { return want.allSatisfy { w in have.contains { matchesValue($0, w, ws) } } }
        let any = have.contains { h in want.contains { matchesValue(h, $0, ws) } }
        return op == .in ? any : !any
    }

    /// Status values match a state id or, across teams, a state name.
    @MainActor
    private func matchesValue(_ have: String?, _ want: String?, _ ws: Workspace) -> Bool {
        if have == want { return true }
        // Same-named team labels behave as one label in filters (Workspace+Labels.swift).
        if field == .label, let have, let want { return ws.sameLabel(have, want) }
        if field == .projectLabel, let have, let want { return ws.sameProjectLabel(have, want) }
        if field == .status, let have, let want, let s = ws.states[have] { return s.name.caseInsensitiveCompare(want) == .orderedSame }
        // "Team is Engineering" covers its sub-teams' issues too (TEAM-21).
        if field == .team, let have, let want { return ws.teamAncestors(have).contains(want) }
        return false
    }

    /// The issue's values for a field; `[nil]` when it has none.
    @MainActor
    static func values(of field: Field, _ issue: Issue, _ ws: Workspace) -> [String?] {
        func one(_ s: String?) -> [String?] { [s] }
        switch field {
        case .status: return one(issue.stateId)
        case .statusType: return one(ws.states[issue.stateId]?.type.rawValue)
        case .priority: return one(String(issue.priority.rawValue))
        case .estimate: return one(issue.estimate.map(String.init))
        case .assignee: return one(issue.assigneeId)
        case .creator: return one(issue.creatorId)
        case .delegate: return one(issue.delegate)
        case .label: return issue.labelIds.isEmpty ? [nil] : issue.labelIds.map { $0 }
        case .team: return one(issue.teamId)
        case .parent: return one(issue.parentId)
        case .dueDate: return one(issue.dueDate)
        case .createdAt: return one(Dates.fractional.string(from: issue.createdAt))
        case .updatedAt: return one(Dates.fractional.string(from: issue.updatedAt))
        case .startedAt: return one(issue.startedAt.map { Dates.fractional.string(from: $0) })
        case .completedAt: return one(issue.completedAt.map { Dates.fractional.string(from: $0) })
        case .canceledAt: return one(issue.canceledAt.map { Dates.fractional.string(from: $0) })
        case .title: return one(issue.title)
        case .project: return one(issue.projectId)
        case .cycle: return one(issue.cycleId)
        case .cycleAdded: return one(ws.cycleAddition(issue)?.rawValue)
        case .milestone: return one(issue.milestoneId)
        case .template: return one(issue.templateId)
        case .origin: return one(issue.source)
        case .projectLabel:
            let ids = ws.projectLabelIds(ofIssue: issue)
            return ids.isEmpty ? [nil] : ids.map { $0 }
        case .release, .releasePipeline, .releaseStage:
            let facts = ws.releaseFacts[issue.id] ?? []
            let ids = Set(facts.compactMap { f -> String? in field == .release ? f.release : field == .releasePipeline ? f.pipeline : f.stage })
            return ids.isEmpty ? [nil] : ids.sorted().map { $0 }
        case .subscriber:
            let followers = ws.indexed("followers", on: [IssueSubscription.entity]) { Dictionary(grouping: ws.subscriptions.values, by: \.issueId).mapValues { $0.map(\.userId) } }
            return followers[issue.id].map { $0.map { $0 } } ?? [nil]
        case .relation:
            let tags = ws.indexed("relationTags") { ws.relationTags() }
            return tags[issue.id].map { $0.sorted().map { $0 } } ?? [nil]
        case .link:
            // Suggested and dismissed pull request matches are not linked yet (or ever).
            let kinds = ws.indexed("attachmentKinds", on: [Attachment.entity]) { Dictionary(grouping: ws.attachments.values.filter(\.isLinked), by: \.issueId).mapValues { Set($0.map(\.kind.rawValue)) } }
            return kinds[issue.id].map { $0.sorted().map { $0 } } ?? [nil]
        case .source:
            return ws.linkSources[issue.id].map { $0.sorted().map { $0 } } ?? [nil]
        case .customer, .customerCount, .customerImportantCount, .customerTier, .customerStatus, .customerRevenue, .customerSize:
            return ws.customerValues(field, issue.id)
        case .salesforceCaseStatus, .salesforceCasePriority, .salesforceCaseOrigin, .salesforceCaseType, .salesforceCaseReason:
            return ws.salesforceCaseValues(field, issue.id)
        }
    }
}

extension Workspace {
    /// For each issue in a relation: `blocked` (an open issue blocks it), `blocking` (open,
    /// and it blocks an open issue), `related`, `duplicate` (it duplicates another).
    func relationTags() -> [String: Set<String>] {
        var out: [String: Set<String>] = [:]
        func open(_ id: String) -> Bool { issues[id].map { states[$0.stateId]?.type.isClosed == false } ?? false }
        for r in relations.values {
            switch r.type {
            case .blocks:
                if open(r.issueId) && open(r.relatedIssueId) {
                    out[r.relatedIssueId, default: []].insert("blocked")
                    out[r.issueId, default: []].insert("blocking")
                }
            case .related:
                out[r.issueId, default: []].insert("related")
                out[r.relatedIssueId, default: []].insert("related")
            case .duplicate:
                out[r.issueId, default: []].insert("duplicate")
            }
        }
        return out
    }
}
