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
        let sorted = events.filter { $0.at <= now }.sorted { $0.at < $1.at }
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

/// One assignee's or label's share of a project's work.
public struct ProgressShare: Hashable, Sendable, Identifiable {
    /// The user or label id; `nil` for unassigned issues, or issues without a label.
    public var key: String?
    public var done: Double
    public var total: Double
    public var id: String { key ?? "-" }
    public var fraction: Double { total > 0 ? done / total : 0 }
}

public enum ProgressBreakdown: String, CaseIterable, Sendable {
    case assignees, labels
    public var title: String { self == .assignees ? "Assignees" : "Labels" }

    /// The Issues tab filter a breakdown row opens: exactly that one assignee or label (nil:
    /// none), replacing whatever the tab was filtered by.
    public func filter(_ key: String?) -> ViewFilter {
        ViewFilter(conditions: [FilterCondition(self == .assignees ? .assignee : .label, .in, [key])])
    }
}

/// The graph's time axis: from the first week to an end that leaves the history at least
/// about half the width. The end is the later of the pessimistic prediction and a few weeks
/// after now, plus the target date when it fits; a target further out is drawn as an
/// off-chart marker instead of stretching the axis.
public struct ProjectGraphAxis: Hashable, Sendable {
    public var start: Date
    public var end: Date
    /// The target date lies past `end` (show it as a label at the edge, not a rule).
    public var targetBeyond: Bool

    /// Weeks shown after now at least, whatever the history.
    public static let minimumAhead: TimeInterval = 3 * 7 * 86_400
    /// Never more than half a year ahead.
    public static let maximumAhead: TimeInterval = 26 * 7 * 86_400
    /// Room after the last mark.
    public static let padding: TimeInterval = 3 * 86_400

    public init(start: Date, now: Date, target: Date?, prediction: ProjectPrediction?) {
        let history = max(0, now.timeIntervalSince(start))
        // The future (with its padding) may be as long as the history, so the history keeps
        // half; but always a few weeks, and never more than half a year.
        let room = min(max(history, Self.minimumAhead + Self.padding), Self.maximumAhead)
        var ahead = Self.minimumAhead
        if let p = prediction { ahead = max(ahead, p.pessimistic.timeIntervalSince(now)) }
        if let t = target { ahead = max(ahead, t.timeIntervalSince(now)) }
        let end = now.addingTimeInterval(min(ahead + Self.padding, room))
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

extension Workspace {
    /// How much one issue weighs in a project's graph: its estimate (with the team's blank
    /// rule) when any of the project's teams uses estimates, else one issue.
    public func graphWeight(_ projectIssues: [Issue]) -> (ProgressEvent) -> Double {
        guard usesEstimates(projectIssues) else { return { _ in 1 } }
        let teamOf = Dictionary(projectIssues.map { ($0.id, $0.teamId) }, uniquingKeysWith: { a, _ in a })
        let blankAsOne = Dictionary(teams.values.map { ($0.id, $0.estimates.enabled && $0.estimates.blankAsOne) }, uniquingKeysWith: { a, _ in a })
        return { e in Double(e.estimate ?? (teamOf[e.issueId].flatMap { blankAsOne[$0] } == true ? 1 : 0)) }
    }

    /// Completion per assignee or per label over a project's issues (canceled ones left out),
    /// biggest first; an issue with two labels counts under both.
    public func progressBreakdown(project projectId: String, by kind: ProgressBreakdown) -> [ProgressShare] {
        let list = issues(inProject: projectId).filter { states[$0.stateId]?.type != .canceled }
        let points = usesEstimates(list)
        var shares: [String: ProgressShare] = [:]
        for issue in list {
            let w = points ? Double(estimateSettings(team: issue.teamId).points(issue.estimate)) : 1
            let done = states[issue.stateId]?.type == .completed
            let keys: [String?] = switch kind {
            case .assignees: [issue.assigneeId]
            case .labels: issue.labelIds.isEmpty ? [nil] : issue.labelIds.filter { labels[$0] != nil }.map { Optional($0) }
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
