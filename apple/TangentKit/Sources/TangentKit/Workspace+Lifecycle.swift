import Foundation

// An issue's lifecycle beyond its status (`server/src/lifecycle.rs`, `server/src/recurring.rs`):
// the trash, archiving, moving to another team, recurring series, the team rules that close
// and archive issues, and app-wide undo.

/// How often a recurring series repeats.
public enum RecurrenceUnit: String, CaseIterable, Sendable {
    case day, week, month, year

    public func title(_ n: Int) -> String {
        n == 1 ? rawValue : "\(rawValue)s"
    }
}

/// An issue the server files again on a cadence: every `every` units from `startsOn`.
public struct RecurringIssue: Record {
    public static let entity = "recurring_issues"
    public let id: String
    public var teamId: String
    public var title: String
    public var description: String
    public var priority: Priority
    public var assigneeId: String?
    public var stateId: String?
    public var labelIds: [String]
    public var estimate: Int?
    public var projectId: String?
    /// The first date of the series ("YYYY-MM-DD"); later dates count from it.
    public var startsOn: String
    public var every: Int
    public var unit: RecurrenceUnit
    /// Each issue is due this many days after its date; nil: no due date.
    public var dueInDays: Int?
    public var paused: Bool
    /// The issue that was turned into this series (the first of it).
    public var sourceIssueId: String?
    /// When the next issue is filed (server-owned).
    public var nextOn: String?
    public var lastIssueId: String?
    public var spawnedCount: Int
    public var creatorId: String?
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let teamId = row["team_id"]?.string, let title = row["title"]?.string,
              let startsOn = row["starts_on"]?.string else { return nil }
        self.id = id
        self.teamId = teamId
        self.title = title
        self.description = row["description"]?.string ?? ""
        self.priority = Priority(rawValue: row["priority"]?.int ?? 0) ?? .none
        self.assigneeId = row["assignee_id"]?.string
        self.stateId = row["state_id"]?.string
        self.labelIds = row["label_ids"]?.array?.compactMap(\.string) ?? []
        self.estimate = row["estimate"]?.int
        self.projectId = row["project_id"]?.string
        self.startsOn = startsOn
        self.every = max(1, row["every"]?.int ?? 1)
        self.unit = row["unit"]?.string.flatMap(RecurrenceUnit.init(rawValue:)) ?? .week
        self.dueInDays = row["due_in_days"]?.int
        self.paused = row["paused"]?.bool ?? false
        self.sourceIssueId = row["source_issue_id"]?.string
        self.nextOn = row["next_on"]?.string
        self.lastIssueId = row["last_issue_id"]?.string
        self.spawnedCount = row["spawned_count"]?.int ?? 0
        self.creatorId = row["creator_id"]?.string
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }

    /// "Every week", "Every 2 months".
    public var cadence: String { every == 1 ? "Every \(unit.rawValue)" : "Every \(every) \(unit.title(every))" }
}

/// One step of app-wide undo: what it was, and the writes that take it back.
public struct UndoEntry: Sendable, Equatable {
    public let title: String
    public let mutations: [Mutation]
    /// When it was recorded, as a count of every undoable action so far (`Workspace.undoMark`).
    public var mark: Int = 0
}

/// A version of an issue's description (`GET /api/issues/{id}/description-versions`).
public struct DescriptionVersion: Decodable, Hashable, Sendable, Identifiable {
    public var at: String
    public var actorId: String?
    public var agentId: String?
    public var description: String
    public var current: Bool

    public var id: String { at + "|" + (agentId ?? actorId ?? "") }
    public var date: Date { Dates.parse(at) ?? .distantPast }

    public init(at: String, actorId: String?, agentId: String? = nil, description: String, current: Bool) {
        (self.at, self.actorId, self.agentId, self.description, self.current) = (at, actorId, agentId, description, current)
    }

    enum CodingKeys: String, CodingKey {
        case at, description, current
        case actorId = "actor_id", agentId = "agent_id"
    }
}

extension SyncEngine {
    /// Every version of an issue's description, newest first.
    public func descriptionVersions(_ issueId: String) async throws -> [DescriptionVersion] {
        guard let req = request("/api/issues/\(issueId)/description-versions") else { throw SyncError.badResponse(0) }
        struct Response: Decodable { var versions: [DescriptionVersion] }
        return try JSONDecoder().decode(Response.self, from: try await send(req)).versions
    }
}

extension Workspace {
    /// Days an issue stays in the trash before the server removes it.
    public static let trashDays = 30
    /// Periods a team can pick for auto-close (0: off) and auto-archive, in 30-day months.
    /// Auto-archive is always on (`Team.autoArchivePeriod` is required).
    public static let autoCloseMonths = [0, 1, 3, 6, 9, 12]
    public static let autoArchiveMonths = [1, 3, 6, 9, 12]
    /// A team's auto-archive period until it picks one.
    public static let defaultAutoArchiveMonths = 6
    static let undoLimit = 50

    private var nowString: JSON { .string(Dates.now()) }

    // MARK: Undo

    public var canUndo: Bool { !undoStack.isEmpty }
    /// What ⌘Z would take back ("Delete issue").
    public var undoTitle: String? { undoStack.last?.title }

    /// The mark of the newest entry on the undo stack, if any: ⌘Z compares it with when tabs
    /// closed (`DesktopTabs.undoReopensTabs`).
    public var lastUndoableEdit: Int? { undoStack.last?.mark }

    func pushUndo(_ title: String, _ inverse: [Mutation]) {
        guard !inverse.isEmpty else { return }
        undoMark += 1
        undoStack.append(UndoEntry(title: title, mutations: inverse, mark: undoMark))
        if undoStack.count > Self.undoLimit { undoStack.removeFirst(undoStack.count - Self.undoLimit) }
    }

    /// Fields whose edits undo takes back. Title and description are text, which the text
    /// field's own undo handles.
    private static let undoableFields: Set<String> = [
        "state_id", "priority", "assignee_id", "label_ids", "estimate", "due_date", "parent_id", "cycle_id",
        "project_id", "milestone_id", "sort_order", "priority_sort_order", "snoozed_until", "archived_at", "pending_assignee_email",
    ]

    /// Remember how to take back property edits to issues (status, priority, labels… in bulk too).
    func recordUndo(for muts: [Mutation]) {
        guard let keys = muts.first.map({ Set($0.data.keys) }), !keys.isEmpty, keys.isSubset(of: Self.undoableFields) else { return }
        let inverse = muts.compactMap { m -> Mutation? in
            guard let row = rawRow(m.entity, m.id) else { return nil }
            var data: Row = [:]
            for k in m.data.keys { data[k] = row[k] ?? .null }
            return Mutation(entity: m.entity, id: m.id, kind: "update", data: data)
        }
        let n = muts.count
        let what: String = switch keys {
        case ["state_id"]: "status change"
        case ["priority"]: "priority change"
        case ["assignee_id"]: "assignee change"
        case ["label_ids"]: "label change"
        case ["archived_at"]: "archive"
        default: "edit"
        }
        pushUndo(n == 1 ? "Undo \(what)" : "Undo \(what) of \(n) issues", inverse)
    }

    /// Takes back the most recent undoable action; returns what it was, or nil when there is none.
    @discardableResult
    public func undo() -> String? {
        guard let entry = undoStack.popLast() else { return nil }
        let live = entry.mutations.filter { m in
            m.entity != Issue.entity || issues[m.id] != nil || trashedIssues[m.id] != nil
        }
        if !live.isEmpty { submit(live) }
        return entry.title
    }

    // MARK: Trash

    /// Moves issues to the trash (the server stamps the time); ⌘Z or `restoreIssues` brings them back.
    public func trashIssues(_ ids: [String]) {
        let live = ids.filter { issues[$0] != nil }
        guard !live.isEmpty else { return }
        submit(live.map { Mutation(entity: Issue.entity, id: $0, kind: "update", data: ["trashed_at": nowString]) })
        pushUndo(live.count == 1 ? "Undo delete" : "Undo delete of \(live.count) issues",
                 live.map { Mutation(entity: Issue.entity, id: $0, kind: "update", data: ["trashed_at": .null]) })
    }

    /// Takes issues out of the trash.
    public func restoreIssues(_ ids: [String]) {
        let muts = ids.filter { trashedIssues[$0] != nil }.map { Mutation(entity: Issue.entity, id: $0, kind: "update", data: ["trashed_at": .null]) }
        if !muts.isEmpty { submit(muts) }
    }

    /// Removes trashed issues now instead of after 30 days. This cannot be undone.
    public func deleteIssuesPermanently(_ ids: [String]) {
        let muts = ids.filter { trashedIssues[$0] != nil }.map { Mutation(entity: Issue.entity, id: $0, kind: "delete") }
        if !muts.isEmpty { submit(muts) }
    }

    /// A team's trashed issues (all teams' with nil), most recently deleted first.
    public func trashed(team teamId: String?) -> [Issue] {
        trashedIssues.values.filter { teamId == nil || $0.teamId == teamId }
            .sorted { ($0.trashedAt ?? .distantPast, $0.id) > ($1.trashedAt ?? .distantPast, $1.id) }
    }

    /// Whole days left before the server removes a trashed issue for good.
    public func daysLeftInTrash(_ issue: Issue, now: Date = Date()) -> Int {
        guard let at = issue.trashedAt else { return Self.trashDays }
        let left = at.addingTimeInterval(Double(Self.trashDays) * 86_400).timeIntervalSince(now) / 86_400
        return max(0, Int(left.rounded(.up)))
    }

    // MARK: Archive

    /// Archives issues: they leave lists and boards but stay searchable and open by ID.
    public func archiveIssues(_ ids: [String]) {
        updateIssues(ids.filter { issues[$0]?.archivedAt == nil }, ["archived_at": nowString])
    }

    public func unarchiveIssues(_ ids: [String]) {
        updateIssues(ids.filter { issues[$0]?.archivedAt != nil }, ["archived_at": .null])
    }

    /// A team's archived issues, most recently archived first.
    public func archivedIssues(team teamId: String) -> [Issue] {
        issues.values.filter { $0.teamId == teamId && $0.archivedAt != nil }
            .sorted { ($0.archivedAt ?? .distantPast, $0.id) > ($1.archivedAt ?? .distantPast, $1.id) }
    }

    /// A team's finished cycles, most recent first.
    public func pastCycles(team teamId: String) -> [Cycle] {
        cycles(team: teamId).filter { $0.completedAt != nil }.reversed()
    }

    public func archivedCycles(team teamId: String) -> [Cycle] {
        cycles.values.filter { $0.teamId == teamId && $0.archivedAt != nil }
            .sorted { ($0.archivedAt ?? .distantPast, $0.number) > ($1.archivedAt ?? .distantPast, $1.number) }
    }

    public func restoreCycle(_ id: String) {
        guard let cycle = cycles[id], cycle.archivedAt != nil, TeamRules.manages(self, team: cycle.teamId) else { return }
        submit([Mutation(entity: Cycle.entity, id: id, kind: "update", data: ["archived_at": .null])])
    }

    /// A team's archived projects (auto-archived after being closed), most recently archived first.
    public func archivedProjects(team teamId: String) -> [Project] {
        projects.values.filter { $0.deletedAt == nil && $0.archivedAt != nil && $0.teamIds.contains(teamId) }
            .sorted { ($0.archivedAt ?? .distantPast) > ($1.archivedAt ?? .distantPast) }
    }

    /// Brings an archived project back to the project lists (it stays closed). There is no
    /// manual archive: the server archives closed projects.
    public func unarchiveProject(_ id: String) {
        guard projects[id]?.archivedAt != nil else { return }
        submit([Mutation(entity: Project.entity, id: id, kind: "update", data: ["archived_at": .null])])
    }

    // MARK: Moving between teams

    /// Teams the issues can move to: active teams other than the one they are all in.
    public func moveTargets(for ids: [String]) -> [Team] {
        let current = Set(ids.compactMap { issues[$0]?.teamId })
        return sortedTeams.filter { !(current.count == 1 && current.contains($0.id)) && $0.retiredAt == nil && $0.deletedAt == nil }
    }

    /// What moving `issue` to `teamId` writes, as the server maps it: the status of the same
    /// type (the same name first, else the team's default), team labels mapped by name or
    /// dropped, and the project (unless it includes the team) and the cycle dropped.
    public func moveFields(_ issue: Issue, to teamId: String) -> Row {
        var data: Row = ["team_id": .string(teamId)]
        let target = teamStates(teamId)
        if let old = states[issue.stateId] {
            let sameType = target.filter { $0.type == old.type }
            let pick = sameType.first { $0.name.lowercased() == old.name.lowercased() }
                ?? sameType.sorted { (!$0.locked && $1.locked) || ($0.locked == $1.locked && $0.position < $1.position) }.first
                ?? defaultState(team: teamId)
            if let pick { data["state_id"] = .string(pick.id) }
        } else if let d = defaultState(team: teamId) {
            data["state_id"] = .string(d.id)
        }
        var labelsOut: [String] = []
        for id in issue.labelIds {
            guard let l = labels[id] else { continue }
            let keep: String? = if l.teamId == nil || l.teamId == teamId { id } else {
                labels.values.first { $0.teamId == teamId && $0.name.lowercased() == l.name.lowercased() && !$0.isGroup && !$0.isArchived }?.id
            }
            if let keep, !labelsOut.contains(keep) { labelsOut.append(keep) }
        }
        if labelsOut != issue.labelIds { data["label_ids"] = .array(labelsOut.map(JSON.string)) }
        if let p = issue.projectId, projects[p]?.teamIds.contains(teamId) != true {
            data["project_id"] = .null
            data["milestone_id"] = .null
        }
        if issue.cycleId != nil { data["cycle_id"] = .null }
        return data
    }

    /// Moves issues to another team (⌘⇧M). The server gives each a new number and keeps the
    /// old identifier working; ⌘Z moves them back under their old numbers.
    public func moveIssues(_ ids: [String], toTeam teamId: String) {
        guard teams[teamId] != nil else { return }
        let moving = ids.compactMap { issues[$0] }.filter { $0.teamId != teamId && $0.archivedAt == nil }
        guard !moving.isEmpty else { return }
        let inverse = moving.map { issue -> Mutation in
            var back: Row = ["team_id": .string(issue.teamId), "state_id": .string(issue.stateId),
                             "label_ids": .array(issue.labelIds.map(JSON.string)), "project_id": .from(issue.projectId),
                             "milestone_id": .from(issue.milestoneId), "estimate": .from(issue.estimate)]
            if let c = issue.cycleId, cycles[c]?.completedAt == nil { back["cycle_id"] = .string(c) }
            return Mutation(entity: Issue.entity, id: issue.id, kind: "update", data: back)
        }
        submit(moving.map { Mutation(entity: Issue.entity, id: $0.id, kind: "update", data: moveFields($0, to: teamId)) })
        // The new number comes from the server; until then the identifier shows "KEY-…".
        for issue in moving { overwriteLocal(entity: Issue.entity, id: issue.id, ["number": .null]) }
        let key = teams[teamId]?.key ?? ""
        pushUndo(moving.count == 1 ? "Undo move to \(key)" : "Undo move of \(moving.count) issues to \(key)", inverse)
    }

    // MARK: Recurring issues

    /// A team's recurring series (all teams' with nil), soonest next date first.
    public func recurring(team teamId: String?) -> [RecurringIssue] {
        recurringIssues.values.filter { teamId == nil || $0.teamId == teamId }
            .sorted { ($0.paused ? 1 : 0, $0.nextOn ?? "9999", $0.title) < ($1.paused ? 1 : 0, $1.nextOn ?? "9999", $1.title) }
    }

    /// The calendar of a team's time zone: the server files recurring issues on dates there.
    public func teamCalendar(_ teamId: String) -> Calendar {
        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = teams[teamId].flatMap { TimeZone(identifier: $0.timezone) } ?? .current
        return cal
    }

    /// "YYYY-MM-DD" of `date` in the current calendar.
    public static func day(_ date: Date, calendar: Calendar = .current) -> String {
        let c = calendar.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", c.year ?? 2000, c.month ?? 1, c.day ?? 1)
    }

    /// The date one step of the cadence after `date`.
    public static func nextDate(after date: Date, every: Int, unit: RecurrenceUnit, calendar: Calendar = .current) -> Date {
        let component: Calendar.Component = switch unit {
        case .day: .day
        case .week: .weekOfYear
        case .month: .month
        case .year: .year
        }
        return calendar.date(byAdding: component, value: max(1, every), to: date) ?? date
    }

    /// Starts a recurring series from scratch (the team settings list). The first issue is
    /// filed on `startsOn`.
    @discardableResult
    public func createRecurring(teamId: String, title: String, description: String = "", every: Int, unit: RecurrenceUnit,
                                startsOn: String, dueInDays: Int? = nil, priority: Priority = .none, assigneeId: String? = nil,
                                labelIds: [String] = [], stateId: String? = nil, projectId: String? = nil, sourceIssueId: String? = nil) -> String {
        let id = UUID().uuidString.lowercased()
        var data: Row = [
            "team_id": .string(teamId), "title": .string(title), "description": .string(description), "every": .from(every),
            "unit": .string(unit.rawValue), "starts_on": .string(startsOn), "priority": .from(priority.rawValue),
            "label_ids": .array(labelIds.map(JSON.string)),
        ]
        if let dueInDays { data["due_in_days"] = .from(dueInDays) }
        if let assigneeId { data["assignee_id"] = .string(assigneeId) }
        if let stateId { data["state_id"] = .string(stateId) }
        if let projectId { data["project_id"] = .string(projectId) }
        if let sourceIssueId { data["source_issue_id"] = .string(sourceIssueId) }
        submit([Mutation(entity: RecurringIssue.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: RecurringIssue.entity, id: id, ["next_on": .string(startsOn), "creator_id": .from(meId), "created_at": nowString])
        if let sourceIssueId { patchLocal(entity: Issue.entity, id: sourceIssueId, ["recurring_id": .string(id)]) }
        return id
    }

    /// Turns an existing issue into a recurring series: it is the first of it, and the next one
    /// is filed one step later (from the composer: the issue just created). Its due date, if
    /// any, keeps its distance from the issue's date.
    @discardableResult
    public func makeRecurring(_ issueId: String, every: Int, unit: RecurrenceUnit, from start: Date = Date()) -> String? {
        guard let issue = issues[issueId], !issue.isTextMissing else { return nil }
        let cal = teamCalendar(issue.teamId)
        let next = Self.nextDate(after: start, every: every, unit: unit, calendar: cal)
        var due: Int?
        if let d = issue.dueDate, let dueDate = Dates.parse(d + "T00:00:00Z") ?? Dates.parse(d) {
            let startDay = Dates.parse(Self.day(start, calendar: cal) + "T00:00:00Z") ?? start
            due = max(0, Int((dueDate.timeIntervalSince(startDay) / 86_400).rounded()))
        }
        return createRecurring(teamId: issue.teamId, title: issue.title, description: issue.description, every: every, unit: unit,
                               startsOn: Self.day(next, calendar: cal), dueInDays: due, priority: issue.priority, assigneeId: issue.assigneeId,
                               labelIds: issue.labelIds, stateId: issue.stateId, projectId: issue.projectId, sourceIssueId: issue.id)
    }

    public func updateRecurring(_ id: String, _ fields: Row) {
        guard recurringIssues[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: RecurringIssue.entity, id: id, kind: "update", data: fields)])
    }

    public func setRecurringPaused(_ id: String, _ paused: Bool) { updateRecurring(id, ["paused": .bool(paused)]) }

    /// Stops a series; the issues it filed stay.
    public func deleteRecurring(_ id: String) {
        guard recurringIssues[id] != nil else { return }
        submit([Mutation(entity: RecurringIssue.entity, id: id, kind: "delete")])
    }

    // MARK: Team rules

    /// Auto-close: months of inactivity (0: off) and the closed status it uses (nil: the first canceled one).
    public func setAutoClose(team teamId: String, months: Int? = nil, stateId: String?? = nil) {
        var data: Row = [:]
        if let months { data["auto_close_months"] = .from(months) }
        if let stateId { data["auto_close_state_id"] = .from(stateId) }
        guard teams[teamId] != nil, !data.isEmpty else { return }
        submit([Mutation(entity: Team.entity, id: teamId, kind: "update", data: data)])
    }

    public func setAutoArchive(team teamId: String, months: Int) {
        guard teams[teamId] != nil, Self.autoArchiveMonths.contains(months) else { return }
        submit([Mutation(entity: Team.entity, id: teamId, kind: "update", data: ["auto_archive_months": .from(months)])])
    }

    /// The status auto-close moves issues to: the chosen one, else the team's first canceled status.
    public func autoCloseState(team teamId: String) -> WorkflowState? {
        if let id = teams[teamId]?.autoCloseStateId, let s = states[id] { return s }
        return teamStates(teamId).filter { $0.type == .canceled }.sorted { (!$0.locked && $1.locked) || ($0.locked == $1.locked && $0.position < $1.position) }.first
    }

    /// "1 month", "6 months", or "Never".
    public static func monthsTitle(_ n: Int) -> String { n == 0 ? "Never" : n == 1 ? "1 month" : "\(n) months" }
}

/// A short-lived recovery ticket. Deleted page bodies never enter the replica.
public struct DeletedTeamPage: Identifiable, Decodable, Sendable {
    public let id: String
    public let title: String
    public let pageCount: Int
    public let deletedAt: String

    enum CodingKeys: String, CodingKey {
        case id, title
        case pageCount = "page_count"
        case deletedAt = "deleted_at"
    }

    public func daysLeft(now: Date = Date()) -> Int {
        guard let date = Dates.parse(deletedAt) else { return 0 }
        return max(0, Int((date.addingTimeInterval(30 * 86400).timeIntervalSince(now) / 86400).rounded(.up)))
    }
}

extension SyncEngine {
    public func deletedTeamPages(team: String) async throws -> [DeletedTeamPage] {
        guard let req = request("/api/teams/\(team)/deleted-documents") else { throw SyncError.badResponse(0) }
        struct Response: Decodable { let pages: [DeletedTeamPage] }
        return try JSONDecoder().decode(Response.self, from: try await send(req)).pages
    }

    @discardableResult
    public func restoreTeamPage(team: String, ticket: String) async throws -> String {
        guard let req = request("/api/teams/\(team)/deleted-documents/\(ticket)/restore", method: "POST") else { throw SyncError.badResponse(0) }
        let answer = try await sendForAnswer(req)
        guard answer.status == 200 else {
            struct Refusal: Decodable { let message: String }
            if let refusal = try? JSONDecoder().decode(Refusal.self, from: answer.data) { throw SyncError.rejected(refusal.message) }
            throw SyncError.badResponse(answer.status)
        }
        struct Response: Decodable { let id: String }
        return try JSONDecoder().decode(Response.self, from: answer.data).id
    }
}
