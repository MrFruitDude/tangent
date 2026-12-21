import Foundation

// Sharing an update (PROJ-54) and the latest-update filter's custom value (PROJ-58).
//
// An update, project or initiative, is shared as a link that opens it on its Updates tab or as
// Markdown to paste elsewhere. Both go through a `TextPasteboard`, so automated runs and tests
// record what was copied and never reach the system clipboard.

/// A project update or an initiative update.
public enum UpdateRef: Hashable, Sendable {
    case project(String)
    case initiative(String)

    public var id: String {
        switch self { case .project(let id), .initiative(let id): id }
    }

    /// The reactions and comments target of the update.
    public var reactionTarget: ReactionTarget {
        switch self {
        case .project(let id): .projectUpdate(id)
        case .initiative(let id): .initiativeUpdate(id)
        }
    }
}

extension Workspace {
    public static let initiativeUpdateLinkPrefix = "tangent://initiative-update/"

    /// The update's link (`tangent://project-update/<id>` or `tangent://initiative-update/<id>`).
    public func shareLink(_ ref: UpdateRef) -> String {
        switch ref {
        case .project(let id): updateLink(id)
        case .initiative(let id): Self.initiativeUpdateLinkPrefix + id
        }
    }

    /// The update as Markdown: its project or initiative and health, author and day, the body,
    /// what changed since the update before, and a link back.
    public func shareMarkdown(_ ref: UpdateRef) -> String? {
        switch ref {
        case .project(let id): return updateMarkdown(id)
        case .initiative(let id):
            guard let u = initiativeUpdates[id] else { return nil }
            let name = initiatives[u.initiativeId]?.name ?? "Initiative"
            let who = u.userId.flatMap { users[$0]?.name } ?? "Someone"
            let day = String(Dates.fractional.string(from: u.createdAt).prefix(10))
            var out = "## \(name): \(u.health.title)\n\n_\(who), \(day)_\n"
            let body = u.body.trimmingCharacters(in: .whitespacesAndNewlines)
            if !body.isEmpty { out += "\n" + body + "\n" }
            if !u.changes.isEmpty {
                out += "\n**Since the last update**\n\n" + u.changes.map { "- " + describe($0) }.joined(separator: "\n") + "\n"
            }
            out += "\n[Open in Tangent](\(shareLink(ref)))\n"
            return out
        }
    }

    /// "Copy link": the update's link on `pasteboard`; `nil` (and nothing copied) when the
    /// update is gone.
    @discardableResult
    public func copyUpdateLink(_ ref: UpdateRef, to pasteboard: TextPasteboard) -> String? {
        guard exists(ref) else { return nil }
        let link = shareLink(ref)
        pasteboard.setString(link)
        return link
    }

    /// "Copy as Markdown": the update's Markdown on `pasteboard`.
    @discardableResult
    public func copyUpdateMarkdown(_ ref: UpdateRef, to pasteboard: TextPasteboard) -> String? {
        guard let md = shareMarkdown(ref) else { return nil }
        pasteboard.setString(md)
        return md
    }

    /// The update a copied link names, when it is still there and I can see it.
    public func updateRef(link url: URL) -> UpdateRef? {
        guard url.scheme == "tangent", let id = url.pathComponents.dropFirst().first, !id.isEmpty else { return nil }
        let ref: UpdateRef
        switch url.host {
        case "project-update": ref = .project(id)
        case "initiative-update": ref = .initiative(id)
        default: return nil
        }
        return exists(ref) ? ref : nil
    }

    private func exists(_ ref: UpdateRef) -> Bool {
        switch ref {
        case .project(let id): projectUpdates[id] != nil
        case .initiative(let id): initiativeUpdates[id] != nil
        }
    }
}

// MARK: - Latest-update filter: any span or day

extension LatestUpdateFilter {
    /// The filter's kind: the operator a latest-update chip shows ("Latest update · in the last · 7 days").
    public enum Mode: String, CaseIterable, Hashable, Sendable {
        case within, notWithin, since, before, never

        public var title: String {
            switch self {
            case .within: "in the last"
            case .notWithin: "not in the last"
            case .since: "on or after"
            case .before: "before"
            case .never: "none yet"
            }
        }

        public var isRelative: Bool { self == .within || self == .notWithin }
        public var isAbsolute: Bool { self == .since || self == .before }
    }

    public var mode: Mode {
        switch self {
        case .within: .within
        case .notWithin: .notWithin
        case .since: .since
        case .before: .before
        case .never: .never
        }
    }

    /// The span of a relative filter.
    public var days: Int? {
        switch self {
        case .within(let d), .notWithin(let d): d
        default: nil
        }
    }

    /// The calendar day (`YYYY-MM-DD`, UTC) of an absolute filter.
    public var day: String? {
        switch self {
        case .since(let d), .before(let d): d
        default: nil
        }
    }

    /// Spans the custom editor offers, in days.
    public static let spans = [1, 3, 7, 14, 30, 60, 90, 180, 365]

    /// The span in `spans` nearest to `days` (the shorter one on a tie).
    public static func nearestSpan(_ days: Int) -> Int {
        spans.min { abs($0 - days) < abs($1 - days) || (abs($0 - days) == abs($1 - days) && $0 < $1) } ?? max(1, days)
    }

    /// The filter as a saved project view keeps it (`ProjectViewDisplay.latestUpdate`):
    /// `within:7`, `notWithin:14`, `since:2026-01-01`, `before:2026-01-01` or `never`.
    public var token: String {
        switch self {
        case .within(let d): "within:\(d)"
        case .notWithin(let d): "notWithin:\(d)"
        case .since(let s): "since:\(s)"
        case .before(let s): "before:\(s)"
        case .never: "never"
        }
    }

    /// Reads a saved `token`; nil for anything else.
    public init?(token: String) {
        let parts = token.split(separator: ":", maxSplits: 1).map(String.init)
        switch (parts.first, parts.count > 1 ? parts[1] : nil) {
        case ("never", nil): self = .never
        case ("within", let v?): guard let d = Int(v), d > 0 else { return nil }; self = .within(days: d)
        case ("notWithin", let v?): guard let d = Int(v), d > 0 else { return nil }; self = .notWithin(days: d)
        case ("since", let v?): guard Self.date(of: v) != nil else { return nil }; self = .since(v)
        case ("before", let v?): guard Self.date(of: v) != nil else { return nil }; self = .before(v)
        default: return nil
        }
    }

    /// The same filter in another mode. A span carries over between relative modes; a span
    /// becomes the day that many days back, and a day the span from it to `now`, snapped to the
    /// nearest of `spans` so the span menu has a checked item.
    public func with(mode new: Mode, now: Date = Date()) -> LatestUpdateFilter {
        let today = Self.date(of: Self.day(of: now)) ?? now
        let span: Int = days ?? day.flatMap { d in
            Self.date(of: d).map { Self.nearestSpan(Int((today.timeIntervalSince($0) / 86_400).rounded())) }
        } ?? 14
        let start: String = day ?? Self.day(of: now.addingTimeInterval(-Double(span) * 86_400))
        switch new {
        case .within: return .within(days: span)
        case .notWithin: return .notWithin(days: span)
        case .since: return .since(start)
        case .before: return .before(start)
        case .never: return .never
        }
    }

    /// A relative filter with another span (other filters stay as they are).
    public func with(days d: Int) -> LatestUpdateFilter {
        switch self {
        case .within: .within(days: max(1, d))
        case .notWithin: .notWithin(days: max(1, d))
        default: self
        }
    }

    /// An absolute filter with another day (other filters stay as they are).
    public func with(day d: String) -> LatestUpdateFilter {
        switch self {
        case .since: .since(d)
        case .before: .before(d)
        default: self
        }
    }

    /// The value part of the chip: "7 days", "Dec 2, 2025".
    public var valueTitle: String {
        if let d = days { return d == 1 ? "1 day" : "\(d) days" }
        if let s = day, let date = Self.date(of: s) { return Self.display.string(from: date) }
        return ""
    }

    private static let utc = TimeZone(identifier: "UTC")!

    private static let dayFormat: DateFormatter = {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX"); f.timeZone = utc; f.dateFormat = "yyyy-MM-dd"
        return f
    }()

    private static let display: DateFormatter = {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX"); f.timeZone = utc; f.dateFormat = "MMM d, yyyy"
        return f
    }()

    /// Midnight UTC of `YYYY-MM-DD`, for a date picker that works in UTC.
    public static func date(of day: String) -> Date? { dayFormat.date(from: day) }

    /// The UTC calendar day of `date`.
    public static func day(of date: Date) -> String { dayFormat.string(from: date) }
}
