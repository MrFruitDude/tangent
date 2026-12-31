import Foundation

// Insights (INS-01 to INS-11): charts of the issues a view shows. The dataset is the view's
// destination and filters (display options do not apply: completed issues always count), with
// toggles for archived and unprioritized issues. A measure (count, effort, or one of four
// times) is sliced along the x-axis by one property and optionally segmented by a second.
//
// - Count and effort draw bars; the table under them has a row per slice and a column per
//   segment.
// - Times (cycle, lead, triage, age) draw one dot per issue with percentile lines; the table
//   shows each cell's median.
// - Slicing by time ("Weekly"/"Monthly") draws a burn-up: at the end of each bucket, every
//   issue created by then, stacked by the status it had at that moment. Status history comes
//   from the server's op log (`POST /api/insights/state-history`, server/src/insights.rs);
//   issues without it fall back to their started/completed/canceled timestamps.
//
// Everything here is computed on the client from the replica; the spec travels in links as
// `?insight=<json>` next to the view's `filter=`.

// MARK: - Spec

public enum InsightMeasure: String, Codable, CaseIterable, Sendable {
    case issueCount = "count", effort
    case cycleTime = "cycle_time", leadTime = "lead_time", triageTime = "triage_time", issueAge = "age"

    public var title: String {
        switch self {
        case .issueCount: "Issue count"
        case .effort: "Effort"
        case .cycleTime: "Cycle time"
        case .leadTime: "Lead time"
        case .triageTime: "Time in triage"
        case .issueAge: "Issue age"
        }
    }

    /// What it measures, for the picker.
    public var detail: String {
        switch self {
        case .issueCount: "Number of issues"
        case .effort: "Sum of estimates"
        case .cycleTime: "Started to completed"
        case .leadTime: "Created to completed"
        case .triageTime: "Time spent in triage"
        case .issueAge: "Time since created, open issues"
        }
    }

    public var isTime: Bool { ![.issueCount, .effort].contains(self) }
}

/// A property to slice (x-axis) or segment (colour) by.
public enum InsightDimension: String, Codable, CaseIterable, Sendable {
    case none, status, statusType = "status_type", assignee, creator, delegate, priority, label, project, cycle, milestone, team, estimate
    /// The template an issue was made from, and how it came in (`issues.source`, ISS-50).
    case template, origin
    case createdWeek = "created_week", createdMonth = "created_month", createdQuarter = "created_quarter"
    case completedWeek = "completed_week", completedMonth = "completed_month", completedQuarter = "completed_quarter"
    /// Burn-up: work by status over time.
    case burnUpWeek = "burnup_week", burnUpMonth = "burnup_month"

    public var title: String {
        switch self {
        case .none: "None"
        case .status: "Status"
        case .statusType: "Status type"
        case .assignee: "Assignee"
        case .creator: "Creator"
        case .delegate: "Delegate"
        case .priority: "Priority"
        case .label: "Label"
        case .project: "Project"
        case .cycle: "Cycle"
        case .milestone: "Milestone"
        case .team: "Team"
        case .estimate: "Estimate"
        case .template: "Template"
        case .origin: "Source"
        case .createdWeek: "Created (week)"
        case .createdMonth: "Created (month)"
        case .createdQuarter: "Created (quarter)"
        case .completedWeek: "Completed (week)"
        case .completedMonth: "Completed (month)"
        case .completedQuarter: "Completed (quarter)"
        case .burnUpWeek: "Time (weekly)"
        case .burnUpMonth: "Time (monthly)"
        }
    }

    public var isDate: Bool { [.createdWeek, .createdMonth, .createdQuarter, .completedWeek, .completedMonth, .completedQuarter, .burnUpWeek, .burnUpMonth].contains(self) }
    public var isBurnUp: Bool { self == .burnUpWeek || self == .burnUpMonth }

    /// The x-axis choices, burn-up last.
    public static let slices: [InsightDimension] = [.none, .status, .statusType, .assignee, .creator, .delegate, .priority, .label, .project, .cycle, .milestone, .team, .estimate, .template, .origin,
                                                    .createdWeek, .createdMonth, .createdQuarter, .completedWeek, .completedMonth, .completedQuarter, .burnUpWeek, .burnUpMonth]
    /// The segment choices.
    public static let segments: [InsightDimension] = [.none, .status, .statusType, .assignee, .creator, .delegate, .priority, .label, .project, .cycle, .milestone, .team, .estimate, .template, .origin]
}

public enum InsightKind: Sendable { case bars, scatter, burnUp }

public struct InsightSpec: Codable, Hashable, Sendable {
    public var measure: InsightMeasure = .issueCount
    public var slice: InsightDimension = .status
    public var segment: InsightDimension = .none
    public var includeArchived = false
    public var includeUnprioritized = true
    /// The percentile a scatter chart's y-axis is zoomed to (25, 50, 75 or 95); nil shows every dot.
    public var zoom: Int?

    public static let percentiles = [25, 50, 75, 95]

    public init(measure: InsightMeasure = .issueCount, slice: InsightDimension = .status, segment: InsightDimension = .none) {
        self.measure = measure
        self.slice = slice
        self.segment = segment
    }

    enum CodingKeys: String, CodingKey { case measure, slice, segment, archived, unprioritized, zoom }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        measure = try c.decodeIfPresent(InsightMeasure.self, forKey: .measure) ?? .issueCount
        slice = try c.decodeIfPresent(InsightDimension.self, forKey: .slice) ?? .status
        segment = try c.decodeIfPresent(InsightDimension.self, forKey: .segment) ?? .none
        includeArchived = try c.decodeIfPresent(Bool.self, forKey: .archived) ?? false
        includeUnprioritized = try c.decodeIfPresent(Bool.self, forKey: .unprioritized) ?? true
        zoom = try c.decodeIfPresent(Int.self, forKey: .zoom)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(measure, forKey: .measure)
        try c.encode(slice, forKey: .slice)
        try c.encode(segment, forKey: .segment)
        if includeArchived { try c.encode(true, forKey: .archived) }
        if !includeUnprioritized { try c.encode(false, forKey: .unprioritized) }
        try c.encodeIfPresent(zoom, forKey: .zoom)
    }

    public var kind: InsightKind { slice.isBurnUp ? .burnUp : measure.isTime ? .scatter : .bars }

    /// The insight a link carries (`?insight=`), if any.
    public static func from(url: URL) -> InsightSpec? {
        guard let raw = ViewLink.query(url, "insight") else { return nil }
        return ViewJSON.decode(InsightSpec.self, raw)
    }

    /// "insight-effort-by-label.csv".
    public var fileName: String {
        let by = slice == .none ? "" : "-by-\(slice.rawValue.replacingOccurrences(of: "_", with: "-"))"
        return "insight-\(measure.rawValue.replacingOccurrences(of: "_", with: "-"))\(by).csv"
    }
}

extension ViewLink {
    /// A view or list link with the insight added, so it reopens with the panel showing it.
    public static func withInsight(_ link: String, _ spec: InsightSpec) -> String {
        let json = ViewJSON.encode(spec).addingPercentEncoding(withAllowedCharacters: .alphanumerics.union(CharacterSet(charactersIn: "-._~"))) ?? ""
        return link + (link.contains("?") ? "&" : "?") + "insight=" + json
    }
}

// MARK: - Results

/// One value along an axis: a slice (x) or a segment (colour).
public struct InsightGroup: Identifiable, Hashable, Sendable {
    public let id: String
    public var title: String
    public var color: String?
    /// The bucket's start, for date slices.
    public var date: Date?
    public var issueIds: [String]
}

public struct InsightCell: Hashable, Sendable {
    /// Count, effort, a burn-up total, or (times) the median in seconds.
    public var value: Double
    public var issueIds: [String]
    public static let empty = InsightCell(value: 0, issueIds: [])
}

/// One issue on a scatter chart.
public struct InsightPoint: Identifiable, Hashable, Sendable {
    public var id: String { issueId + "|" + slice }
    public var issueId: String
    public var slice: String
    public var segment: String
    /// Where the dot sits on a date axis: when it completed (cycle, lead), left triage, or was created (age).
    public var date: Date
    public var value: TimeInterval
}

/// A temporary narrowing of the issue list from a bar, dot group, row, column or cell.
public struct InsightPick: Hashable, Sendable {
    public var title: String
    public var issueIds: Set<String>

    public init(title: String, issueIds: Set<String>) {
        self.title = title
        self.issueIds = issueIds
    }

    /// The sections with only the picked issues; empty groups drop out.
    public static func narrow(_ sections: [IssueSection], to pick: InsightPick?) -> [IssueSection] {
        guard let pick else { return sections }
        return sections.compactMap { s in
            var s = s
            s.issues = s.issues.filter { pick.issueIds.contains($0.id) }
            s.lanes = s.lanes.map { var l = $0; l.issues = l.issues.filter { pick.issueIds.contains($0.id) }; return l }
            return s.issues.isEmpty ? nil : s
        }
    }
}

/// A bar's hover card.
public struct InsightBarHover: Sendable {
    public struct Row: Hashable, Sendable {
        public var segmentId: String
        /// The segment's place, for its colour.
        public var index: Int
        public var title: String
        public var value: Double
        public var formatted: String
        /// Fractions (0...1): of this bar, and of every bar together.
        public var ofBar: Double?
        public var ofTotal: Double?
    }
    public var title: String
    public var rows: [Row]
    public var total: Double
    public var formattedTotal: String
    public var totalShare: Double?

    /// "39%"; nil stays nil.
    public static func percent(_ fraction: Double?) -> String? { fraction.map { String(format: "%.0f%%", $0 * 100) } }
}

/// A dot's hover card: its time and the (dimension, value) it is sliced and segmented by.
public struct InsightDotHover: Sendable {
    public var value: String
    public var slice: (dimension: String, value: String)?
    public var segment: (dimension: String, value: String)?
}

/// The list's temporary narrowing (a pick) and the list it was made on. Leaving that list
/// clears it, so coming back shows the whole list again.
public struct InsightPickState: Equatable, Sendable {
    public private(set) var pick: InsightPick?
    public private(set) var slice: String?
    public private(set) var segment: String?
    public private(set) var place: String?

    public init() {}

    public func active(at place: String) -> InsightPick? { self.place == place ? pick : nil }

    public func isPicked(slice: String?, segment: String?) -> Bool { pick != nil && self.slice == slice && self.segment == segment }

    /// Clicking a bar, row, column or cell: picks it, or clears it when it is already picked.
    public mutating func toggle(slice: String?, segment: String?, in result: InsightResult, at place: String) {
        if pick != nil, self.slice == slice, self.segment == segment, self.place == place { clear(); return }
        guard let p = result.pick(slice: slice, segment: segment) else { return }
        (pick, self.slice, self.segment, self.place) = (p, slice, segment, place)
    }

    public mutating func clear() { (pick, slice, segment, place) = (nil, nil, nil, nil) }

    /// The app went somewhere: a pick made on another list is dropped.
    public mutating func navigated(to place: String) { if pick != nil, self.place != place { clear() } }
}

public struct InsightResult: Sendable {
    public var spec: InsightSpec
    public var issueCount: Int
    public var slices: [InsightGroup]
    public var segments: [InsightGroup]
    var cells: [String: InsightCell]
    var sliceTotals: [String: InsightCell]
    var segmentTotals: [String: InsightCell]
    /// Sum of all bars (count, effort), or the burn-up's latest total, or (times) the dot count.
    public var total: Double
    public var points: [InsightPoint]
    /// Percentile → seconds, over every dot (times only).
    public var percentiles: [Int: Double]

    public var kind: InsightKind { spec.kind }

    static func key(_ slice: String, _ segment: String) -> String { slice + "\u{1}" + segment }

    public func cell(_ slice: String, _ segment: String) -> InsightCell? { cells[Self.key(slice, segment)] }
    public func sliceTotal(_ slice: String) -> InsightCell { sliceTotals[slice] ?? .empty }
    public func segmentTotal(_ segment: String) -> InsightCell { segmentTotals[segment] ?? .empty }

    /// A value as a fraction of the whole (bar hover).
    public func share(_ value: Double) -> Double { total > 0 ? value / total : 0 }

    /// What hovering a bar (or a burn-up bucket) shows: each segment's value with its share of
    /// the bar and of the whole chart, then the bar's total and its share. Times have no meaningful shares, so theirs are nil.
    public func barHover(_ slice: String) -> InsightBarHover? {
        guard let s = slices.first(where: { $0.id == slice }) else { return nil }
        let barTotal = sliceTotal(slice).value
        let shares = kind == .bars
        var rows: [InsightBarHover.Row] = []
        if spec.segment != .none || kind == .burnUp {
            for (i, g) in segments.enumerated() {
                guard let v = cell(slice, g.id)?.value, v > 0 else { continue }
                rows.append(.init(segmentId: g.id, index: i, title: g.title, value: v, formatted: format(v),
                                  ofBar: shares && barTotal > 0 ? v / barTotal : nil, ofTotal: shares ? share(v) : nil))
            }
        }
        return InsightBarHover(title: s.title, rows: rows, total: barTotal, formattedTotal: format(barTotal), totalShare: shares ? share(barTotal) : nil)
    }

    /// What hovering a dot shows besides its issue: its time, the slice it sits in and (with a
    /// segment) its segment.
    public func dotHover(_ issueId: String) -> InsightDotHover? {
        guard let p = points.first(where: { $0.issueId == issueId }) else { return nil }
        let slice = slices.first { $0.id == p.slice }
        let segment = spec.segment == .none ? nil : segments.first { $0.id == p.segment }
        return InsightDotHover(value: Insights.duration(p.value),
                               slice: slice.map { (spec.slice.title, $0.title) },
                               segment: segment.map { (spec.segment.title, $0.title) })
    }

    /// The scatter chart's y-axis top: the slowest dot, or the zoomed percentile.
    public var yDomainTop: Double {
        if let z = spec.zoom, let p = percentiles[z] { return p }
        return points.map(\.value).max() ?? 0
    }

    /// The issues behind a bar or row (`segment == nil`), a column (`slice == nil`) or a cell.
    public func pick(slice: String?, segment: String?) -> InsightPick? {
        let s = slice.flatMap { id in slices.first { $0.id == id } }
        let g = segment.flatMap { id in segments.first { $0.id == id } }
        if slice != nil && s == nil || segment != nil && g == nil { return nil }
        let ids: [String]
        switch (s, g) {
        case let (s?, g?): ids = cell(s.id, g.id)?.issueIds ?? []
        case let (s?, nil): ids = sliceTotal(s.id).issueIds
        case let (nil, g?): ids = segmentTotal(g.id).issueIds
        default: return nil
        }
        // An empty cell has nothing to show (the table disables it).
        guard !ids.isEmpty else { return nil }
        let burnUp = spec.slice.isBurnUp
        var parts: [String] = []
        if let s { parts.append(burnUp ? s.title : "\(spec.slice.title): \(s.title)") }
        if let g { parts.append("\(burnUp ? "Status" : spec.segment.title): \(g.title)") }
        return InsightPick(title: parts.joined(separator: " · "), issueIds: Set(ids))
    }

    /// A number for the table and hover: "3", "2.5", or a duration for times.
    public func format(_ value: Double) -> String {
        spec.measure.isTime ? Insights.duration(value) : Insights.number(value)
    }

    /// The underlying data: the table for bars and burn-ups, one row per dot for times.
    @MainActor
    public func csv(_ ws: Workspace) -> String {
        func field(_ s: String) -> String {
            var s = s
            // Spreadsheets run cells that start with these as formulas.
            if let f = s.first, "=+-@".contains(f) { s = "'" + s }
            return s.contains(where: { $0 == "," || $0 == "\"" || $0 == "\n" || $0 == "\r" }) ? "\"" + s.replacingOccurrences(of: "\"", with: "\"\"") + "\"" : s
        }
        var lines: [[String]] = []
        if kind == .scatter {
            var head = ["Issue", "Title"]
            if spec.slice != .none { head.append(spec.slice.title) }
            if spec.segment != .none { head.append(spec.segment.title) }
            head.append("\(spec.measure.title) (days)")
            lines.append(head)
            let sliceTitle = Dictionary(slices.map { ($0.id, $0.title) }, uniquingKeysWith: { a, _ in a })
            let segTitle = Dictionary(segments.map { ($0.id, $0.title) }, uniquingKeysWith: { a, _ in a })
            for p in points.sorted(by: { ($0.date, $0.issueId) < ($1.date, $1.issueId) }) {
                guard let issue = ws.issues[p.issueId] else { continue }
                var row = [ws.identifier(issue), issue.title]
                if spec.slice != .none { row.append(sliceTitle[p.slice] ?? "") }
                if spec.segment != .none { row.append(segTitle[p.segment] ?? "") }
                row.append(String(format: "%.2f", p.value / 86_400))
                lines.append(row)
            }
        } else {
            let showSegments = spec.segment != .none || kind == .burnUp
            var head = [kind == .burnUp ? (spec.slice == .burnUpMonth ? "Month" : "Week") : spec.slice.title]
            if showSegments { head += segments.map(\.title) }
            head.append("Total")
            lines.append(head)
            for s in slices {
                var row = [s.title]
                if showSegments { row += segments.map { Insights.number(cell(s.id, $0.id)?.value ?? 0) } }
                row.append(Insights.number(sliceTotal(s.id).value))
                lines.append(row)
            }
        }
        return lines.map { $0.map(field).joined(separator: ",") }.joined(separator: "\r\n") + "\r\n"
    }
}

// MARK: - Status history

/// One status an issue entered, from the server's op log.
public struct StateStep: Decodable, Hashable, Sendable {
    public var at: Date
    public var stateId: String

    public init(at: Date, stateId: String) {
        self.at = at
        self.stateId = stateId
    }

    enum CodingKeys: String, CodingKey { case at, stateId = "state_id" }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let raw = try c.decode(String.self, forKey: .at)
        guard let date = Dates.parse(raw) else { throw DecodingError.dataCorruptedError(forKey: .at, in: c, debugDescription: "bad date") }
        at = date
        stateId = try c.decode(String.self, forKey: .stateId)
    }
}

/// Issue id → its statuses, oldest first.
public typealias StateHistory = [String: [StateStep]]

extension SyncEngine {
    /// The status history of these issues (`POST /api/insights/state-history`), in chunks the server accepts.
    public func insightStateHistory(_ ids: [String]) async throws -> StateHistory {
        var out: StateHistory = [:]
        var start = 0
        while start < ids.count {
            let chunk = Array(ids[start..<min(start + 5000, ids.count)])
            start += chunk.count
            let body = try JSONSerialization.data(withJSONObject: ["issue_ids": chunk])
            guard let req = request("/api/insights/state-history", method: "POST", body: body) else { throw SyncError.badResponse(0) }
            struct Response: Decodable { var issues: [String: [StateStep]] }
            out.merge(try JSONDecoder().decode(Response.self, from: try await send(req)).issues) { a, _ in a }
        }
        return out
    }
}

// MARK: - Math and formatting

public enum Insights {
    /// The `p`th percentile (0-100) by linear interpolation between closest ranks (as
    /// spreadsheets' PERCENTILE.INC); nil for no values.
    public static func percentile(_ values: [Double], _ p: Double) -> Double? {
        guard !values.isEmpty else { return nil }
        let sorted = values.sorted()
        let rank = max(0, min(1, p / 100)) * Double(sorted.count - 1)
        let lo = Int(rank.rounded(.down)), hi = Int(rank.rounded(.up))
        return sorted[lo] + (sorted[hi] - sorted[lo]) * (rank - Double(lo))
    }

    /// "20m", "3h", "1.5d", "10d".
    public static func duration(_ seconds: Double) -> String {
        if seconds < 3600 { return "\(Int((seconds / 60).rounded()))m" }
        if seconds < 86_400 { return "\(trim(seconds / 3600))h" }
        return "\(trim(seconds / 86_400))d"
    }

    /// "3", "2.5".
    public static func number(_ v: Double) -> String { trim(v) }

    static func trim(_ v: Double) -> String {
        let r = (v * 10).rounded() / 10
        return r == r.rounded() ? String(Int(r)) : String(format: "%.1f", r)
    }
}

// MARK: - Computing

extension Workspace {
    /// The issues an insight analyses: the list's destination and the view's filters, completed
    /// issues included whatever the display options say, archived ones only when asked, and
    /// unprioritized ones unless left out. Triage issues follow the list's rule (TRI-16).
    public func insightIssues(_ base: IssueFilter, view: ViewFilter, spec: InsightSpec, now: Date = Date(), timeZone: TimeZone = .current) -> [Issue] {
        let triageOut = base.scope != .triage && !base.includesTriage && !view.namesTriage(in: self)
        return issues.values.filter { issue in
            if issue.archivedAt != nil && !spec.includeArchived && base.scope != .archived { return false }
            var probe = issue
            if spec.includeArchived, base.scope != .archived { probe.archivedAt = nil }
            guard base.matches(probe, in: self), view.matches(issue, in: self, now: now, timeZone: timeZone) else { return false }
            if triageOut, states[issue.stateId]?.type == .triage { return false }
            if !spec.includeUnprioritized, issue.priority == .none { return false }
            return true
        }
        .sorted { (teams[$0.teamId]?.key ?? "", $0.number ?? 0, $0.id) < (teams[$1.teamId]?.key ?? "", $1.number ?? 0, $1.id) }
    }

    /// One issue's time measure and the date its dot sits at; nil when it does not apply (not
    /// completed, closed, never in triage, or no status history for triage time).
    public func insightTime(_ issue: Issue, _ measure: InsightMeasure, history: StateHistory, now: Date) -> (value: TimeInterval, at: Date)? {
        switch measure {
        case .issueCount, .effort: return nil
        case .cycleTime:
            guard let start = issue.startedAt, let done = issue.completedAt, done >= start else { return nil }
            return (done.timeIntervalSince(start), done)
        case .leadTime:
            guard let done = issue.completedAt, done >= issue.createdAt else { return nil }
            return (done.timeIntervalSince(issue.createdAt), done)
        case .issueAge:
            if states[issue.stateId]?.type.isClosed == true { return nil }
            return (max(0, now.timeIntervalSince(issue.createdAt)), issue.createdAt)
        case .triageTime:
            // Issues that have left triage: the time spent in triage statuses, at the moment it left.
            guard let steps = history[issue.id], !steps.isEmpty else { return nil }
            var total: TimeInterval = 0
            var left: Date?
            for (i, step) in steps.enumerated() where states[step.stateId]?.type == .triage {
                guard i + 1 < steps.count else { return nil }  // still in triage
                total += steps[i + 1].at.timeIntervalSince(step.at)
                left = steps[i + 1].at
            }
            return left.map { (total, $0) }
        }
    }

    /// What an issue adds to effort: its estimate in its team's points.
    func insightWeight(_ issue: Issue, _ measure: InsightMeasure) -> Double {
        measure == .effort ? Double(estimateSettings(team: issue.teamId).points(issue.estimate)) : 1
    }

    /// The values of `dim` among `list`, in display order, each with its issues (an issue with
    /// several labels is under each).
    public func insightGroups(_ list: [Issue], by dim: InsightDimension, teamId: String?, calendar: Calendar = .current) -> [InsightGroup] {
        func fromSections(_ g: IssueGrouping) -> [InsightGroup] {
            group(list, by: g, teamId: teamId, showEmpty: false).map {
                InsightGroup(id: $0.id, title: $0.title, color: $0.color ?? $0.state?.color, date: nil, issueIds: $0.issues.map(\.id))
            }
        }
        func keyed(_ prefix: String, none: String, key: (Issue) -> String?, title: (String) -> String, color: (String) -> String? = { _ in nil }, order: (String, String) -> Bool) -> [InsightGroup] {
            var by: [String: [String]] = [:]
            for issue in list { by[key(issue) ?? "", default: []].append(issue.id) }
            var out = by.keys.filter { !$0.isEmpty }.sorted(by: order).map { k in
                InsightGroup(id: "\(prefix):\(k)", title: title(k), color: color(k), date: nil, issueIds: by[k] ?? [])
            }
            if let n = by[""] { out.append(InsightGroup(id: "\(prefix):", title: none, color: nil, date: nil, issueIds: n)) }
            return out
        }
        let userTitle = { (id: String) in self.users[id]?.name ?? "Unknown" }
        let userOrder = { (a: String, b: String) in (self.users[a]?.name ?? a) < (self.users[b]?.name ?? b) }
        switch dim {
        case .none, .burnUpWeek, .burnUpMonth:
            return [InsightGroup(id: "all", title: "All issues", color: nil, date: nil, issueIds: list.map(\.id))]
        case .status:
            // Along the workflow (backlog → todo → in progress → done), not the list's started-first order.
            let flow: [StateType] = [.triage, .backlog, .unstarted, .started, .completed, .canceled]
            let rank = { (g: InsightGroup) -> (Int, Double) in
                let s = g.issueIds.first.flatMap { self.issues[$0] }.flatMap { self.states[$0.stateId] }
                return (s.flatMap { flow.firstIndex(of: $0.type) } ?? 9, s?.position ?? 0)
            }
            return fromSections(.status).enumerated().sorted { let a = rank($0.element), b = rank($1.element); return (a.0, a.1, $0.offset) < (b.0, b.1, $1.offset) }.map(\.element)
        case .assignee: return fromSections(.assignee)
        case .priority: return fromSections(.priority)
        case .label: return fromSections(.label)
        case .project: return fromSections(.project)
        case .cycle: return fromSections(.cycle)
        case .milestone: return fromSections(.milestone)
        case .team: return fromSections(.team)
        case .statusType:
            let order: [StateType] = [.triage, .backlog, .unstarted, .started, .completed, .canceled]
            let by = Dictionary(grouping: list) { states[$0.stateId]?.type }
            return order.compactMap { t in
                guard let items = by[t], !items.isEmpty else { return nil }
                let sample = states.values.filter { $0.type == t }.min { ($0.position, $0.id) < ($1.position, $1.id) }
                return InsightGroup(id: "status_type:\(t.rawValue)", title: t.categoryTitle, color: sample?.color, date: nil, issueIds: items.map(\.id))
            }
        case .creator:
            return keyed("creator", none: "No creator", key: \.creatorId, title: userTitle, color: { self.users[$0]?.color }, order: userOrder)
        case .delegate:
            let name = { (id: String) in self.agent(id)?.name ?? "A removed agent" }
            return keyed("delegate", none: "No delegate", key: \.delegate, title: name, color: { self.agent($0)?.color }, order: { (name($0), $0) < (name($1), $1) })
        case .template:
            let name = { (id: String) in self.templates[id]?.name ?? "Deleted template" }
            return keyed("template", none: "No template", key: \.templateId, title: name, order: { (name($0), $0) < (name($1), $1) })
        case .origin:
            let name = { (raw: String) in IssueSource(rawValue: raw)?.title ?? raw.prefix(1).uppercased() + raw.dropFirst() }
            return keyed("origin", none: "Unknown source", key: \.source, title: name, order: { name($0) < name($1) })
        case .estimate:
            return keyed("estimate", none: "No estimate", key: { $0.estimate.map(String.init) }, title: { "\($0) \($0 == "1" ? "point" : "points")" },
                         order: { (Int($0) ?? 0) < (Int($1) ?? 0) })
        case .createdWeek, .createdMonth, .createdQuarter, .completedWeek, .completedMonth, .completedQuarter:
            let created = [.createdWeek, .createdMonth, .createdQuarter].contains(dim)
            let unit: Calendar.Component = [.createdWeek, .completedWeek].contains(dim) ? .weekOfYear : [.createdMonth, .completedMonth].contains(dim) ? .month : .quarter
            var by: [Date: [String]] = [:]
            var none: [String] = []
            for issue in list {
                guard let d = created ? issue.createdAt : issue.completedAt else { none.append(issue.id); continue }
                by[Self.bucketStart(d, unit, calendar), default: []].append(issue.id)
            }
            let prefix = dim.rawValue
            var out = by.keys.sorted().map { start in
                InsightGroup(id: "\(prefix):\(Self.bucketKey(start, calendar))", title: Self.bucketTitle(start, unit, calendar), color: nil, date: start, issueIds: by[start] ?? [])
            }
            if !none.isEmpty { out.append(InsightGroup(id: "\(prefix):", title: "Not completed", color: nil, date: nil, issueIds: none)) }
            return out
        }
    }

    /// The insight for `list` (from `insightIssues`).
    public func insights(_ list: [Issue], spec: InsightSpec, teamId: String?, history: StateHistory = [:], now: Date = Date(), calendar: Calendar = .current) -> InsightResult {
        if spec.kind == .burnUp { return burnUp(list, spec: spec, teamId: teamId, history: history, now: now, calendar: calendar) }
        let slices = insightGroups(list, by: spec.slice, teamId: teamId, calendar: calendar)
        let segments = insightGroups(list, by: spec.segment, teamId: teamId, calendar: calendar)
        let byId = Dictionary(list.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        let order = Dictionary(list.enumerated().map { ($1.id, $0) }, uniquingKeysWith: { a, _ in a })
        var segmentOf: [String: [String]] = [:]
        for g in segments { for id in g.issueIds { segmentOf[id, default: []].append(g.id) } }
        let sorted = { (ids: [String]) in ids.sorted { order[$0, default: 0] < order[$1, default: 0] } }

        var cells: [String: InsightCell] = [:]
        var sliceTotals: [String: InsightCell] = [:]
        var segmentTotals: [String: InsightCell] = [:]
        var points: [InsightPoint] = []
        var segIds: [String: Set<String>] = [:]
        if spec.measure.isTime {
            var times: [String: TimeInterval] = [:]
            var dates: [String: Date] = [:]
            for issue in list {
                if let t = insightTime(issue, spec.measure, history: history, now: now) { times[issue.id] = t.value; dates[issue.id] = t.at }
            }
            for s in slices {
                var sliceIds: [String] = []
                var cellIds: [String: [String]] = [:]
                for id in s.issueIds {
                    guard let v = times[id], let d = dates[id] else { continue }
                    sliceIds.append(id)
                    for g in segmentOf[id] ?? [] {
                        cellIds[g, default: []].append(id)
                        segIds[g, default: []].insert(id)
                        points.append(InsightPoint(issueId: id, slice: s.id, segment: g, date: d, value: v))
                    }
                }
                let median = { (ids: [String]) in Insights.percentile(ids.compactMap { times[$0] }, 50) ?? 0 }
                sliceTotals[s.id] = InsightCell(value: median(sliceIds), issueIds: sorted(sliceIds))
                for (g, ids) in cellIds { cells[InsightResult.key(s.id, g)] = InsightCell(value: median(ids), issueIds: sorted(ids)) }
            }
            for g in segments {
                let ids = sorted(Array(segIds[g.id] ?? []))
                segmentTotals[g.id] = InsightCell(value: Insights.percentile(ids.compactMap { times[$0] }, 50) ?? 0, issueIds: ids)
            }
            var percentiles: [Int: Double] = [:]
            let values = Array(times.values)
            for p in InsightSpec.percentiles { percentiles[p] = Insights.percentile(values, Double(p)) }
            // Only slices and segments that have a dot.
            return InsightResult(spec: spec, issueCount: list.count, slices: slices.filter { !(sliceTotals[$0.id]?.issueIds.isEmpty ?? true) },
                                 segments: segments.filter { !(segmentTotals[$0.id]?.issueIds.isEmpty ?? true) },
                                 cells: cells, sliceTotals: sliceTotals, segmentTotals: segmentTotals, total: Double(times.count), points: points, percentiles: percentiles)
        }
        var total: Double = 0
        var counted = Set<String>()
        for s in slices {
            var cellIds: [String: [String]] = [:]
            var sum: Double = 0
            for id in s.issueIds {
                guard let issue = byId[id] else { continue }
                let w = insightWeight(issue, spec.measure)
                sum += w
                if counted.insert(id).inserted { total += w }
                for g in segmentOf[id] ?? [] { cellIds[g, default: []].append(id) }
            }
            sliceTotals[s.id] = InsightCell(value: sum, issueIds: s.issueIds)
            for (g, ids) in cellIds {
                cells[InsightResult.key(s.id, g)] = InsightCell(value: ids.reduce(0) { $0 + insightWeight(byId[$1]!, spec.measure) }, issueIds: sorted(ids))
            }
        }
        for g in segments {
            segmentTotals[g.id] = InsightCell(value: g.issueIds.reduce(0) { $0 + (byId[$1].map { insightWeight($0, spec.measure) } ?? 0) }, issueIds: g.issueIds)
        }
        return InsightResult(spec: spec, issueCount: list.count, slices: slices, segments: segments, cells: cells, sliceTotals: sliceTotals,
                             segmentTotals: segmentTotals, total: total, points: [], percentiles: [:])
    }

    /// Work by status at the end of each week or month, cumulative: every issue created by then,
    /// in the status it had at that moment.
    func burnUp(_ list: [Issue], spec: InsightSpec, teamId: String?, history: StateHistory, now: Date, calendar: Calendar) -> InsightResult {
        let unit: Calendar.Component = spec.slice == .burnUpMonth ? .month : .weekOfYear
        let byName = spec.segment == .status
        var slices: [InsightGroup] = []
        var cells: [String: InsightCell] = [:]
        var sliceTotals: [String: InsightCell] = [:]
        var segInfo: [String: (title: String, color: String?, type: StateType, position: Double)] = [:]
        var segIds: [String: [String]] = [:]
        guard let first = list.map(\.createdAt).min() else {
            return InsightResult(spec: spec, issueCount: 0, slices: [], segments: [], cells: [:], sliceTotals: [:], segmentTotals: [:], total: 0, points: [], percentiles: [:])
        }
        // At most two years of weeks or three of months.
        let limit = calendar.date(byAdding: unit == .month ? .month : .weekOfYear, value: unit == .month ? -35 : -103, to: now) ?? first
        var start = Self.bucketStart(max(first, limit), unit, calendar)
        var latest: Double = 0
        while start <= now {
            guard let next = calendar.date(byAdding: unit, value: 1, to: start) else { break }
            let t = min(next, now)
            var bucket: [String: [String]] = [:]
            var weights: [String: Double] = [:]
            var all: [String] = []
            var sum: Double = 0
            for issue in list where issue.createdAt <= t {
                guard let state = stateAt(issue, t, history: history) else { continue }
                let key = byName ? "state:\(state.type.rawValue)/\(state.name)" : "status_type:\(state.type.rawValue)"
                if segInfo[key] == nil {
                    segInfo[key] = byName ? (state.name, state.color, state.type, state.position)
                        : (state.type.categoryTitle, states.values.filter { $0.type == state.type }.min { ($0.position, $0.id) < ($1.position, $1.id) }?.color ?? state.color, state.type, 0)
                }
                let w = insightWeight(issue, spec.measure)
                bucket[key, default: []].append(issue.id)
                weights[key, default: 0] += w
                all.append(issue.id)
                sum += w
            }
            let id = "\(spec.slice.rawValue):\(Self.bucketKey(start, calendar))"
            slices.append(InsightGroup(id: id, title: Self.bucketTitle(start, unit, calendar), color: nil, date: start, issueIds: all))
            sliceTotals[id] = InsightCell(value: sum, issueIds: all)
            for (k, ids) in bucket {
                cells[InsightResult.key(id, k)] = InsightCell(value: weights[k] ?? 0, issueIds: ids)
                segIds[k, default: []] += ids
            }
            latest = sum
            start = next
        }
        // Done work at the bottom, then started, unstarted, backlog, triage; canceled on top.
        let stack: [StateType] = [.completed, .started, .unstarted, .backlog, .triage, .canceled]
        let segments = segInfo.sorted { a, b in
            let ra = stack.firstIndex(of: a.value.type) ?? 9, rb = stack.firstIndex(of: b.value.type) ?? 9
            return (ra, a.value.position, a.value.title) < (rb, b.value.position, b.value.title)
        }
        .map { InsightGroup(id: $0.key, title: $0.value.title, color: $0.value.color, date: nil, issueIds: Array(Set(segIds[$0.key] ?? [])).sorted()) }
        var segmentTotals: [String: InsightCell] = [:]
        if let last = slices.last {
            for g in segments { segmentTotals[g.id] = cells[InsightResult.key(last.id, g.id)] ?? .empty }
        }
        return InsightResult(spec: spec, issueCount: list.count, slices: slices, segments: segments, cells: cells, sliceTotals: sliceTotals,
                             segmentTotals: segmentTotals, total: latest, points: [], percentiles: [:])
    }

    /// The status an issue had at `t`: from its history, else from its timestamps (a status of
    /// that kind in its team), else its current status.
    func stateAt(_ issue: Issue, _ t: Date, history: StateHistory) -> WorkflowState? {
        if let steps = history[issue.id], !steps.isEmpty {
            let step = steps.last { $0.at <= t } ?? steps[0]
            if let s = states[step.stateId] { return s }
        }
        let current = states[issue.stateId]
        let type: StateType
        if let c = issue.canceledAt, c <= t { type = .canceled }
        else if let c = issue.completedAt, c <= t { type = .completed }
        else if let s = issue.startedAt, s <= t { type = .started }
        else if let current, !current.type.isClosed, current.type != .started { return current }
        else { type = .unstarted }
        if let current, current.type == type { return current }
        return teamStates(issue.teamId).first { $0.type == type } ?? current
    }

    static func bucketStart(_ d: Date, _ unit: Calendar.Component, _ cal: Calendar) -> Date {
        if unit == .quarter {
            let c = cal.dateComponents([.year, .month], from: d)
            let (y, m) = (c.year ?? 2000, c.month ?? 1)
            let f = FuzzyDate.clampFiscal(FuzzyDate.fiscalStartMonth)
            let into = ((m - f) % 12 + 12) % 12
            let startIdx = y * 12 + (m - 1) - into % 3
            let sy = startIdx >= 0 ? startIdx / 12 : (startIdx - 11) / 12
            return cal.date(from: DateComponents(year: sy, month: startIdx - sy * 12 + 1, day: 1)) ?? d
        }
        return cal.dateInterval(of: unit, for: d)?.start ?? d
    }

    static func bucketKey(_ d: Date, _ cal: Calendar) -> String {
        let c = cal.dateComponents([.year, .month, .day], from: d)
        return String(format: "%04d-%02d-%02d", c.year ?? 0, c.month ?? 0, c.day ?? 0)
    }

    static func bucketTitle(_ d: Date, _ unit: Calendar.Component, _ cal: Calendar) -> String {
        let c = cal.dateComponents([.year, .month, .day], from: d)
        let month = FuzzyDate.monthNames[max(0, min(11, (c.month ?? 1) - 1))]
        switch unit {
        case .weekOfYear: return "Week of \(month) \(c.day ?? 1)"
        case .quarter: return FuzzyDate.label(bucketKey(d, cal), .quarter) ?? "\(month) \(c.year ?? 0)"
        default: return "\(month) \(c.year ?? 0)"
        }
    }
}
