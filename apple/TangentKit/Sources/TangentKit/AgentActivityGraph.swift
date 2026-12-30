import Foundation

// How much agents did over time, for the graph above their activity. The server counts
// (server/src/agent_activity/graph.rs); here are the periods to choose from and how it reads.

/// The time the graph covers.
public enum AgentActivityPeriod: Hashable, Sendable {
    case hour, threeHours, day, week, month
    /// Up to now, and moving on with it, when `to` is nil.
    case custom(from: Date, to: Date?)

    public static let presets: [AgentActivityPeriod] = [.hour, .threeHours, .day, .week, .month]
    public static let standard = AgentActivityPeriod.threeHours
    /// The longest one the server counts.
    public static let longest: TimeInterval = 366 * 86_400

    public var isCustom: Bool { if case .custom = self { true } else { false } }

    /// "3h", and "<from>/<to>" for one of your own. What is remembered, and `init(stored:)` reads.
    public var stored: String {
        switch self {
        case .hour: "1h"
        case .threeHours: "3h"
        case .day: "24h"
        case .week: "7d"
        case .month: "30d"
        case .custom(let from, let to): "\(Self.text(from))/\(to.map(Self.text) ?? "")"
        }
    }

    public init?(stored: String?) {
        guard let stored else { return nil }
        if let preset = Self.presets.first(where: { $0.stored == stored }) { self = preset; return }
        let ends = stored.split(separator: "/", omittingEmptySubsequences: false).map(String.init)
        guard ends.count == 2, let from = Dates.parse(ends[0]) else { return nil }
        if ends[1].isEmpty { self = .custom(from: from, to: nil); return }
        guard let to = Dates.parse(ends[1]), from < to else { return nil }
        self = .custom(from: from, to: to)
    }

    var query: [URLQueryItem] {
        guard case .custom(let from, let to) = self else { return [URLQueryItem(name: "last", value: stored)] }
        return [URLQueryItem(name: "from", value: Self.text(from))] + (to.map { [URLQueryItem(name: "to", value: Self.text($0))] } ?? [])
    }

    /// "in the last 3 hours", after a number of actions.
    public func phrase(timeZone: TimeZone = .current, locale: Locale = .current) -> String {
        switch self {
        case .hour: return "in the last hour"
        case .threeHours: return "in the last 3 hours"
        case .day: return "in the last 24 hours"
        case .week: return "in the last 7 days"
        case .month: return "in the last 30 days"
        case .custom(let from, let to):
            var style = Date.FormatStyle.dateTime.month(.abbreviated).day().hour().minute()
            style.timeZone = timeZone
            style.locale = locale
            return to.map { "from \(from.formatted(style)) to \($0.formatted(style))" } ?? "since \(from.formatted(style))"
        }
    }

    /// Why the server wouldn't count it, or nil.
    public static func trouble(from: Date, to: Date?, now: Date = Date()) -> String? {
        if from >= now { return "Choose a start in the past." }
        if let to, from >= to { return "Choose an end after the start." }
        if (to ?? now).timeIntervalSince(from) > longest { return "Choose at most a year." }
        return nil
    }

    func length(now: Date) -> TimeInterval {
        switch self {
        case .hour: 3600
        case .threeHours: 3 * 3600
        case .day: 86_400
        case .week: 7 * 86_400
        case .month: 30 * 86_400
        case .custom(let from, let to): max(0, (to ?? now).timeIntervalSince(from))
        }
    }

    /// Whether to count again, `waited` seconds after the last time. Something `changed`: soon, but
    /// a long period takes the server longer and moves less, so it waits up to a minute. Nothing
    /// did: when the period has moved on enough to see it, unless it lies in the past.
    public func isDue(waited: TimeInterval, changed: Bool, now: Date = Date()) -> Bool {
        let length = self.length(now: now)
        if changed { return waited >= min(60, max(2, length / 3600)) }
        if case .custom(_, .some) = self { return false }
        return waited >= min(1800, max(30, length / 180))
    }

    private static func text(_ date: Date) -> String { Dates.fractional.string(from: date) }
}

/// Counts per bucket of time, as `GET /api/agent-activity/graph` returns them. An action is one
/// entry of the feed.
public struct AgentActivityGraph: Decodable, Hashable, Sendable {
    public struct Line: Decodable, Hashable, Sendable {
        /// The profile of a person's own agent. Nil for an installed agent, which is `actorId` itself.
        public var agentId: String?
        public var actorId: String?
        public var total: Int
        /// One per bucket. Nil where the server didn't get to count.
        public var counts: [Int?]
        /// As `AgentActivityEntry.who`.
        public var who: String { agentId ?? actorId ?? "" }

        enum CodingKeys: String, CodingKey {
            case total, counts
            case agentId = "agent_id"
            case actorId = "actor_id"
        }
    }

    /// All agents without a line of their own, added up.
    public struct Others: Decodable, Hashable, Sendable {
        public var agents: Int
        public var total: Int
        public var counts: [Int?]
        public var title: String { agents == 1 ? "1 other agent" : "\(agents) other agents" }
    }

    public var from: Date
    public var to: Date
    public var stepMinutes: Int
    /// When each bucket begins, the last one ending at `to`. Never empty.
    public var starts: [Date]
    /// The period begins or ends inside a bucket, which then holds less than the others.
    public var cutFirst: Bool
    public var cutLast: Bool
    /// There was too much to count: only what happened since then is in.
    public var countedFrom: Date?
    public var total: Int
    /// The most active first.
    public var agents: [Line]
    public var others: Others?

    enum CodingKeys: String, CodingKey {
        case from, to, starts, total, agents, others
        case stepMinutes = "step_minutes"
        case cutFirst = "cut_first"
        case cutLast = "cut_last"
        case countedFrom = "counted_from"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        func date(_ text: String, _ key: CodingKeys) throws -> Date {
            guard let d = Dates.parse(text) else { throw DecodingError.dataCorruptedError(forKey: key, in: c, debugDescription: "not a time: \(text)") }
            return d
        }
        from = try date(c.decode(String.self, forKey: .from), .from)
        to = try date(c.decode(String.self, forKey: .to), .to)
        stepMinutes = try c.decode(Int.self, forKey: .stepMinutes)
        starts = try c.decode([String].self, forKey: .starts).map { try date($0, .starts) }
        cutFirst = try c.decode(Bool.self, forKey: .cutFirst)
        cutLast = try c.decode(Bool.self, forKey: .cutLast)
        countedFrom = try c.decodeIfPresent(String.self, forKey: .countedFrom).map { try date($0, .countedFrom) }
        total = try c.decode(Int.self, forKey: .total)
        agents = try c.decode([Line].self, forKey: .agents)
        others = try c.decodeIfPresent(Others.self, forKey: .others)
        guard !starts.isEmpty, (agents.map(\.counts) + (others.map { [$0.counts] } ?? [])).allSatisfy({ $0.count == starts.count }) else {
            throw DecodingError.dataCorruptedError(forKey: .starts, in: c, debugDescription: "counts and buckets don't match")
        }
    }

    // MARK: Drawing

    public func end(_ bucket: Int) -> Date { bucket + 1 < starts.count ? starts[bucket + 1] : to }
    /// Where a bucket's count is drawn: in the middle of its time.
    public func middle(_ bucket: Int) -> Date { starts[bucket].addingTimeInterval(end(bucket).timeIntervalSince(starts[bucket]) / 2) }

    /// The buckets that were counted.
    public var counted: ClosedRange<Int> {
        let last = starts.count - 1
        guard let countedFrom else { return 0...last }
        return (starts.lastIndex { $0 <= countedFrom } ?? 0)...last
    }

    /// Those that hold all of their time. A line leads to the others faded: that it drops at the
    /// end says only that the time isn't over.
    public var whole: ClosedRange<Int>? {
        let first = counted.lowerBound + (cutFirst || countedFrom != nil ? 1 : 0)
        let last = counted.upperBound - (cutLast ? 1 : 0)
        return first <= last ? first...last : nil
    }

    /// The bucket nearest to a time, among those counted.
    public func bucket(at date: Date) -> Int {
        min(max(starts.lastIndex { $0 <= date } ?? 0, counted.lowerBound), counted.upperBound)
    }

    /// The highest point any line reaches.
    public var highest: Int { (agents.flatMap(\.counts) + (others?.counts ?? [])).compactMap { $0 }.max() ?? 0 }

    /// Whole numbers for the vertical axis, from 0 to at or above `highest`: at most five.
    public static func ticks(_ highest: Int) -> [Int] {
        let highest = max(1, highest)
        var step = 1, size = 1
        while step * 4 < highest {
            // 1, 2, 5, 10, 20, 50…
            switch step / size {
            case 1: step = 2 * size
            case 2: step = 5 * size
            default: size *= 10; step = size
            }
        }
        return Array(stride(from: 0, through: (highest + step - 1) / step * step, by: step))
    }

    /// A label below the graph: where it stands and the time it names.
    public struct Mark: Hashable, Sendable {
        public var at: Date
        public var says: Date
        /// A day rather than a time of day.
        public var isDay: Bool
    }

    /// At most `most` marks: round times of day for short periods, days for long ones. A mark for
    /// a bucket of a day or more stands below that bucket's point.
    public func marks(most: Int, calendar: Calendar = .current) -> [Mark] {
        let minute = { (d: Date) in calendar.component(.hour, from: d) * 60 + calendar.component(.minute, from: d) }
        if to.timeIntervalSince(from) <= 36 * 3600 {
            let edges = starts.dropFirst(cutFirst ? 1 : 0)
            for every in [10, 15, 30, 60, 120, 180, 360, 720] where every >= stepMinutes {
                let hits = edges.filter { minute($0) % every == 0 }
                if hits.count <= most { return hits.map { Mark(at: $0, says: $0, isDay: false) } }
            }
            return []
        }
        // One per day, or per bucket when those are longer. Of a day that the period begins in
        // the middle of, the beginning isn't there.
        var days: [Int] = []
        for (i, start) in starts.enumerated() {
            if let last = days.last, calendar.isDate(starts[last], inSameDayAs: start) { continue }
            if stepMinutes >= 1440 || calendar.startOfDay(for: start) == start { days.append(i) }
        }
        let every = max(1, (days.count + most - 1) / max(1, most))
        // Counted from the end: the latest day always has one.
        return days.reversed().enumerated().filter { $0.offset % every == 0 }.map(\.element).reversed()
            .map { Mark(at: stepMinutes >= 1440 ? middle($0) : starts[$0], says: starts[$0], isDay: true) }
    }

    // MARK: Words

    /// "14:35 – 14:40", "Mon, Dec 28", and up to "now" when the period does.
    public func title(_ bucket: Int, upToNow: Bool, timeZone: TimeZone = .current, locale: Locale = .current) -> String {
        func say(_ date: Date, _ style: Date.FormatStyle) -> String {
            var style = style
            style.timeZone = timeZone
            style.locale = locale
            return date.formatted(style)
        }
        let time = Date.FormatStyle.dateTime.hour().minute(), day = Date.FormatStyle.dateTime.weekday(.abbreviated).month(.abbreviated).day()
        let (start, end) = (starts[bucket], self.end(bucket))
        let running = upToNow && cutLast && bucket == starts.count - 1
        if stepMinutes == 1440 { return say(start, day) + (running ? ", so far" : "") }
        if stepMinutes > 1440 { return "\(say(start, day)) – \(running ? "now" : say(end.addingTimeInterval(-1), day))" }
        let times = "\(say(start, time)) – \(running ? "now" : say(end, time))"
        return to.timeIntervalSince(from) > 86_400 / 2 ? "\(say(start, day)), \(times)" : times
    }

    /// What was done in a bucket, the most first, without those who did nothing.
    public func row(_ bucket: Int) -> (lines: [(line: Line, count: Int)], others: Int) {
        let lines = agents.compactMap { l in l.counts[bucket].flatMap { $0 > 0 ? (line: l, count: $0) : nil } }
        return (lines.enumerated().sorted { ($1.element.count, $0.offset) < ($0.element.count, $1.offset) }.map(\.element), others?.counts[bucket] ?? 0)
    }

    public static func actions(_ n: Int) -> String { n == 1 ? "1 action" : "\(n.formatted()) actions" }

    /// The graph in a sentence or three, for VoiceOver.
    public func summary(_ name: (Line) -> String) -> String {
        guard total > 0 else { return "No activity." }
        var who = agents.map { "\(name($0)) \($0.total)" }
        if let others { who.append("\(others.title) \(others.total)") }
        return "\(Self.actions(total)). \(who.joined(separator: ", "))."
    }

    /// One bucket for VoiceOver: its time and who did how much.
    public func spoken(_ bucket: Int, upToNow: Bool, timeZone: TimeZone = .current, locale: Locale = .current, _ name: (Line) -> String) -> String {
        let row = self.row(bucket)
        var who = row.lines.map { "\(name($0.line)) \($0.count)" }
        if let others, row.others > 0 { who.append("\(others.title) \(row.others)") }
        return "\(title(bucket, upToNow: upToNow, timeZone: timeZone, locale: locale)): \(who.isEmpty ? "no activity" : who.joined(separator: ", "))"
    }
}

/// An agent picks any colour for itself. As a thin line it still has to show on the page and be
/// told from the others.
public enum AgentLineColor {
    /// The agent's colour, darkened or lightened only as far as a line needs to stand out from `surface`.
    public static func shown(_ hex: String, on surface: UInt32) -> UInt32 {
        let own = UInt32(hex.trimmingCharacters(in: CharacterSet(charactersIn: "#")), radix: 16) ?? 0x6B6F76
        let toward: UInt32 = SharedLook.luminance(surface) > 0.18 ? 0x000000 : 0xFFFFFF
        for part in 0...20 {
            let mixed = mix(own, toward, Double(part) / 20)
            if SharedLook.contrast(mixed, surface) >= 3 { return mixed }
        }
        return toward
    }

    /// A number for each line, so that no two that look alike, in light or in dark, have the same
    /// one: 0 is drawn solid, the others each with dashes of their own.
    public static func dashes(light: [UInt32], dark: [UInt32]) -> [Int] {
        var out: [Int] = []
        for i in light.indices {
            let taken = Set(out.indices.filter { distance(light[$0], light[i]) < 0.1 || distance(dark[$0], dark[i]) < 0.1 }.map { out[$0] })
            out.append((0...i).first { !taken.contains($0) } ?? i)
        }
        return out
    }

    private static func channels(_ c: UInt32) -> [Double] { [16, 8, 0].map { Double((c >> UInt32($0)) & 0xFF) } }

    private static func mix(_ a: UInt32, _ b: UInt32, _ part: Double) -> UInt32 {
        zip(channels(a), channels(b)).reduce(0) { $0 << 8 | UInt32(($1.0 + ($1.1 - $1.0) * part).rounded()) }
    }

    /// How different two colours look (OKLab).
    static func distance(_ a: UInt32, _ b: UInt32) -> Double {
        let (x, y) = (lab(a), lab(b))
        return zip(x, y).reduce(0) { $0 + ($1.0 - $1.1) * ($1.0 - $1.1) }.squareRoot()
    }

    private static func lab(_ c: UInt32) -> [Double] {
        let rgb = channels(c).map { v -> Double in
            let v = v / 255
            return v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4)
        }
        let l = cbrt(0.4122214708 * rgb[0] + 0.5363325363 * rgb[1] + 0.0514459929 * rgb[2])
        let m = cbrt(0.2119034982 * rgb[0] + 0.6806995451 * rgb[1] + 0.1073969566 * rgb[2])
        let s = cbrt(0.0883024619 * rgb[0] + 0.2817188376 * rgb[1] + 0.6299787005 * rgb[2])
        return [
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        ]
    }
}

extension SyncEngine {
    /// How much agents did, all of them or one. Throws `AgentActivityUnsupported` when the server
    /// predates the graph.
    public func agentActivityGraph(_ period: AgentActivityPeriod, agent: String? = nil, timeZone: TimeZone = .current) async throws -> AgentActivityGraph {
        var parts = URLComponents()
        parts.queryItems = period.query + [URLQueryItem(name: "time_zone", value: timeZone.identifier)] + (agent.map { [URLQueryItem(name: "agent", value: $0)] } ?? [])
        // URLComponents leaves "+" as it is, which a server reads as a space.
        let query = (parts.percentEncodedQuery ?? "").replacingOccurrences(of: "+", with: "%2B")
        guard let req = request("/api/agent-activity/graph?\(query)") else { throw SyncError.badResponse(0) }
        do {
            return try JSONDecoder().decode(AgentActivityGraph.self, from: try await send(req))
        } catch SyncError.badResponse(404) {
            throw AgentActivityUnsupported()
        }
    }
}
