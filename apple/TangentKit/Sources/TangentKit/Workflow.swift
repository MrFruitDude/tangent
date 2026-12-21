import Foundation

// Estimates, due-date badges and workflow-status settings. The server checks the same rules
// (`server/src/workflow.rs`); the client mirrors them so pickers only offer valid values.

/// A team's point scale. T-shirt sizes are stored as the numbers they stand for, so totals
/// add up across scales.
public enum EstimateScale: String, CaseIterable, Sendable {
    case exponential, fibonacci, linear, tshirt

    public var title: String {
        switch self {
        case .exponential: "Exponential"
        case .fibonacci: "Fibonacci"
        case .linear: "Linear"
        case .tshirt: "T-shirt sizes"
        }
    }

    /// The values every team on this scale can pick.
    public var base: [Int] {
        switch self {
        case .exponential: [1, 2, 4, 8, 16]
        case .fibonacci, .tshirt: [1, 2, 3, 5, 8]
        case .linear: [1, 2, 3, 4, 5]
        }
    }

    /// The two larger values an extended range adds.
    public var extended: [Int] {
        switch self {
        case .exponential: [32, 64]
        case .fibonacci, .tshirt: [13, 21]
        case .linear: [6, 7]
        }
    }

    private static let sizes: [Int: String] = [1: "XS", 2: "S", 3: "M", 5: "L", 8: "XL", 13: "XXL", 21: "XXXL"]

    /// How a value reads on this scale: "M" for 3 on T-shirt sizes, "3" otherwise.
    public func label(_ value: Int) -> String {
        if self == .tshirt, let s = Self.sizes[value] { return s }
        return String(value)
    }

    /// A short preview of the scale, for settings: "1, 2, 3, 5, 8".
    public func preview(extended ext: Bool, zero: Bool) -> String {
        ((zero ? [0] : []) + base + (ext ? extended : [])).map(label).joined(separator: ", ")
    }
}

/// A team's estimate settings.
public struct EstimateSettings: Hashable, Sendable {
    public var enabled: Bool
    public var scale: EstimateScale
    /// Adds the two larger values of the scale.
    public var extendedRange: Bool
    /// Offers 0 as a value.
    public var allowZero: Bool
    /// Issues without an estimate count as one point in totals.
    public var blankAsOne: Bool

    public init(enabled: Bool = false, scale: EstimateScale = .fibonacci, extendedRange: Bool = false, allowZero: Bool = false, blankAsOne: Bool = false) {
        self.enabled = enabled
        self.scale = scale
        self.extendedRange = extendedRange
        self.allowZero = allowZero
        self.blankAsOne = blankAsOne
    }

    init(row: Row) {
        self.init(
            enabled: row["estimates_enabled"]?.bool ?? false,
            scale: row["estimate_scale"]?.string.flatMap(EstimateScale.init(rawValue:)) ?? .fibonacci,
            extendedRange: row["estimate_extended"]?.bool ?? false,
            allowZero: row["estimate_allow_zero"]?.bool ?? false,
            blankAsOne: row["estimate_blank_as_one"]?.bool ?? false
        )
    }

    /// The values the team accepts, in order; empty when estimates are off.
    public var values: [Int] {
        guard enabled else { return [] }
        return (allowZero ? [0] : []) + scale.base + (extendedRange ? scale.extended : [])
    }

    /// What an issue adds to a total: its estimate, or one when blanks count as one.
    public func points(_ estimate: Int?) -> Int {
        guard enabled else { return 0 }
        return estimate ?? (blankAsOne ? 1 : 0)
    }

    /// The fields of `teams` these settings are stored in.
    public var row: Row {
        [
            "estimates_enabled": .bool(enabled), "estimate_scale": .string(scale.rawValue),
            "estimate_extended": .bool(extendedRange), "estimate_allow_zero": .bool(allowZero),
            "estimate_blank_as_one": .bool(blankAsOne),
        ]
    }
}

/// The due-date badge on a row: red when late, orange within a week, plain otherwise.
public struct DueBadge: Equatable, Sendable {
    public enum Tone: String, Sendable { case late, soon, normal }
    public let tone: Tone
    /// Calendar days from today to the due date; negative when late.
    public let daysLeft: Int
    /// "Overdue by 2 days", "Due today", "Due tomorrow", "Due in 5 days".
    public var tooltip: String {
        switch daysLeft {
        case ..<(-1): "Overdue by \(-daysLeft) days"
        case -1: "Overdue by 1 day"
        case 0: "Due today"
        case 1: "Due tomorrow"
        default: "Due in \(daysLeft) days"
        }
    }

    /// "Within a week": today through seven days out.
    public static let soonDays = 7

    /// The badge for a `YYYY-MM-DD` due date. Finished (completed or canceled) issues are never
    /// late or soon. Days are counted in `calendar`'s time zone.
    public static func make(dueDate: String?, closed: Bool, now: Date = Date(), calendar: Calendar = .current) -> DueBadge? {
        guard let dueDate, let day = parseDay(dueDate, calendar: calendar) else { return nil }
        let today = calendar.startOfDay(for: now)
        let days = calendar.dateComponents([.day], from: today, to: day).day ?? 0
        let tone: Tone = closed ? .normal : days < 0 ? .late : days <= soonDays ? .soon : .normal
        return DueBadge(tone: tone, daysLeft: days)
    }

    /// Midnight of a `YYYY-MM-DD` day in `calendar`'s time zone.
    public static func parseDay(_ s: String, calendar: Calendar = .current) -> Date? {
        let parts = s.prefix(10).split(separator: "-").compactMap { Int($0) }
        guard parts.count == 3 else { return nil }
        var c = DateComponents()
        c.year = parts[0]; c.month = parts[1]; c.day = parts[2]
        guard let d = calendar.date(from: c), calendar.component(.day, from: d) == parts[2],
              calendar.component(.month, from: d) == parts[1] else { return nil }
        return d
    }

    /// `YYYY-MM-DD` for a day in `calendar`'s time zone.
    public static func format(_ date: Date, calendar: Calendar = .current) -> String {
        let c = calendar.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", c.year ?? 0, c.month ?? 0, c.day ?? 0)
    }
}

extension Workspace {
    // MARK: Statuses

    /// Status a new issue of a team starts in: the team's chosen default (a backlog or unstarted
    /// status of that team), else the first unstarted, else the first backlog status.
    public func newIssueState(team teamId: String) -> WorkflowState? {
        if let id = teams[teamId]?.defaultStateId, let st = states[id], st.teamId == teamId, st.type == .backlog || st.type == .unstarted {
            return st
        }
        let team = teamStates(teamId)
        return team.first { $0.type == .unstarted } ?? team.first { $0.type == .backlog } ?? team.first
    }

    /// Statuses that can be a team's default for new issues.
    public func defaultStateCandidates(team teamId: String) -> [WorkflowState] {
        workflowStates(teamId).filter { $0.type == .backlog || $0.type == .unstarted }
    }

    public func setDefaultState(team teamId: String, _ stateId: String?) {
        updateTeam(teamId, ["default_state_id": .from(stateId)])
    }

    public func setStateDescription(_ id: String, _ text: String) {
        guard states[id] != nil else { return }
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        submit([Mutation(entity: WorkflowState.entity, id: id, kind: "update", data: ["description": t.isEmpty ? .null : .string(t)])])
    }

    /// Moves a status within its category so it sits just before `beforeId`, or last when
    /// `beforeId` is nil. What a drag in the workflow settings drops does. Statuses of other
    /// categories are ignored (a status never changes category this way).
    public func reorderState(_ id: String, before beforeId: String?) {
        guard let st = states[id], beforeId != id else { return }
        let same = workflowStates(st.teamId).filter { $0.type == st.type && $0.id != id }
        let position: Double
        if let beforeId, let i = same.firstIndex(where: { $0.id == beforeId }) {
            let next = same[i].position
            let prev = i > 0 ? same[i - 1].position : next - 2
            position = (prev + next) / 2
        } else if beforeId == nil {
            position = (same.last?.position ?? st.position) + 1
        } else {
            return
        }
        guard position != st.position else { return }
        submit([Mutation(entity: WorkflowState.entity, id: id, kind: "update", data: ["position": .number(position)])])
    }

    /// A status dragged onto another of its category takes that one's place: dragged down it
    /// lands after the target, dragged up it lands before it.
    public func dropState(_ id: String, onto targetId: String) {
        guard let st = states[id], let target = states[targetId], st.teamId == target.teamId, st.type == target.type, id != targetId else { return }
        let same = workflowStates(st.teamId).filter { $0.type == st.type }
        guard let from = same.firstIndex(where: { $0.id == id }), let to = same.firstIndex(where: { $0.id == targetId }) else { return }
        if from < to {
            reorderState(id, before: same.indices.contains(to + 1) ? same[to + 1].id : nil)
        } else {
            reorderState(id, before: targetId)
        }
    }

    // MARK: Estimates

    public func estimateSettings(team teamId: String) -> EstimateSettings {
        teams[teamId]?.estimates ?? EstimateSettings()
    }

    public func setEstimateSettings(team teamId: String, _ settings: EstimateSettings) {
        updateTeam(teamId, settings.row)
    }

    /// Values offered for these issues: the shared team's scale, or none when the issues span
    /// teams with different scales or estimates are off.
    public func estimateOptions(for ids: [String]) -> (scale: EstimateScale, values: [Int])? {
        let settings = Set(ids.compactMap { issues[$0]?.teamId }).map { estimateSettings(team: $0) }
        guard let first = settings.first, first.enabled, settings.allSatisfy({ $0.values == first.values && $0.scale == first.scale }) else { return nil }
        return (first.scale, first.values)
    }

    /// Sets (or clears, with nil) the estimate of issues. Values outside the scale are ignored.
    public func setEstimate(_ ids: [String], _ value: Int?) {
        if let value { guard estimateOptions(for: ids)?.values.contains(value) == true else { return } }
        updateIssues(ids, ["estimate": .from(value)])
    }

    /// "M", "3 points" or nil.
    public func estimateLabel(_ issue: Issue, long: Bool = false) -> String? {
        guard let e = issue.estimate else { return nil }
        let scale = estimateSettings(team: issue.teamId).scale
        if scale == .tshirt { return scale.label(e) }
        return long ? (e == 1 ? "1 point" : "\(e) points") : String(e)
    }

    /// Summed points: T-shirt sizes count as their numbers, and blanks count as one where the
    /// team asks for it. Teams without estimates add nothing.
    public func estimateTotal(_ list: [Issue]) -> Int {
        var cache: [String: EstimateSettings] = [:]
        return list.reduce(0) { sum, issue in
            let s = cache[issue.teamId] ?? estimateSettings(team: issue.teamId)
            cache[issue.teamId] = s
            return sum + s.points(issue.estimate)
        }
    }

    /// Points done and in scope, for cycle and project progress: completed issues against all
    /// but canceled ones. Nil when none of the issues' teams uses estimates.
    public func pointProgress(_ list: [Issue]) -> (done: Int, total: Int)? {
        guard usesEstimates(list) else { return nil }
        let counted = list.filter { states[$0.stateId]?.type != .canceled }
        return (estimateTotal(counted.filter { states[$0.stateId]?.type == .completed }), estimateTotal(counted))
    }

    /// Whether any of these issues belongs to a team with estimates on.
    public func usesEstimates(_ list: [Issue]) -> Bool {
        Set(list.map(\.teamId)).contains { estimateSettings(team: $0).enabled }
    }

    // MARK: Due dates

    /// Sets (or clears, with nil) the due date, as `YYYY-MM-DD`.
    public func setDueDate(_ ids: [String], _ day: String?) {
        if let day { guard DueBadge.parseDay(day) != nil else { return } }
        updateIssues(ids, ["due_date": .from(day)])
    }

    public func dueBadge(_ issue: Issue, now: Date = Date(), calendar: Calendar = .current) -> DueBadge? {
        DueBadge.make(dueDate: issue.dueDate, closed: states[issue.stateId]?.type.isClosed ?? false, now: now, calendar: calendar)
    }
}

extension DueBadge {
    /// A due date typed into the picker: `2026-12-24`, `today`, `tomorrow`, `3` or `3d` (days),
    /// `2w` (weeks), `in 5 days`, `in 2 weeks`. Returns `YYYY-MM-DD`, or nil when it isn't one.
    public static func parseInput(_ raw: String, now: Date = Date(), calendar: Calendar = .current) -> String? {
        var s = raw.trimmingCharacters(in: .whitespaces).lowercased()
        if parseDay(s, calendar: calendar) != nil, s.count == 10 { return s }
        let today = calendar.startOfDay(for: now)
        func offset(_ days: Int) -> String? { calendar.date(byAdding: .day, value: days, to: today).map { format($0, calendar: calendar) } }
        switch s {
        case "today": return offset(0)
        case "tomorrow": return offset(1)
        default: break
        }
        if s.hasPrefix("in ") { s.removeFirst(3) }
        s = s.replacingOccurrences(of: " ", with: "")
        let digits = s.prefix { $0.isNumber }
        guard let n = Int(digits), n < 3650 else { return nil }
        switch String(s.dropFirst(digits.count)) {
        case "", "d", "day", "days": return offset(n)
        case "w", "week", "weeks": return offset(n * 7)
        default: return nil
        }
    }
}
