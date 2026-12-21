import Foundation

// Cycle analytics and scheduling: progress (scope by points or issues), the success score,
// capacity from recent velocity, the progress graph series, gaps between cycles, and the
// writes behind rename, reschedule, start now and end today. The server applies the same
// scope rule when it records `cycle_snapshots` (server/src/cycles.rs, `metrics`).

/// The ranges the server accepts for a team's cycle settings (server/src/cycles.rs). Every
/// picker and menu offers exactly these.
public enum CycleLimits {
    public static let durationWeeks = 1...8
    public static let cooldownWeeks = 0...4
    public static let upcoming = 1...15
}

/// One day of a cycle's progress, recorded by the server and frozen once the cycle completes.
public struct CycleSnapshot: Record {
    public static let entity = "cycle_snapshots"
    public let id: String
    public var cycleId: String
    public var teamId: String
    /// The team's local calendar day, "YYYY-MM-DD".
    public var day: String
    public var scope: Double
    public var started: Double
    public var completed: Double
    public var unit: CycleProgress.Unit

    public init?(row: Row) {
        guard let id = row["id"]?.string, let cycleId = row["cycle_id"]?.string, let day = row["day"]?.string else { return nil }
        self.id = id
        self.cycleId = cycleId
        self.teamId = row["team_id"]?.string ?? ""
        self.day = day
        self.scope = row["scope"]?.double ?? 0
        self.started = row["started"]?.double ?? 0
        self.completed = row["completed"]?.double ?? 0
        self.unit = CycleProgress.Unit(rawValue: row["unit"]?.string ?? "") ?? .issues
    }

    public var progress: CycleProgress { CycleProgress(scope: scope, started: started, completed: completed, unit: unit) }
}

/// Whether an issue was planned into its cycle or added after the cycle started.
public enum CycleAddition: String, CaseIterable, Sendable {
    case planned, added

    public var title: String {
        switch self {
        case .planned: "Planned before start"
        case .added: "Added after start"
        }
    }
}

/// A cycle's scope and how much of it is started and completed.
public struct CycleProgress: Equatable, Sendable {
    public enum Unit: String, Sendable { case points, issues }
    public var scope: Double
    public var started: Double
    public var completed: Double
    public var unit: Unit

    public init(scope: Double, started: Double, completed: Double, unit: Unit) {
        self.scope = scope
        self.started = started
        self.completed = completed
        self.unit = unit
    }

    /// Completed work counts fully and started work a quarter: 0…1, nil for an empty cycle.
    public var score: Double? {
        scope > 0 ? min(1, (completed + 0.25 * started) / scope) : nil
    }

    public var completedFraction: Double { scope > 0 ? completed / scope : 0 }

    /// "12 points", "1 issue".
    public static func amount(_ v: Double, _ unit: Unit) -> String {
        let n = v.rounded() == v ? String(Int(v)) : String(format: "%.1f", v)
        let word = unit == .points ? "point" : "issue"
        return "\(n) \(word)\(v == 1 ? "" : "s")"
    }
}

/// One point of the progress graph.
public struct CyclePoint: Equatable, Sendable {
    public init(date: Date, scope: Double, started: Double, completed: Double) {
        self.date = date; self.scope = scope; self.started = started; self.completed = completed
    }
    public var date: Date
    public var scope: Double
    public var started: Double
    public var completed: Double
}

/// The progress graph of one cycle: recorded days (plus today, live, while it runs) and the
/// ideal line from nothing done at the start to the whole scope at the end.
public struct CycleGraph: Equatable, Sendable {
    public var start: Date
    public var end: Date
    public var points: [CyclePoint]
    public var unit: CycleProgress.Unit
    /// Frozen: the cycle has completed, so the points no longer change.
    public var frozen: Bool

    /// Ideal completed work at `date`: a straight line to the latest scope.
    public func ideal(at date: Date) -> Double {
        let total = end.timeIntervalSince(start)
        guard total > 0, let scope = points.last?.scope else { return 0 }
        return scope * min(1, max(0, date.timeIntervalSince(start) / total))
    }
}

/// What lies between two consecutive cycles of a team.
public enum CycleGap: Equatable, Sendable {
    /// The team's configured cooldown.
    case cooldown(days: Int)
    /// A cooldown of another length than configured (after a reschedule or a new start day).
    case adjusted(days: Int)
    /// No cooldown is configured, but the next cycle starts later: the team is paused.
    case paused(days: Int)

    public var days: Int {
        switch self {
        case .cooldown(let d), .adjusted(let d), .paused(let d): d
        }
    }

    public var title: String {
        let span = "\(days) day\(days == 1 ? "" : "s")"
        switch self {
        case .cooldown: return "Cooldown · \(span)"
        case .adjusted: return "Adjusted cooldown · \(span)"
        case .paused: return "Paused · \(span)"
        }
    }
}

/// Whether the work planned into a cycle fits what the team usually finishes.
public struct CycleCapacity: Equatable, Sendable {
    public enum Basis: Equatable, Sendable {
        /// Average completed work of this many recent cycles, per day, times this cycle's length.
        case velocity(cycles: Int)
        /// No history yet: one unit per member per week.
        case teamSize(members: Int)
    }
    public var planned: Double
    public var capacity: Double
    public var unit: CycleProgress.Unit
    public var basis: Basis

    /// Planned work over capacity (1 = exactly full).
    public var load: Double { capacity > 0 ? planned / capacity : (planned > 0 ? .infinity : 0) }
    public var fits: Bool { planned <= capacity }
}

extension Workspace {
    // MARK: Progress

    /// The team's local calendar.
    public func cycleCalendar(team teamId: String) -> Calendar {
        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = teams[teamId].flatMap { TimeZone(identifier: $0.timezone) } ?? TimeZone(identifier: "UTC")!
        return cal
    }

    /// Progress of `list` by the team's scope rule: estimate points when the team estimates (an
    /// unestimated issue counts as the team default: 1 with "blank counts as one", else 0),
    /// otherwise one per issue. Canceled and archived issues don't count.
    public func cycleProgress(_ list: [Issue], team teamId: String) -> CycleProgress {
        let settings = estimateSettings(team: teamId)
        var p = CycleProgress(scope: 0, started: 0, completed: 0, unit: settings.enabled ? .points : .issues)
        for issue in list where issue.archivedAt == nil {
            guard let type = states[issue.stateId]?.type, type != .canceled else { continue }
            let w = settings.enabled ? Double(settings.points(issue.estimate)) : 1
            p.scope += w
            if type == .started { p.started += w }
            if type == .completed { p.completed += w }
        }
        return p
    }

    /// A cycle's progress now, from its issues.
    public func cycleProgress(_ cycleId: String) -> CycleProgress? {
        guard let c = cycles[cycleId] else { return nil }
        return cycleProgress(issues(inCycle: cycleId), team: c.teamId)
    }

    /// The recorded days of a cycle, oldest first.
    public func snapshots(of cycleId: String) -> [CycleSnapshot] {
        cycleSnapshots.values.filter { $0.cycleId == cycleId }.sorted { $0.day < $1.day }
    }

    /// A completed cycle's final progress (its last recorded day), else its progress now.
    public func finalProgress(_ cycleId: String) -> CycleProgress? {
        if let c = cycles[cycleId], c.completedAt != nil || c.archivedAt != nil, let last = snapshots(of: cycleId).last { return last.progress }
        return cycleProgress(cycleId)
    }

    /// The success score: completed work counts fully and started work a quarter.
    public func cycleScore(_ cycleId: String) -> Double? { finalProgress(cycleId)?.score }

    /// Whether the issue was planned into its cycle or added after the cycle started.
    public func cycleAddition(_ issue: Issue) -> CycleAddition? {
        guard let id = issue.cycleId, let c = cycles[id] else { return nil }
        guard let added = issue.cycleAddedAt else { return .planned }
        return added > c.startsAt ? .added : .planned
    }

    // MARK: Graph

    /// The progress graph: each recorded day, then (while the cycle runs) today from the live
    /// issues, so the line moves as work does.
    public func cycleGraph(_ cycleId: String, now: Date = Date()) -> CycleGraph? {
        guard let c = cycles[cycleId] else { return nil }
        let cal = cycleCalendar(team: c.teamId)
        let fmt = DateFormatter()
        fmt.calendar = cal
        fmt.timeZone = cal.timeZone
        fmt.locale = Locale(identifier: "en_US_POSIX")
        fmt.dateFormat = "yyyy-MM-dd"
        let live = c.completedAt == nil && c.archivedAt == nil
        let liveUnit: CycleProgress.Unit = estimateSettings(team: c.teamId).enabled ? .points : .issues
        // One unit per line: while the cycle runs, days recorded before the team switched
        // estimates on or off are left out.
        var points: [CyclePoint] = snapshots(of: cycleId).filter { !live || $0.unit == liveUnit }.compactMap { s in
            fmt.date(from: s.day).map { CyclePoint(date: $0, scope: s.scope, started: s.started, completed: s.completed) }
        }
        let unit = snapshots(of: cycleId).last?.unit ?? (estimateSettings(team: c.teamId).enabled ? .points : .issues)
        if live, c.startsAt <= now, let p = cycleProgress(cycleId) {
            let today = cal.startOfDay(for: min(now, c.endsAt.addingTimeInterval(-1)))
            points.removeAll { $0.date >= today }
            points.append(CyclePoint(date: today, scope: p.scope, started: p.started, completed: p.completed))
        }
        return CycleGraph(start: c.startsAt, end: c.endsAt, points: points, unit: live ? liveUnit : unit, frozen: !live)
    }

    // MARK: Schedule

    /// What lies between each cycle and the next (keyed by the earlier cycle's id); cycles
    /// that follow on directly have no entry.
    public func cycleGaps(team teamId: String) -> [String: CycleGap] {
        // Two visible cycles separated by an archived one were never adjacent.
        let list = cycles.values.filter { $0.teamId == teamId }.sorted { $0.startsAt < $1.startsAt }
        let cal = cycleCalendar(team: teamId)
        let cooldown = (teams[teamId]?.cycleCooldownWeeks ?? 0) * 7
        var out: [String: CycleGap] = [:]
        for (a, b) in zip(list, list.dropFirst()) where a.archivedAt == nil && b.archivedAt == nil && b.startsAt > a.endsAt {
            let days = cal.dateComponents([.day], from: cal.startOfDay(for: a.endsAt), to: cal.startOfDay(for: b.startsAt)).day ?? 0
            guard days > 0 else { continue }
            out[a.id] = cooldown == 0 ? .paused(days: days) : (days == cooldown ? .cooldown(days: days) : .adjusted(days: days))
        }
        return out
    }

    /// Capacity of a cycle that has not started: the work the team finished per day over its
    /// last three completed cycles (all their completed work over all the days they ran), times
    /// this cycle's length; with no history, one unit per member per week. A cycle that ran
    /// less than a day (closed early by "start next now" or "end today") is too short to
    /// measure and is skipped.
    public func cycleCapacity(_ cycleId: String, now: Date = Date()) -> CycleCapacity? {
        guard let c = cycles[cycleId], c.isUpcoming(at: now), let planned = cycleProgress(cycleId) else { return nil }
        let days = c.endsAt.timeIntervalSince(c.startsAt) / 86_400
        let ran = { (h: Cycle) in h.endsAt.timeIntervalSince(h.startsAt) / 86_400 }
        let history = cycles.values.filter { $0.teamId == c.teamId && $0.completedAt != nil && ran($0) >= 1 }.sorted { $0.endsAt > $1.endsAt }.prefix(3)
        let measured: [(done: Double, days: Double)] = history.compactMap { h in
            guard let p = finalProgress(h.id), p.unit == planned.unit else { return nil }
            return (p.completed, ran(h))
        }
        if !measured.isEmpty {
            let rate = measured.map(\.done).reduce(0, +) / measured.map(\.days).reduce(0, +)
            return CycleCapacity(planned: planned.scope, capacity: (rate * days).rounded(), unit: planned.unit, basis: .velocity(cycles: measured.count))
        }
        let members = max(1, members(of: c.teamId).count)
        return CycleCapacity(planned: planned.scope, capacity: (Double(members) * days / 7).rounded(), unit: planned.unit, basis: .teamSize(members: members))
    }

    // MARK: Writes

    /// "YYYY-MM-DD" of `date` in the team's zone, which the server reads as that day's midnight.
    public func cycleDay(_ date: Date, team teamId: String) -> String {
        let cal = cycleCalendar(team: teamId)
        let d = cal.dateComponents([.year, .month, .day], from: date)
        return String(format: "%04d-%02d-%02d", d.year ?? 1970, d.month ?? 1, d.day ?? 1)
    }

    func updateCycle(_ id: String, _ fields: Row) {
        guard let cycle = cycles[id], cycle.archivedAt == nil, !fields.isEmpty else { return }
        submit([Mutation(entity: Cycle.entity, id: id, kind: "update", data: fields)])
    }

    /// Rename a cycle; a plain number renumbers it and the cycles after it, and an empty name
    /// goes back to "Cycle N".
    public func renameCycle(_ id: String, _ name: String) { updateCycle(id, ["name": .string(name)]) }

    public func setCycleDescription(_ id: String, _ text: String) {
        updateCycle(id, ["description": text.isEmpty ? .null : .string(text)])
    }

    /// Midnight starting `date`'s day in the team's zone, as the server's timestamp format.
    public func cycleMidnight(_ date: Date, team teamId: String) -> String {
        Dates.fractional.string(from: cycleCalendar(team: teamId).startOfDay(for: date))
    }

    /// Move a cycle that has not started (or the running cycle's end) to midnight of the given
    /// days in the team's zone. Later cycles shift with a moved end; a later start leaves a gap.
    public func rescheduleCycle(_ id: String, start: Date? = nil, end: Date? = nil) {
        guard let c = cycles[id] else { return }
        var f: Row = [:]
        if let start { f["starts_at"] = .string(cycleMidnight(start, team: c.teamId)) }
        if let end { f["ends_at"] = .string(cycleMidnight(end, team: c.teamId)) }
        updateCycle(id, f)
    }

    /// Start the next cycle now: the running one closes and its open work moves over.
    public func startCycleNow(_ id: String, now: Date = Date()) {
        updateCycle(id, ["starts_at": .string(Dates.fractional.string(from: now))])
    }

    /// End the running cycle now: its open work moves to the next cycle.
    public func endCycleToday(_ id: String, now: Date = Date()) {
        updateCycle(id, ["ends_at": .string(Dates.fractional.string(from: now))])
    }

    /// Switch auto-add for started issues; when switching it on, say what happens to started
    /// issues that have no cycle yet: `"backlog"` or `"cycle"`.
    public func setCycleAutoAddStarted(team teamId: String, _ on: Bool, existing: String? = nil) {
        var f: Row = ["cycle_auto_add_started": .bool(on)]
        if on, let existing { f["cycle_auto_add_existing"] = .string(existing) }
        updateTeam(teamId, f)
    }

    /// Started issues of the team that have no cycle (what the auto-add choice is about).
    public func looseStartedIssues(team teamId: String) -> [Issue] {
        issues.values.filter { $0.teamId == teamId && $0.cycleId == nil && $0.archivedAt == nil && states[$0.stateId]?.type == .started }
    }
}
