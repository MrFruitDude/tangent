import Foundation

/// One thing an agent did, as `GET /api/agent-activity` returns it (server/src/agent_activity.rs).
public struct AgentActivityEntry: Decodable, Hashable, Sendable, Identifiable {
    /// What it was done to: an issue, page, project or initiative.
    public struct Target: Decodable, Hashable, Sendable {
        /// "issues", "documents", "projects" or "initiatives".
        public var entity: String
        public var id: String
        public var title: String?
        /// "TNG-12", for issues.
        public var identifier: String?
        public var teamId: String?
        /// The project or initiative update it is about.
        public var updateId: String?

        enum CodingKeys: String, CodingKey {
            case entity, id, title, identifier
            case teamId = "team_id"
            case updateId = "update_id"
        }
    }

    /// A changed field. Long text comes without `from` and `to`.
    public struct Change: Decodable, Hashable, Sendable {
        public var field: String
        public var from: JSON?
        public var to: JSON?
    }

    public var seq: Int
    public var at: String
    public var actorId: String?
    /// The profile of a person's own agent. Nil for an installed agent, which is `actorId` itself.
    public var agentId: String?
    /// "created" or "changed".
    public var kind: String
    /// The kind of record written: "comments" for a comment on an issue.
    public var entity: String
    public var target: Target
    public var changes: [Change]?
    public var excerpt: String?
    public var health: String?
    public var reply: Bool?

    public var id: Int { seq }
    public var date: Date { Dates.parse(at) ?? .distantPast }
    /// What the agent is asked for by: `?agent=`.
    public var who: String { agentId ?? actorId ?? "" }

    enum CodingKeys: String, CodingKey {
        case seq, at, kind, entity, target, changes, excerpt, health, reply
        case actorId = "actor_id"
        case agentId = "agent_id"
    }
}

public struct AgentActivityPage: Decodable, Sendable {
    public var entries: [AgentActivityEntry]
    /// Asks for the page after this one. Nil at the end.
    public var next: Int?
}

/// The server predates the feed.
public struct AgentActivityUnsupported: Error {}

extension SyncEngine {
    /// What agents did, newest first. Throws `AgentActivityUnsupported` when the server predates the feed.
    public func agentActivity(before: Int? = nil, agent: String? = nil) async throws -> AgentActivityPage {
        var parts = URLComponents()
        parts.queryItems = [before.map { URLQueryItem(name: "before", value: String($0)) }, agent.map { URLQueryItem(name: "agent", value: $0) }].compactMap { $0 }
        let query = parts.percentEncodedQuery.flatMap { $0.isEmpty ? nil : "?\($0)" } ?? ""
        guard let req = request("/api/agent-activity\(query)") else { throw SyncError.badResponse(0) }
        do {
            return try JSONDecoder().decode(AgentActivityPage.self, from: try await send(req))
        } catch SyncError.badResponse(404) {
            throw AgentActivityUnsupported()
        }
    }
}

/// What one agent did to one thing in one go.
public struct AgentActivityGroup: Hashable, Sendable, Identifiable {
    /// Newest first, never empty.
    public var entries: [AgentActivityEntry]
    public var newest: AgentActivityEntry { entries[0] }
    /// The oldest entry: a group that grows at the top stays the same row.
    public var id: Int { entries[entries.count - 1].seq }
}

public enum AgentActivityFeed {
    /// Steps on the same thing further apart than this are separate rows.
    static let pause: TimeInterval = 30 * 60

    /// Runs of steps by one agent on one thing, newest first.
    public static func groups(_ entries: [AgentActivityEntry]) -> [AgentActivityGroup] {
        var out: [AgentActivityGroup] = []
        for e in entries {
            if let last = out.last?.entries.last, last.who == e.who, last.target.entity == e.target.entity, last.target.id == e.target.id,
               last.date.timeIntervalSince(e.date) < pause {
                out[out.count - 1].entries.append(e)
            } else {
                out.append(AgentActivityGroup(entries: [e]))
            }
        }
        return out
    }

    /// The first page read again, put over what was loaded. When more happened since than one
    /// page holds this is nil and the page replaces the list: a gap would read as nothing having
    /// happened.
    public static func refreshed(_ old: [AgentActivityEntry], with page: AgentActivityPage) -> [AgentActivityEntry]? {
        guard let newest = old.first?.seq, let oldest = page.entries.last?.seq, oldest <= newest else { return nil }
        return page.entries + old.filter { $0.seq < oldest }
    }

    /// The agents in `entries`, latest first, with when each last did something.
    public static func agents(_ entries: [AgentActivityEntry]) -> [AgentActivityEntry] {
        var seen: Set<String> = []
        return entries.filter { seen.insert($0.who).inserted }
    }

    /// `agents` with the one whose page this is, also when it did nothing lately: `its` latest entry then stands for it.
    public static func agents(_ agents: [AgentActivityEntry], showing who: String?, its entry: AgentActivityEntry?) -> [AgentActivityEntry] {
        guard let who, let entry, entry.who == who, !agents.contains(where: { $0.who == who }) else { return agents }
        return [entry] + agents
    }
}

extension Workspace {
    /// A group's steps as lines, oldest first: "Created the issue", "Set priority to High".
    /// The same step again right after is said once.
    public func steps(_ group: AgentActivityGroup) -> [(id: String, text: String, excerpt: String?)] {
        var out: [(id: String, text: String, excerpt: String?)] = []
        for e in group.entries.reversed() {
            for (i, text) in steps(e).enumerated() {
                if let last = out.last, last.text == text, last.excerpt == e.excerpt { continue }
                out.append(("\(e.seq)-\(i)", text, e.excerpt))
            }
        }
        return out
    }

    func steps(_ e: AgentActivityEntry) -> [String] {
        let update = e.target.updateId == nil ? "" : " on an update"
        if e.kind == "created" {
            let health = e.health.flatMap(ProjectHealth.init(rawValue:)).map { ": \($0.title)" } ?? ""
            switch e.entity {
            case "issues": return ["Created the issue"]
            case "comments": return [(e.reply == true ? "Replied" : "Commented") + update]
            case "documents": return ["Created the page"]
            case "projects": return ["Created the project"]
            case "initiatives": return ["Created the initiative"]
            case "teams": return ["Created the team"]
            case "agent_teams": return ["Joined the team"]
            default: return ["Posted an update\(health)"]
            }
        }
        return (e.changes ?? []).compactMap { c in step(c, e).map { $0.prefix(1).uppercased() + $0.dropFirst() } }
    }

    private func step(_ c: AgentActivityEntry.Change, _ e: AgentActivityEntry) -> String? {
        let set = c.to.map { !$0.isNull } ?? false
        switch (e.entity, c.field) {
        case (_, "archived_at"): return set ? "archived it" : "took it out of the archive"
        case (_, "trashed_at"): return set ? "deleted it" : "restored it"
        case ("comments", "resolved_at"): return set ? "resolved a comment thread" : "reopened a comment thread"
        case ("comments", _): return "edited a comment"
        case ("documents", "title"): return c.to?.string.map { "renamed the page to “\($0)”" }
        case ("documents", _): return "edited the page"
        case ("project_updates", _), ("initiative_updates", _): return "edited an update"
        case (_, "description"): return "updated the description"
        case ("teams", "name"): return c.to?.string.map { "renamed the team to “\($0)”" }
        case ("teams", "key"): return c.to?.string.map { "set the identifier to \($0)" }
        case ("teams", "icon"): return "changed the icon"
        case ("teams", "color"): return "changed the color"
        case ("agent_teams", _): return c.to?.string.map { "now does this here: \($0)" }
        case ("issues", "due_date"): return c.to?.string.map { "set the due date to \($0)" } ?? "removed the due date"
        case ("issues", _):
            return describe(HistoryEntry(kind: "changed", at: e.at, actorId: e.actorId, agentId: e.who, field: c.field, from: c.from, to: c.to), team: e.target.teamId)
        case ("projects", _):
            return describe(ProjectActivity(kind: "changed", at: e.at, actorId: e.actorId, agentId: e.agentId, field: c.field, from: c.from, to: c.to))
        case ("initiatives", _):
            return describe(InitiativeActivity(kind: "changed", at: e.at, actorId: e.actorId, agentId: e.agentId, field: c.field, from: c.from, to: c.to))
        default: return nil
        }
    }
}
