import Foundation

// A project's progress graph: weekly scope, started and completed work replayed from the op
// log (`GET /api/projects/{id}/progress`, server/src/project_page.rs), a velocity-based
// completion prediction with optimistic and pessimistic bounds, and the completion breakdown
// per assignee and per label.

/// One moment an issue's part in a project's graph changed, as the server replays it.
public struct ProgressEvent: Decodable, Hashable, Sendable {
    public var issueId: String
    public var at: Date
    /// In the project and not archived.
    public var inScope: Bool
    public var estimate: Int?
    public var started: Bool
    public var completed: Bool
    public var canceled: Bool

    public init(issueId: String, at: Date, inScope: Bool, estimate: Int? = nil, started: Bool = false, completed: Bool = false, canceled: Bool = false) {
        (self.issueId, self.at, self.inScope, self.estimate, self.started, self.completed, self.canceled) = (issueId, at, inScope, estimate, started, completed, canceled)
    }

    enum CodingKeys: String, CodingKey {
        case at, estimate, started, completed, canceled
        case issueId = "issue_id"
        case inScope = "in_scope"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        issueId = try c.decode(String.self, forKey: .issueId)
        at = Dates.parse(try c.decode(String.self, forKey: .at)) ?? .distantPast
        inScope = try c.decode(Bool.self, forKey: .inScope)
        estimate = try c.decodeIfPresent(Int.self, forKey: .estimate)
        started = try c.decodeIfPresent(Bool.self, forKey: .started) ?? false
        completed = try c.decodeIfPresent(Bool.self, forKey: .completed) ?? false
        canceled = try c.decodeIfPresent(Bool.self, forKey: .canceled) ?? false
    }
}

/// The state at the end of one week (or now, for the current week).
public struct ProjectWeek: Hashable, Sendable {
    /// The first day of the week, at midnight.
    public var start: Date
    /// The moment the values are measured: the week's end, or now for the current week.
    public var at: Date
    public var scope: Double
    /// Started or completed (the started line sits on top of the completed one).
    public var started: Double
    public var completed: Double

    public init(start: Date, at: Date, scope: Double, started: Double, completed: Double) {
        (self.start, self.at, self.scope, self.started, self.completed) = (start, at, scope, started, completed)
    }
}

/// When the remaining work is likely done at the recent pace, and the range around it.
public struct ProjectPrediction: Hashable, Sendable {
    /// Average work completed per week over the measured weeks.
    public var velocity: Double
    public var remaining: Double
    /// How many full weeks the velocity is measured over.
    public var weeks: Int
    public var likely: Date
    /// At the faster pace (velocity plus one standard deviation).
    public var optimistic: Date
    /// At the slower pace (velocity minus one standard deviation, never below a quarter of it).
    public var pessimistic: Date
}

public enum ProjectGraph {
    /// Weeks of recent history the prediction looks at.
    public static let velocityWindow = 6
    /// Full weeks of work needed before the graph predicts anything.
    public static let minimumWeeks = 2

    /// The weekly series from `events` (oldest first), from the week of the first event (or
    /// `start`, if earlier) to the week holding `now`. An issue counts toward scope while it is
    /// in the project and not canceled; `weight` turns an event into points or one issue.
    public static func weekly(_ events: [ProgressEvent], start: Date? = nil, now: Date, calendar: Calendar,
                              weight: (ProgressEvent) -> Double = { _ in 1 }) -> [ProjectWeek] {
        let sorted = events.filter { $0.at <= now && $0.at > .distantPast }.sorted { $0.at < $1.at }
        guard let first = [sorted.first?.at, start].compactMap({ $0 }).min(), first <= now,
              var week = calendar.dateInterval(of: .weekOfYear, for: first)?.start else { return [] }
        var state: [String: ProgressEvent] = [:]
        var i = 0
        var out: [ProjectWeek] = []
        while out.isEmpty || week < now {
            guard let next = calendar.date(byAdding: .weekOfYear, value: 1, to: week) else { break }
            let at = min(next, now)
            while i < sorted.count, sorted[i].at < next {
                state[sorted[i].issueId] = sorted[i]
                i += 1
            }
            var p = ProjectWeek(start: week, at: at, scope: 0, started: 0, completed: 0)
            for e in state.values where e.inScope && !e.canceled {
                let w = weight(e)
                p.scope += w
                if e.started || e.completed { p.started += w }
                if e.completed { p.completed += w }
            }
            out.append(p)
            week = next
        }
        return out
    }

    /// Up to this much history the graph draws a point per day; after it, one per week.
    public static let dailyWithin: TimeInterval = 8 * 7 * 86_400

    /// What the graph draws: the state at the end of every day (young project) or week, and now.
    /// It opens with an empty point where the work began, so that even one day of history is a
    /// line that rises instead of a dot.
    public static func series(_ events: [ProgressEvent], start: Date? = nil, now: Date, calendar: Calendar,
                              weight: (ProgressEvent) -> Double = { _ in 1 }) -> [ProjectWeek] {
        // Events without a readable time would stretch the graph over centuries.
        let sorted = events.filter { $0.at <= now && $0.at > .distantPast }.sorted { $0.at < $1.at }
        guard let first = sorted.first?.at else { return [] }
        // A start date before the first issue is a flat lead-in; keep it to a month.
        let begin = max(min(first, start ?? first), first.addingTimeInterval(-30 * 86_400))
        let daily = now.timeIntervalSince(begin) <= dailyWithin
        let unit: Calendar.Component = daily ? .day : .weekOfYear
        guard var bucket = calendar.dateInterval(of: unit, for: begin)?.start else { return [] }
        var out = [ProjectWeek(start: bucket, at: bucket, scope: 0, started: 0, completed: 0)]
        var state: [String: ProgressEvent] = [:]
        var i = 0
        while bucket < now, let next = calendar.date(byAdding: unit, value: 1, to: bucket) {
            while i < sorted.count, sorted[i].at < next {
                state[sorted[i].issueId] = sorted[i]
                i += 1
            }
            var p = ProjectWeek(start: bucket, at: min(next, now), scope: 0, started: 0, completed: 0)
            for e in state.values where e.inScope && !e.canceled {
                let w = weight(e)
                p.scope += w
                if e.started || e.completed { p.started += w }
                if e.completed { p.completed += w }
            }
            out.append(p)
            bucket = next
        }
        return out
    }

    /// The likely completion date at the average weekly pace of the last `window` full weeks
    /// (counted from the first week with started or completed work), with bounds one standard
    /// deviation either side. `nil` with less than `minimumWeeks` of history, nothing
    /// completed in it, or nothing left to do.
    public static func predict(_ weeks: [ProjectWeek], now: Date, window: Int = velocityWindow) -> ProjectPrediction? {
        guard let last = weeks.last else { return nil }
        let remaining = last.scope - last.completed
        guard remaining > 0 else { return nil }
        // Full weeks only, from the first week work began.
        guard let firstWork = weeks.firstIndex(where: { $0.started > 0 || $0.completed > 0 }) else { return nil }
        let full = weeks.indices.filter { $0 >= firstWork && weeks[$0].at <= now && weeks[$0].at > weeks[$0].start.addingTimeInterval(6 * 86_400) }
        guard full.count >= minimumWeeks else { return nil }
        let used = full.suffix(window)
        let rates: [Double] = used.map { i in weeks[i].completed - (i > 0 ? weeks[i - 1].completed : 0) }
        let velocity = rates.reduce(0, +) / Double(rates.count)
        guard velocity > 0 else { return nil }
        let variance = rates.map { ($0 - velocity) * ($0 - velocity) }.reduce(0, +) / Double(rates.count)
        let sd = variance.squareRoot()
        let fast = velocity + sd
        let slow = max(velocity - sd, velocity / 4)
        let date = { (rate: Double) in now.addingTimeInterval(remaining / rate * 7 * 86_400) }
        return ProjectPrediction(velocity: velocity, remaining: remaining, weeks: rates.count,
                                 likely: date(velocity), optimistic: date(fast), pessimistic: date(slow))
    }

    /// Events from issues alone, for when the server's replay is not available (offline): each
    /// issue joins at its creation and starts, completes or is canceled at its timestamps.
    /// Issues that joined or left the project later are approximated.
    public static func events(fromIssues issues: [Issue]) -> [ProgressEvent] {
        var out: [ProgressEvent] = []
        for i in issues {
            var e = ProgressEvent(issueId: i.id, at: i.createdAt, inScope: true, estimate: i.estimate)
            out.append(e)
            if let s = i.startedAt { e.at = s; e.started = true; out.append(e) }
            if let c = i.completedAt { e.at = c; e.completed = true; out.append(e) }
            if let c = i.canceledAt { e.at = c; e.canceled = true; out.append(e) }
        }
        return out.sorted { $0.at < $1.at }
    }
}

/// One assignee's, label's or cycle's share of a project's work.
public struct ProgressShare: Hashable, Sendable, Identifiable {
    /// The user or label id; `nil` for unassigned issues, or issues without a label.
    public var key: String?
    public var done: Double
    public var total: Double
    public var id: String { key ?? "-" }
    public var fraction: Double { total > 0 ? done / total : 0 }
}

public enum ProgressBreakdown: String, CaseIterable, Sendable {
    case assignees, labels, cycles
    public var title: String { rawValue.capitalized }

    /// The Issues tab filter a breakdown row opens: exactly that one assignee or label (nil:
    /// none), replacing whatever the tab was filtered by.
    public func filter(_ key: String?) -> ViewFilter {
        ViewFilter(conditions: [FilterCondition(self == .assignees ? .assignee : self == .labels ? .label : .cycle, .in, [key])])
    }
}

/// The graph's time axis: from the first day to an end that leaves the history at least about a
/// third of the width. The end is the later of the pessimistic prediction and the target date
/// when they fit; a target further out is drawn as an
/// off-chart marker instead of stretching the axis.
public struct ProjectGraphAxis: Hashable, Sendable {
    public var start: Date
    public var end: Date
    /// The target date lies past `end` (show it as a label at the edge, not a rule).
    public var targetBeyond: Bool

    /// How much longer than the history the time ahead may be: the history keeps a third.
    public static let aheadPerHistory = 2.0
    /// Never more than half a year ahead.
    public static let maximumAhead: TimeInterval = 26 * 7 * 86_400
    /// Room after the last mark.
    public static let padding = 0.04

    public init(start: Date, now: Date, target: Date?, prediction: ProjectPrediction?) {
        let history = max(0, now.timeIntervalSince(start))
        // Nothing ahead to show: the history takes the whole width, however short it is.
        var ahead: TimeInterval = 0
        if let p = prediction { ahead = max(ahead, p.pessimistic.timeIntervalSince(now)) }
        if let t = target { ahead = max(ahead, t.timeIntervalSince(now)) }
        let shown = min(ahead, min(history * Self.aheadPerHistory, Self.maximumAhead))
        // At least an hour, so that a project from this minute still has an axis.
        let end = now.addingTimeInterval(max(shown + (history + shown) * Self.padding, 3_600))
        self.start = start
        self.end = end
        self.targetBeyond = target.map { $0 > end } ?? false
    }

    /// A date kept inside the axis (predictions that run past the end).
    public func clamp(_ date: Date) -> Date { min(max(date, start), end) }
    /// The share of the width before `now`.
    public func historyShare(now: Date) -> Double {
        let span = end.timeIntervalSince(start)
        return span > 0 ? now.timeIntervalSince(start) / span : 1
    }
}

/// Where the completed line may go from here: between the faster and the slower pace, up to the
/// scope, cut off at the axis.
public struct ProjectFan: Hashable, Sendable {
    public struct Edge: Hashable, Sendable { public var at: Date; public var low: Double; public var high: Double }
    public var edges: [Edge]

    public init(_ p: ProjectPrediction, axis: ProjectGraphAxis, now: Date, completed: Double, scope: Double) {
        func value(_ at: Date, reaching end: Date) -> Double {
            let span = end.timeIntervalSince(now)
            return span <= 0 ? scope : completed + (scope - completed) * min(1, max(0, at.timeIntervalSince(now) / span))
        }
        let times = [now, axis.clamp(p.optimistic), axis.clamp(p.pessimistic)].sorted()
        var out: [Edge] = []
        for t in times where out.last?.at != t { out.append(Edge(at: t, low: value(t, reaching: p.pessimistic), high: value(t, reaching: p.optimistic))) }
        edges = out
    }
}

extension Workspace {
    /// Changes when the graph of these issues could: their number and the last change to one.
    public func graphStamp(_ issues: [Issue]) -> String {
        "\(issues.count)|\(issues.map(\.updatedAt.timeIntervalSince1970).max() ?? 0)"
    }

    /// How much one issue weighs in a project's graph: its estimate (with the team's blank
    /// rule) when any of the project's teams uses estimates, else one issue.
    public func graphWeight(_ projectIssues: [Issue]) -> (ProgressEvent) -> Double {
        guard usesEstimates(projectIssues) else { return { _ in 1 } }
        let teamOf = Dictionary(projectIssues.map { ($0.id, $0.teamId) }, uniquingKeysWith: { a, _ in a })
        let blankAsOne = Dictionary(teams.values.map { ($0.id, $0.estimates.enabled && $0.estimates.blankAsOne) }, uniquingKeysWith: { a, _ in a })
        return { e in Double(e.estimate ?? (teamOf[e.issueId].flatMap { blankAsOne[$0] } == true ? 1 : 0)) }
    }

    /// Completion per assignee, label or cycle over a project's issues (canceled ones left out),
    /// biggest first; an issue with two labels counts under both.
    public func progressBreakdown(project projectId: String, by kind: ProgressBreakdown) -> [ProgressShare] {
        let list = issues(inProject: projectId).filter { states[$0.stateId]?.type != .canceled }
        let points = usesEstimates(list)
        func known(_ ids: [String]) -> [String?] {
            let left = Set(ids).filter { labels[$0] != nil }
            return left.isEmpty ? [nil] : left.map(Optional.some)
        }
        var shares: [String: ProgressShare] = [:]
        for issue in list {
            let w = points ? Double(estimateSettings(team: issue.teamId).points(issue.estimate)) : 1
            let done = states[issue.stateId]?.type == .completed
            let keys: [String?] = switch kind {
            case .assignees: [issue.assigneeId]
            // Labels that are gone don't count: the issue then has none.
            case .labels: known(issue.labelIds)
            case .cycles: [issue.cycleId.flatMap { cycles[$0] == nil ? nil : $0 }]
            }
            for k in keys {
                var s = shares[k ?? "-"] ?? ProgressShare(key: k, done: 0, total: 0)
                s.total += w
                if done { s.done += w }
                shares[k ?? "-"] = s
            }
        }
        // Biggest first; "No assignee" and "No label" last.
        return shares.values.sorted { a, b in
            if (a.key == nil) != (b.key == nil) { return b.key == nil }
            return a.total != b.total ? a.total > b.total : a.id < b.id
        }
    }
}

extension SyncEngine {
    /// The project's graph events, oldest first (`GET /api/projects/{id}/progress`).
    public func projectProgress(_ projectId: String) async throws -> [ProgressEvent] {
        guard let req = request("/api/projects/\(projectId)/progress") else { throw SyncError.badResponse(0) }
        struct Response: Decodable { var events: [ProgressEvent] }
        return try JSONDecoder().decode(Response.self, from: try await send(req)).events
    }
}
