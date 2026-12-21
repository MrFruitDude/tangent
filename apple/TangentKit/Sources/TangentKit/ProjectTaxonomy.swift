import Foundation

// Project statuses, project label groups and team labels, and project dependencies
// (server/src/project_taxonomy.rs is the authority; docs/sync-protocol.md describes the rules).
//
// - Statuses: the workspace has a set; a team can have its own (`Team.projectStatusesCustom`);
//   a sub-team without one uses its nearest parent's (PROJ-24).
//   A project uses its lead team's set when that team has one, else the workspace's. Each status
//   has one of the six fixed types (`ProjectStatus`), which is what `Project.status` holds.
// - Project labels: the workspace's or a team's, grouped one level deep; a single-choice group
//   allows one of its labels per project. Ungrouped labels of the same name from different teams
//   are shown as one.
// - Dependencies: `ProjectRelation.projectId` blocks `relatedProjectId`. Violated when the
//   blocker's target date is after the blocked project's start (else target) date.

/// One status in a project status set.
public struct ProjectStatusDef: Record {
    public static let entity = "project_statuses"
    public let id: String
    /// Nil: the workspace's set.
    public var teamId: String?
    public var name: String
    public var type: ProjectStatus
    public var color: String
    public var description: String?
    public var position: Double
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string,
              let type = row["type"]?.string.flatMap(ProjectStatus.init(rawValue:)) else { return nil }
        self.id = id
        self.teamId = row["team_id"]?.string
        self.name = name
        self.type = type
        self.color = row["color"]?.string.flatMap { $0.isEmpty ? nil : $0 } ?? "#95959F"
        self.description = row["description"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        self.position = row["position"]?.double ?? 0
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// A dependency: `projectId` blocks `relatedProjectId`.
public struct ProjectRelation: Record {
    public static let entity = "project_relations"
    public let id: String
    public var projectId: String
    public var relatedProjectId: String
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let a = row["project_id"]?.string, let b = row["related_project_id"]?.string else { return nil }
        self.id = id
        self.projectId = a
        self.relatedProjectId = b
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// The dependency filter's choices (`ProjectCondition.Field.dependency` values).
public enum DependencyFilter: String, CaseIterable, Sendable {
    case any, blocking, blockedBy, violated

    public var title: String {
        switch self {
        case .any: "Has dependencies"
        case .blocking: "Is blocking"
        case .blockedBy: "Is blocked"
        case .violated: "Has violated dependencies"
        }
    }
}

/// How dragging a project on the timeline treats the projects it blocks.
public enum RescheduleMode: String, Sendable {
    /// Projects down the chain that have not started (backlog, planned) move with it.
    case chain
    /// Only the dragged project moves (⌘ held).
    case hold
    /// Every project down the chain moves, whatever its status (⇧ held).
    case all
}

/// New dates for one project in a reschedule.
public struct ProjectMove: Hashable, Sendable {
    public var projectId: String
    public var startDate: String?
    public var targetDate: String?
}

/// Ungrouped labels of the same name (from the workspace and several teams) shown as one.
public struct MergedProjectLabel: Identifiable, Hashable, Sendable {
    public var id: String { ids.sorted().joined(separator: "+") }
    public var name: String
    public var color: String
    public var ids: [String]
    public var groupId: String?
}

/// Day arithmetic on `YYYY-MM-DD` strings, in UTC.
public enum ProjectDays {
    static let calendar: Calendar = {
        var c = Calendar(identifier: .gregorian)
        c.timeZone = TimeZone(identifier: "UTC")!
        return c
    }()

    static let formatter: DateFormatter = {
        let f = DateFormatter()
        f.calendar = calendar
        f.timeZone = calendar.timeZone
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd"
        return f
    }()

    public static func add(_ day: String, _ n: Int) -> String {
        guard let d = formatter.date(from: String(day.prefix(10))), let e = calendar.date(byAdding: .day, value: n, to: d) else { return day }
        return formatter.string(from: e)
    }

    /// Whole days from `a` to `b`.
    public static func between(_ a: String, _ b: String) -> Int {
        guard let x = formatter.date(from: String(a.prefix(10))), let y = formatter.date(from: String(b.prefix(10))) else { return 0 }
        return calendar.dateComponents([.day], from: x, to: y).day ?? 0
    }
}

extension Workspace {
    private func taxonomyId() -> String { UUID().uuidString.lowercased() }

    // MARK: Statuses

    /// A status set in order: the workspace's (`team` nil) or a team's own.
    public func projectStatusSet(team: String?) -> [ProjectStatusDef] {
        projectStatuses.values.filter { $0.teamId == team }
            .sorted { ($0.type.order, $0.position, $0.createdAt, $0.id) < ($1.type.order, $1.position, $1.createdAt, $1.id) }
    }

    /// The team whose set a project uses: its lead team when that team has its own set, else
    /// the nearest parent team with one (PROJ-24), else nil (the workspace's).
    public func statusSetOwner(for p: Project) -> String? {
        guard let lead = p.leadTeamId else { return nil }
        return projectStatusOwner(from: lead)
    }

    /// The set a team uses when it has none of its own: its nearest parent's with one, else nil.
    public func inheritedProjectStatusOwner(team: String) -> String? {
        teams[team]?.parentTeamId.flatMap { projectStatusOwner(from: $0) }
    }

    private func projectStatusOwner(from team: String) -> String? {
        var t: String? = team
        var seen = Set<String>()
        while let id = t, seen.insert(id).inserted {
            if teams[id]?.projectStatusesCustom == true { return id }
            t = teams[id]?.parentTeamId
        }
        return nil
    }

    public func projectStatusSet(for p: Project) -> [ProjectStatusDef] { projectStatusSet(team: statusSetOwner(for: p)) }

    /// The project's status: its own, else the first of its type in its set.
    public func statusDef(of p: Project) -> ProjectStatusDef? {
        if let id = p.statusId, let s = projectStatuses[id], s.type == p.status { return s }
        return projectStatusSet(for: p).first { $0.type == p.status }
    }

    public func statusName(of p: Project) -> String { statusDef(of: p)?.name ?? p.status.title }

    /// Picks a status (from the project's set); the type comes with it.
    public func setProjectStatus(_ projectId: String, statusId: String) {
        guard let s = projectStatuses[statusId] else { return }
        updateProject(projectId, ["status_id": .string(statusId), "status": .string(s.type.rawValue)])
    }

    @discardableResult
    public func createProjectStatus(team: String?, name: String, type: ProjectStatus, color: String, description: String? = nil) -> String {
        let id = taxonomyId()
        let last = projectStatusSet(team: team).filter { $0.type == type }.map(\.position).max()
            ?? projectStatusSet(team: team).map(\.position).max() ?? 0
        var data: Row = ["name": .string(name), "type": .string(type.rawValue), "color": .string(color), "position": .number(last + 0.5),
                         "team_id": team.map(JSON.string) ?? .null]
        if let description { data["description"] = .string(description) }
        submit([Mutation(entity: ProjectStatusDef.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: ProjectStatusDef.entity, id: id, ["created_at": .string(Dates.now())])
        return id
    }

    /// `name`, `description`, `color` or `position`.
    public func updateProjectStatus(_ id: String, _ fields: Row) {
        guard projectStatuses[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: ProjectStatusDef.entity, id: id, kind: "update", data: fields)])
    }

    /// Whether a status may be deleted: every set keeps one status of each type.
    public func canDeleteProjectStatus(_ id: String) -> Bool {
        guard let s = projectStatuses[id] else { return false }
        return projectStatusSet(team: s.teamId).contains { $0.id != id && $0.type == s.type }
    }

    public func deleteProjectStatus(_ id: String) {
        guard canDeleteProjectStatus(id) else { return }
        submit([Mutation(entity: ProjectStatusDef.entity, id: id, kind: "delete")])
    }

    /// Moves a status before `beforeId` within its type (nil: last of its type).
    public func moveProjectStatus(_ id: String, before beforeId: String?) {
        guard let s = projectStatuses[id] else { return }
        let peers = projectStatusSet(team: s.teamId).filter { $0.type == s.type && $0.id != id }
        let position: Double
        if let beforeId, let i = peers.firstIndex(where: { $0.id == beforeId }) {
            let prev = i > 0 ? peers[i - 1].position : peers[i].position - 1
            position = (prev + peers[i].position) / 2
        } else {
            position = (peers.last?.position ?? 0) + 1
        }
        updateProjectStatus(id, ["position": .number(position)])
    }

    /// Switches a team between its own project statuses (starting as a copy of the workspace's)
    /// and the workspace's; the server moves the team's projects across.
    public func setTeamProjectStatusesCustom(_ teamId: String, _ on: Bool) {
        guard let t = teams[teamId], t.projectStatusesCustom != on else { return }
        submit([Mutation(entity: Team.entity, id: teamId, kind: "update", data: ["project_statuses_custom": .bool(on)])])
    }

    // MARK: Project labels

    /// Label groups: the workspace's, then each team's, by name.
    public var projectLabelGroups: [ProjectLabel] {
        projectLabels.values.filter(\.isGroup).sorted { ($0.teamId ?? "", $0.name.lowercased()) < ($1.teamId ?? "", $1.name.lowercased()) }
    }

    public func projectLabels(inGroup groupId: String) -> [ProjectLabel] {
        projectLabels.values.filter { $0.parentId == groupId }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// Labels (never groups) a project may carry: the workspace's and its teams'.
    public func availableProjectLabels(for p: Project?) -> [ProjectLabel] {
        let teams = Set(p?.teamIds ?? [])
        return projectLabels.values.filter { !$0.isGroup && ($0.teamId == nil || teams.contains($0.teamId!)) }
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// Ungrouped labels of the same name merged into one entry; grouped labels stay apart.
    public func mergedProjectLabels(_ labels: [ProjectLabel]) -> [MergedProjectLabel] {
        var out: [MergedProjectLabel] = []
        for l in labels.sorted(by: { ($0.teamId == nil ? 0 : 1, $0.createdAt) < ($1.teamId == nil ? 0 : 1, $1.createdAt) }) where !l.isGroup {
            if l.parentId == nil, let i = out.firstIndex(where: { $0.groupId == nil && $0.name.caseInsensitiveCompare(l.name) == .orderedSame }) {
                out[i].ids.append(l.id)
            } else {
                out.append(MergedProjectLabel(name: l.name, color: l.color, ids: [l.id], groupId: l.parentId))
            }
        }
        return out.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// A project's labels after toggling one: picking a label of a single-choice group replaces
    /// the group's other label.
    public func projectLabelIds(afterToggling labelId: String, in ids: [String]) -> [String] {
        var ids = ids
        if let i = ids.firstIndex(of: labelId) {
            ids.remove(at: i)
            return ids
        }
        if let g = projectLabels[labelId]?.parentId, projectLabels[g]?.exclusive == true {
            ids.removeAll { projectLabels[$0]?.parentId == g }
        }
        ids.append(labelId)
        return ids
    }

    /// Toggles a merged label on a project: on adds the label that fits the project (the
    /// workspace's or one of its teams'), off removes every label of that name.
    public func toggleMergedProjectLabel(_ projectId: String, _ merged: MergedProjectLabel) {
        guard let p = projects[projectId] else { return }
        if p.labelIds.contains(where: merged.ids.contains) {
            updateProject(projectId, ["label_ids": .array(p.labelIds.filter { !merged.ids.contains($0) }.map(JSON.string))])
        } else if let fit = merged.ids.first(where: { id in projectLabels[id].map { $0.teamId == nil || p.teamIds.contains($0.teamId!) } ?? false }) {
            toggleProjectLabel(projectId, fit)
        }
    }

    @discardableResult
    public func createProjectLabel(name: String, color: String, teamId: String? = nil, parentId: String? = nil, isGroup: Bool = false,
                                   exclusive: Bool? = nil, description: String? = nil) -> String {
        let id = taxonomyId()
        var data: Row = ["name": .string(name), "color": .string(color), "is_group": .bool(isGroup)]
        if let teamId { data["team_id"] = .string(teamId) }
        if let parentId { data["parent_id"] = .string(parentId) }
        if isGroup { data["exclusive"] = .bool(exclusive ?? true) }
        if let description { data["description"] = .string(description) }
        submit([Mutation(entity: ProjectLabel.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: ProjectLabel.entity, id: id, ["created_at": .string(Dates.now())])
        return id
    }

    /// `name`, `color`, `description`, `parent_id` or `exclusive`.
    public func updateProjectLabel(_ id: String, _ fields: Row) {
        guard projectLabels[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: ProjectLabel.entity, id: id, kind: "update", data: fields)])
    }

    public func deleteProjectLabel(_ id: String) {
        guard projectLabels[id] != nil else { return }
        submit([Mutation(entity: ProjectLabel.entity, id: id, kind: "delete")])
    }

    /// What a project shows in a label group's column: its labels in that group.
    public func labels(of p: Project, inGroup groupId: String) -> [ProjectLabel] {
        p.labelIds.compactMap { projectLabels[$0] }.filter { $0.parentId == groupId }.sorted { $0.name < $1.name }
    }

    /// Two project labels read as one: the same, or ungrouped labels of the same name.
    public func sameProjectLabel(_ a: String, _ b: String) -> Bool {
        if a == b { return true }
        guard let x = projectLabels[a], let y = projectLabels[b], x.parentId == nil, y.parentId == nil, !x.isGroup, !y.isGroup else { return false }
        return x.name.caseInsensitiveCompare(y.name) == .orderedSame
    }

    /// Issues narrowed by their project's labels (`FilterCondition.Field.projectLabel`).
    public func projectLabelIds(ofIssue issue: Issue) -> [String] {
        issue.projectId.flatMap { projects[$0]?.labelIds } ?? []
    }

    // MARK: Dependencies

    /// Dependencies where the project blocks others.
    public func blocking(_ projectId: String) -> [ProjectRelation] {
        projectRelations.values.filter { $0.projectId == projectId && projects[$0.relatedProjectId] != nil }.sorted { $0.createdAt < $1.createdAt }
    }

    /// Dependencies where others block the project.
    public func blockedBy(_ projectId: String) -> [ProjectRelation] {
        projectRelations.values.filter { $0.relatedProjectId == projectId && projects[$0.projectId] != nil }.sorted { $0.createdAt < $1.createdAt }
    }

    /// The blocker ends after the blocked project starts.
    public func isViolated(_ r: ProjectRelation) -> Bool {
        guard let a = projects[r.projectId], let b = projects[r.relatedProjectId], let end = a.targetDate,
              let start = b.startDate ?? b.targetDate else { return false }
        return end.prefix(10) > start.prefix(10)
    }

    /// `any`, `blocking`, `blockedBy`, `violated` (`DependencyFilter` raw values).
    public func dependencyFacts(_ projectId: String) -> [String] {
        let out = blocking(projectId), inn = blockedBy(projectId)
        guard !out.isEmpty || !inn.isEmpty else { return [] }
        var facts = ["any"]
        if !out.isEmpty { facts.append("blocking") }
        if !inn.isEmpty { facts.append("blockedBy") }
        if (out + inn).contains(where: isViolated) { facts.append("violated") }
        return facts
    }

    /// Whether `blocker` blocking `blocked` would make a loop (or link a project to itself).
    public func dependencyWouldLoop(blocker: String, blocked: String) -> Bool {
        if blocker == blocked { return true }
        var seen: Set<String> = [blocked], queue = [blocked]
        while let p = queue.popLast() {
            for r in projectRelations.values where r.projectId == p {
                if r.relatedProjectId == blocker { return true }
                if seen.insert(r.relatedProjectId).inserted { queue.append(r.relatedProjectId) }
            }
        }
        return false
    }

    /// Marks `blocker` as blocking `blocked`. Nil when refused (a loop, or already linked).
    @discardableResult
    public func addDependency(blocker: String, blocked: String) -> String? {
        guard projects[blocker] != nil, projects[blocked] != nil, !dependencyWouldLoop(blocker: blocker, blocked: blocked),
              !projectRelations.values.contains(where: { Set([$0.projectId, $0.relatedProjectId]) == Set([blocker, blocked]) }) else { return nil }
        let id = taxonomyId()
        submit([Mutation(entity: ProjectRelation.entity, id: id, kind: "create",
                         data: ["project_id": .string(blocker), "related_project_id": .string(blocked), "type": .string("blocks")])])
        patchLocal(entity: ProjectRelation.entity, id: id, ["created_at": .string(Dates.now())])
        return id
    }

    public func removeDependency(_ id: String) {
        guard projectRelations[id] != nil else { return }
        submit([Mutation(entity: ProjectRelation.entity, id: id, kind: "delete")])
    }

    /// New dates when `projectId` moves by `days`: the project itself, and down its chain of
    /// blocked projects those that have not started (`chain`), none (`hold`) or all (`all`).
    public func rescheduleMoves(_ projectId: String, byDays days: Int, mode: RescheduleMode = .chain) -> [ProjectMove] {
        guard days != 0, projects[projectId] != nil else { return [] }
        var ids = [projectId]
        if mode != .hold {
            var seen: Set<String> = [projectId], queue = [projectId]
            while let p = queue.popLast() {
                for r in blocking(p) where seen.insert(r.relatedProjectId).inserted {
                    queue.append(r.relatedProjectId)
                    guard let q = projects[r.relatedProjectId] else { continue }
                    if mode == .all || q.status == .backlog || q.status == .planned { ids.append(q.id) }
                }
            }
        }
        return ids.compactMap { id in
            guard let p = projects[id], p.startDate != nil || p.targetDate != nil else { return nil }
            return ProjectMove(projectId: id, startDate: p.startDate.map { ProjectDays.add($0, days) }, targetDate: p.targetDate.map { ProjectDays.add($0, days) })
        }
    }

    /// Applies `rescheduleMoves` in one batch; returns the moved project ids.
    @discardableResult
    public func reschedule(_ projectId: String, byDays days: Int, mode: RescheduleMode = .chain) -> [String] {
        let moves = rescheduleMoves(projectId, byDays: days, mode: mode)
        let muts = moves.map { m -> Mutation in
            var data: Row = [:]
            if let s = m.startDate { data["start_date"] = .string(s) }
            if let t = m.targetDate { data["target_date"] = .string(t) }
            return Mutation(entity: Project.entity, id: m.projectId, kind: "update", data: data)
        }
        if !muts.isEmpty { submit(muts) }
        return moves.map(\.projectId)
    }

    // MARK: Milestones on the timeline

    /// Adds a milestone to a project at a date (the timeline's context menu).
    @discardableResult
    public func addMilestone(projectId: String, on day: String, name: String = "New milestone") -> String {
        createMilestone(projectId: projectId, name: name, targetDate: String(day.prefix(10)))
    }

    /// Moves milestones by whole days (one dragged, or all selected); undated ones stay.
    public func moveMilestones(_ ids: [String], byDays days: Int) {
        guard days != 0 else { return }
        let muts = ids.compactMap { id -> Mutation? in
            guard let d = milestones[id]?.targetDate else { return nil }
            return Mutation(entity: Milestone.entity, id: id, kind: "update", data: ["target_date": .string(ProjectDays.add(d, days))])
        }
        if !muts.isEmpty { submit(muts) }
    }
}

extension ProjectStatus {
    /// Lifecycle order of the six types, for sorting a status set.
    public var order: Int { ProjectStatus.allCases.firstIndex(of: self) ?? 0 }
}
