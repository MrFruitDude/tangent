import Foundation

// The board of everyone's agents, as `GET /api/agent-board` returns it (server/src/agent_board.rs):
// who works, who waits for someone, who is idle and what is closed.
//
// The states follow T3 Code's threads and the lanes of Kiro Crew's board; see the server's file.

/// One agent and one piece of work.
public struct AgentCard: Decodable, Hashable, Sendable, Identifiable {
    public enum State: String, Decodable, CaseIterable, Sendable {
        case working, waiting, idle, closed
        public init(from decoder: Decoder) throws { self = State(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .idle }

        public var title: String {
            switch self {
            case .working: "Working"
            case .waiting: "Waiting"
            case .idle: "Idle"
            case .closed: "Closed"
            }
        }

        /// What an empty column says.
        public var nothing: String {
            switch self {
            case .working: "No agent is working right now"
            case .waiting: "No agent is waiting for anyone"
            case .idle: "No idle agents today"
            case .closed: "Nothing closed today"
            }
        }
    }

    public struct Issue: Decodable, Hashable, Sendable {
        public var id: String
        public var identifier: String
        public var title: String
        public var teamId: String?
    }

    public struct Project: Decodable, Hashable, Sendable {
        public var id: String
        public var name: String
    }

    public struct Need: Decodable, Hashable, Sendable {
        /// Who has to do it.
        public var person: String?
        /// "question", "review", "agent_stalled", "not_started" or "failed".
        public var reason: String
    }

    public var id: String
    public var state: State
    /// The profile of a person's own agent. Nil for an installed one, which is `actorId` itself.
    public var agentId: String?
    public var actorId: String?
    /// Who gave the agent this task.
    public var startedBy: String?
    /// What it says it does, asks or did.
    public var line: String?
    /// What it did last, when it never said what it does.
    public var did: AgentActivityEntry?
    public var issue: Issue?
    public var project: Project?
    public var teamIds: [String]?
    public var need: Need?
    /// It waits for another agent.
    public var teammate: Bool?
    /// The task to open, when it is mine.
    public var task: String?
    public var session: String?
    /// A session the agent didn't react to yet.
    public var unanswered: Bool?
    public var pullRequest: String?
    private var since: String?
    private var seenAt: String?

    enum CodingKeys: String, CodingKey {
        case id, state, line, did, issue, project, need, teammate, task, session, unanswered, since
        case agentId = "agent_id"
        case actorId = "actor_id"
        case startedBy = "started_by"
        case teamIds = "team_ids"
        case pullRequest = "pull_request"
        case seenAt = "seen_at"
    }

    /// What the agent is asked for by (`AgentActivityEntry.who`).
    public var who: String { agentId ?? actorId ?? "" }
    public func needs(_ me: String?) -> Bool { me != nil && need?.person == me }

    /// "14 min": how long it has been like this, or when it was last heard from.
    public func time(_ now: Date) -> String? {
        let (since, seen) = (Dates.parse(since), Dates.parse(seenAt))
        switch state {
        case .working, .waiting: return since.map { now.timeIntervalSince($0) < 60 ? "just now" : AgentNow.span($0, now) }
        case .idle, .closed: return (state == .closed ? since ?? seen : seen).map { AgentNow.ago($0, now) }
        }
    }

    /// The same in a sentence, for the tooltip and VoiceOver.
    public func timeSentence(_ now: Date) -> String? {
        guard let time = time(now) else { return nil }
        switch state {
        case .working: return time == "just now" ? "Started just now" : "Working for \(time)"
        case .waiting: return time == "just now" ? "Waiting since just now" : "Waiting for \(time)"
        case .idle: return "Last heard from \(time)"
        case .closed: return "Closed \(time)"
        }
    }
}

public struct AgentBoard: Decodable, Hashable, Sendable {
    public struct Column: Decodable, Hashable, Sendable {
        public var state: AgentCard.State
        /// All there are. `cards` can hold fewer of the idle and the closed.
        public var count: Int
        public var cards: [AgentCard]
        public var more: Int { max(0, count - cards.count) }
    }

    public var columns: [Column]
    /// Seconds after which time alone may have changed something.
    public var recheckIn: Int?
    /// How far back it goes, when no period was asked for.
    public var days: Int?

    enum CodingKeys: String, CodingKey {
        case columns, days
        case recheckIn = "recheck_in"
    }

    /// Before the first answer: the columns, with nothing in them.
    public static let blank = AgentBoard(columns: [])

    public func column(_ state: AgentCard.State) -> Column { columns.first { $0.state == state } ?? Column(state: state, count: 0, cards: []) }
    public var cards: [AgentCard] { columns.flatMap(\.cards) }
    public var isEmpty: Bool { columns.allSatisfy { $0.count == 0 } }
}

public enum AgentBoardGrouping: String, CaseIterable, Sendable, Identifiable {
    case status, agent, team, project
    public var id: String { rawValue }
    public var title: String {
        switch self {
        case .status: "Status"
        case .agent: "Agent"
        case .team: "Team"
        case .project: "Project"
        }
    }
}

/// A column as it is shown.
public struct AgentLane: Identifiable, Hashable, Sendable {
    public var id: String
    public var title: String
    public var icon: AgentFilterOption.Icon?
    public var cards: [AgentCard]
    /// All there are, also those not shown.
    public var count: Int
    public var state: AgentCard.State?
}

extension Workspace {
    /// The board in columns. By status there are always the same four; otherwise one for each agent,
    /// team or project with cards, those with someone at work first.
    public func lanes(_ board: AgentBoard, by grouping: AgentBoardGrouping) -> [AgentLane] {
        if grouping == .status {
            return AgentCard.State.allCases.map { s in
                let c = board.column(s)
                return AgentLane(id: s.rawValue, title: s.title, icon: .state(s), cards: c.cards, count: c.count, state: s)
            }
        }
        var order: [String] = [], lanes: [String: AgentLane] = [:]
        // What waits comes first in each, then who works.
        let urgent: [AgentCard.State] = [.waiting, .working, .idle, .closed]
        for card in urgent.flatMap({ board.column($0).cards }) {
            let (id, title, icon) = place(card, grouping)
            if lanes[id] == nil { order.append(id) }
            lanes[id, default: AgentLane(id: id, title: title, icon: icon, cards: [], count: 0)].cards.append(card)
            lanes[id]?.count += 1
        }
        func rank(_ l: AgentLane) -> Int { l.id.isEmpty ? 2 : l.cards.contains { $0.state == .waiting || $0.state == .working } ? 0 : 1 }
        return order.compactMap { lanes[$0] }.sorted { a, b in
            let (x, y) = (rank(a), rank(b))
            return x == y ? a.title.localizedStandardCompare(b.title) == .orderedAscending : x < y
        }
    }

    private func place(_ card: AgentCard, _ grouping: AgentBoardGrouping) -> (String, String, AgentFilterOption.Icon?) {
        switch grouping {
        case .status: return (card.state.rawValue, card.state.title, .state(card.state))
        case .agent: return (card.who, agent(card.who)?.name ?? "An agent", .agent(card.who))
        case .project: return card.project.map { ($0.id, $0.name, .project($0.id)) } ?? ("", "No project", nil)
        case .team:
            // Without an issue, the first of the teams the agent is in.
            let team = card.teamIds?.lazy.compactMap { self.teams[$0] }.first ?? card.agentId.flatMap { self.teams(ofAgent: $0).first?.team }
            return team.map { ($0.id, $0.name, .team($0.id)) } ?? ("", "No team", nil)
        }
    }

    /// What the agent does, asks or did, in one line.
    public func headline(_ card: AgentCard) -> String {
        if let line = card.line { return line }
        if let did = card.did, let step = steps(did).last {
            return did.excerpt.map { $0.isEmpty ? step : "\(step): \($0)" } ?? step
        }
        if card.unanswered == true { return "Hasn’t answered yet" }
        if card.need?.reason == "not_started" { return "Hasn’t started. Its computer may be off" }
        switch card.state {
        case .working: return card.agentId == nil ? "Working on the issue" : "Hasn’t said what it is working on"
        case .waiting: return card.issue == nil ? "Waiting" : "Waiting on the issue"
        case .idle: return card.task != nil || card.startedBy != nil ? "Hasn’t started yet" : "Hasn’t said what it is working on"
        case .closed: return "Finished"
        }
    }

    /// What a waiting card waits for: "Needs your answer", "Waiting for Sam’s review". Nil when
    /// it waits for nobody.
    public func waitsFor(_ card: AgentCard) -> String? {
        guard card.state == .waiting else { return nil }
        guard let need = card.need else { return card.teammate == true ? "Waiting for another agent" : nil }
        let mine = card.needs(meId)
        let person = need.person.flatMap { users[$0]?.name } ?? "someone"
        switch need.reason {
        case "review": return mine ? "Ready for your review" : "Waiting for \(person)’s review"
        case "agent_stalled": return mine ? "Stopped. Needs you" : "Stopped. Waiting for \(person)"
        case "not_started": return mine ? "Not started. Needs you" : "Not started. Waiting for \(person)"
        case "failed": return mine ? "Failed. Needs you" : "Failed. Waiting for \(person)"
        default: return mine ? "Needs your answer" : "Waiting for \(person)’s answer"
        }
    }
}

/// When an agent was last active, and what it is doing.
public struct AgentSeen: Decodable, Hashable, Sendable, Identifiable {
    public var who: String
    public var state: AgentCard.State
    private var seenAt: String
    public var id: String { who }
    public var date: Date { Dates.parse(seenAt) ?? .distantPast }

    enum CodingKeys: String, CodingKey {
        case who, state
        case seenAt = "seen_at"
    }
}

/// What each agent at work thinks or does right now, by `AgentIdentity.id`. The computers send this
/// only while someone has the board open, and nobody saves it (server/src/agent_live.rs).
public struct AgentLines: Decodable, Hashable, Sendable {
    /// Asks for the next change after this one.
    public var version: Int
    public var lines: [String: AgentNow.Step]

    enum CodingKeys: String, CodingKey { case version, lines }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        version = try c.decode(Int.self, forKey: .version)
        // One this app can't read doesn't cost the others.
        lines = try c.decode([String: Line].self, forKey: .lines).compactMapValues(\.step)
    }

    private struct Line: Decodable {
        var step: AgentNow.Step?
        init(from decoder: Decoder) throws { step = try? AgentNow.Step(from: decoder) }
    }
}

/// The server predates the board.
public struct AgentBoardUnsupported: Error {}

extension SyncEngine {
    /// `idle` and `closed`: how many of these to show. Nil: those of the last day.
    public func agentBoard(_ filter: AgentFilter, idle: Int? = nil, closed: Int? = nil) async throws -> AgentBoard {
        let more = [idle.map { URLQueryItem(name: "idle", value: String($0)) }, closed.map { URLQueryItem(name: "closed", value: String($0)) }].compactMap { $0 }
        return try await board("/api/agent-board" + (workspace.query(filter) + more).asQuery)
    }

    /// What the agents at work are thinking or doing. With `after`, the answer comes when something
    /// newer than that version is there, or after about 25 seconds.
    public func agentLines(after: Int? = nil) async throws -> AgentLines {
        try await board("/api/agent-board/now" + (after.map { "?after=\($0)" } ?? ""), wait: 45)
    }

    /// The agents by when they were last active, latest first: up to 200.
    public func agentsSeen() async throws -> [AgentSeen] {
        struct List: Decodable { var agents: [AgentSeen] }
        return try await (board("/api/agent-board/agents") as List).agents
    }

    /// Puts one of my own agents away, as if it had said that it is done.
    public func closeAgent(_ agent: String) async throws {
        guard let req = request("/api/agents/\(agent)/close", method: "POST", body: Data("{}".utf8)) else { throw SyncError.badResponse(0) }
        _ = try await send(req)
    }

    private func board<T: Decodable>(_ path: String, wait: TimeInterval? = nil) async throws -> T {
        guard var req = request(path) else { throw SyncError.badResponse(0) }
        if let wait { req.timeoutInterval = wait }
        do {
            return try JSONDecoder().decode(T.self, from: try await send(req))
        } catch SyncError.badResponse(404) {
            throw AgentBoardUnsupported()
        }
    }
}
