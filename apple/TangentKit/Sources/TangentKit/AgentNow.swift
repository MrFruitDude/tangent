import Foundation

/// What an agent is doing right now, as `GET /api/agents/{id}/now` returns it
/// (server/src/agent_live.rs). The server keeps the steps in memory only, so the app doesn't
/// save them either.
public struct AgentNow: Decodable, Hashable, Sendable {
    public enum State: String, Decodable, Sendable {
        case working, waiting, idle
        public init(from decoder: Decoder) throws { self = State(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .idle }
    }

    /// A thought or a step, the oldest first.
    public struct Step: Decodable, Hashable, Sendable, Identifiable {
        /// "thought", "edit", "run", "read", "search", "message" or "other".
        public var kind: String
        public var text: String
        public var at: String
        public var id: String { "\(at)|\(kind)|\(text)" }
        public var date: Date { Dates.parse(at) ?? .distantPast }

        /// The symbol in front of it.
        public var glyph: String {
            switch kind {
            case "thought": "sparkle"
            case "edit": "square-pen"
            case "run": "play"
            case "read": "file-text"
            case "search": "search"
            case "message": "message-square"
            default: "circle-dot"
            }
        }
    }

    /// Asks for the next change after this one.
    public var version: Int
    public var state: State
    /// It said that it is done, or was put away. Nil from servers before the board of agents.
    public var closed: Bool?
    /// What it said it works on, or what it needs.
    public var text: String?
    public var issueId: String?
    public var branch: String?
    public var steps: [Step]
    private var since: String?
    private var seenAt: String?

    enum CodingKeys: String, CodingKey {
        case version, state, closed, text, branch, steps, since
        case issueId = "issue_id"
        case seenAt = "seen_at"
    }

    /// Nothing was ever heard from it: there is nothing to show.
    public var isBlank: Bool { state == .idle && text == nil && seenAt == nil }

    /// "Waiting for you" to the person it works for, "Waiting for Sam" to the others.
    public func title(owner: String?, mine: Bool) -> String {
        switch state {
        case .working: "Working"
        case .waiting: "Waiting for \(mine ? "you" : owner ?? "an answer")"
        case .idle: closed == true ? "Done" : "Away"
        }
    }

    /// The line in the middle: what it is on, or what it was on last.
    public var headline: String? {
        guard let text else { return state == .working ? "It hasn't said what it is working on" : nil }
        return state == .idle ? "Last worked on: \(text)" : text
    }

    /// "for 14 min", or when it was last heard from. Nil when that isn't known.
    public func time(_ now: Date) -> String? {
        if state == .idle { return Dates.parse(seenAt).map { "last seen \(Self.ago($0, now))" } }
        guard text != nil, let since = Dates.parse(since) else { return nil }
        return now.timeIntervalSince(since) < 60 ? "just started" : "for \(Self.span(since, now))"
    }

    /// The last few steps, newest last. The same one twice is shown once.
    public func latest(_ count: Int) -> [Step] {
        var seen: Set<String> = []
        return Array(steps.filter { seen.insert($0.id).inserted }.suffix(count))
    }

    /// "now", "20 s ago", "3 min ago".
    public static func ago(_ date: Date, _ now: Date) -> String {
        let s = now.timeIntervalSince(date)
        return s < 10 ? "now" : s < 60 ? "\(Int(s / 10) * 10) s ago" : "\(span(date, now)) ago"
    }

    static func span(_ from: Date, _ to: Date) -> String {
        let minutes = max(1, Int(to.timeIntervalSince(from) / 60))
        if minutes < 60 { return "\(minutes) min" }
        if minutes < 48 * 60 { return "\(minutes / 60) h" }
        return "\(minutes / (24 * 60)) days"
    }
}

/// The server has no such page: it predates it, or this is an installed agent.
public struct AgentNowUnavailable: Error {}

extension SyncEngine {
    /// What `agent` is doing. With `after`, the answer comes when something newer than that
    /// version is there, or after about 25 seconds.
    public func agentNow(_ agent: String, after: Int? = nil) async throws -> AgentNow {
        guard let id = agent.addingPercentEncoding(withAllowedCharacters: .alphanumerics.union(CharacterSet(charactersIn: "-_"))),
              var req = request("/api/agents/\(id)/now\(after.map { "?after=\($0)" } ?? "")") else { throw SyncError.badResponse(0) }
        req.timeoutInterval = 45
        do {
            return try JSONDecoder().decode(AgentNow.self, from: try await send(req))
        } catch SyncError.badResponse(404) {
            throw AgentNowUnavailable()
        }
    }
}
