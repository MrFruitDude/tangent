import Foundation

// What a project and an initiative share on their pages: the people and agents on it, the
// instructions its agents get (AGENTS.md) with their versions, and the rows of a page's picker.
// Server: `server/src/agent_instructions.rs`.

/// A project or an initiative.
public enum ProjectPlace: Hashable, Sendable {
    case project(String), initiative(String)

    public var id: String { switch self { case .project(let id), .initiative(let id): id } }
    /// "project", "initiative": in plain sentences.
    public var noun: String { if case .project = self { "project" } else { "initiative" } }
    fileprivate var path: String { if case .project(let id) = self { "/api/projects/\(id)" } else { "/api/initiatives/\(id)" } }
}

/// The instructions agents get, as the server keeps them.
public enum AgentInstructions {
    public static let file = "AGENTS.md"
    /// The server refuses more (`agent_instructions::MAX_CHARS`, counted in Unicode scalars).
    public static let maxCharacters = 16_000

    public static func count(_ text: String) -> Int { text.unicodeScalars.count }
    /// "1,240 of 16,000 characters", once it is worth knowing; nil while there is plenty of room.
    public static func limitNote(_ text: String) -> String? {
        let n = count(text)
        guard n > maxCharacters * 3 / 4 else { return nil }
        let over = n - maxCharacters
        return over > 0 ? "\(over.formatted()) characters too long. Put the rest in a document and link it here."
            : "\(n.formatted()) of \(maxCharacters.formatted()) characters"
    }
}

/// One saved version (`GET /api/projects/{id}/instructions`), newest first.
public struct AgentInstructionsVersion: Decodable, Hashable, Sendable, Identifiable {
    public var id: Int
    public var body: String
    public var userId: String?
    public var agentId: String?
    public var createdAt: String
    public var date: Date { Dates.parse(createdAt) ?? .distantPast }

    enum CodingKeys: String, CodingKey {
        case id, body
        case userId = "user_id"
        case agentId = "agent_id"
        case createdAt = "created_at"
    }
}

/// Who is on a project or initiative: people and agents, never mixed.
public struct PlaceMembers: Hashable, Sendable {
    public var people: [User]
    public var agents: [Author]
    public var count: Int { people.count + agents.count }
    public var isEmpty: Bool { count == 0 }

    /// "2 people, 14 agents"
    public var summary: String {
        [people.isEmpty ? nil : people.count == 1 ? "1 person" : "\(people.count) people",
         agents.isEmpty ? nil : agents.count == 1 ? "1 agent" : "\(agents.count) agents"].compactMap { $0 }.joined(separator: ", ")
    }
}

extension Workspace {
    /// A place's own text; nil when this server is older than agent instructions.
    public func agentInstructions(_ place: ProjectPlace) -> String? {
        switch place {
        case .project(let id): projects[id]?.agentInstructions
        case .initiative(let id): initiatives[id]?.agentInstructions
        }
    }

    /// The initiatives whose instructions an agent in this place reads first, outermost first
    /// (the server's order), without the place itself.
    public func inheritedInstructions(_ place: ProjectPlace) -> [Initiative] {
        var out: [String] = []
        func visit(_ id: String, _ path: [String]) {
            guard path.count < 6, !path.contains(id), !out.contains(id), let i = initiatives[id], i.archivedAt == nil, i.deletedAt == nil else { return }
            for p in parentIds(of: id) { visit(p, path + [id]) }
            out.append(id)
        }
        switch place {
        case .project(let id): for i in initiatives(forProject: id) { visit(i.id, []) }
        case .initiative(let id): visit(id, []); out.removeAll { $0 == id }
        }
        return out.compactMap { initiatives[$0] }.filter { $0.agentInstructions?.isEmpty == false }
    }

    public func setAgentInstructions(_ place: ProjectPlace, _ text: String) {
        guard let now = agentInstructions(place), now != text, AgentInstructions.count(text) <= AgentInstructions.maxCharacters else { return }
        update(place, ["agent_instructions": .string(text)])
    }

    public func setSummary(_ place: ProjectPlace, _ text: String) {
        let one = String(text.split(whereSeparator: \.isNewline).joined(separator: " ").trimmingCharacters(in: .whitespaces).prefix(255))
        let now: String? = switch place { case .project(let id): projects[id]?.summary; case .initiative(let id): initiatives[id]?.summary }
        guard let now, now != one else { return }
        update(place, ["summary": .string(one)])
    }

    private func update(_ place: ProjectPlace, _ fields: Row) {
        switch place {
        case .project(let id): updateProject(id, fields)
        case .initiative(let id): updateInitiative(id, fields)
        }
    }

    // MARK: Members

    private func ids(_ place: ProjectPlace) -> (people: [String], agents: [String]?) {
        switch place {
        case .project(let id): (projects[id]?.memberIds ?? [], projects[id]?.agentIds)
        case .initiative(let id): (initiatives[id]?.memberIds ?? [], initiatives[id]?.agentIds)
        }
    }

    public func members(of place: ProjectPlace) -> PlaceMembers {
        let (people, agents) = ids(place)
        return PlaceMembers(people: people.compactMap { users[$0] }.sorted { $0.name < $1.name },
                            agents: (agents ?? []).compactMap { agent($0) }.sorted { $0.name < $1.name })
    }

    /// Whether this server keeps agents apart (and people on initiatives) at all.
    public func hasAgentMembers(_ place: ProjectPlace) -> Bool { ids(place).agents != nil }

    /// Agents to choose from: the ones already on it, then the ones that came last. Stand-ins of
    /// agents that never said who they are can't join.
    public func agentCandidates(for place: ProjectPlace) -> [Author] {
        let on = Set(ids(place).agents ?? [])
        let own = agentIdentities.values.filter { $0.introduced || on.contains($0.id) }.sorted { ($0.createdAt, $0.id) > ($1.createdAt, $1.id) }.map(\.id)
        let installed = users.values.filter { $0.isAgent && $0.active }.sorted { $0.name < $1.name }.map(\.id)
        let all = installed + own
        return (all.filter(on.contains) + all.filter { !on.contains($0) }).compactMap { agent($0) }
    }

    public func toggleMember(_ place: ProjectPlace, person id: String) {
        // An initiative's people came with its agents: without those its list isn't known, and
        // writing one would replace it.
        if case .initiative = place, !hasAgentMembers(place) { return }
        update(place, ["member_ids": .array(toggled(ids(place).people, id).map(JSON.string))])
    }

    public func toggleMember(_ place: ProjectPlace, agent id: String) {
        guard let now = ids(place).agents else { return }
        update(place, ["agent_ids": .array(toggled(now, id).map(JSON.string))])
    }

    private func toggled(_ list: [String], _ id: String) -> [String] {
        list.contains(id) ? list.filter { $0 != id } : list + [id]
    }
}

extension SyncEngine {
    public func agentInstructionVersions(_ place: ProjectPlace) async throws -> [AgentInstructionsVersion] {
        guard let req = request("\(place.path)/instructions") else { throw SyncError.badResponse(0) }
        struct Response: Decodable { var versions: [AgentInstructionsVersion] }
        return try JSONDecoder().decode(Response.self, from: try await send(req)).versions
    }
}

// MARK: Long lists

/// A list that shows its first few rows until someone asks for all of them. One more than
/// `limit` is shown outright: "Show 1 more" would take the same room.
public enum ShortList {
    public static func shown(_ total: Int, limit: Int, all: Bool) -> Int { all || total <= limit + 1 ? total : limit }
}

/// Which rows of a picker match what was typed: every word starts a word of the title or detail,
/// titles that start with the text first. An empty query keeps the order.
public enum PickerSearch {
    public static func matches(_ query: String, _ rows: [(title: String, detail: String?)]) -> [Int] {
        let fold = { (s: String) in s.folding(options: [.caseInsensitive, .diacriticInsensitive], locale: nil) }
        let q = fold(query).trimmingCharacters(in: .whitespaces)
        guard !q.isEmpty else { return Array(rows.indices) }
        let words = q.split(separator: " ")
        let hits = rows.indices.filter { i in
            let hay = fold(rows[i].title + " " + (rows[i].detail ?? "")).split { !$0.isLetter && !$0.isNumber && $0 != "@" }
            return words.allSatisfy { w in hay.contains { $0.hasPrefix(w) } } || fold(rows[i].title).contains(q)
        }
        return hits.filter { fold(rows[$0].title).hasPrefix(q) } + hits.filter { !fold(rows[$0].title).hasPrefix(q) }
    }
}

// MARK: Activity

/// One line of a page's Activity card: who, what, when.
public struct PlaceActivity: Hashable, Sendable, Identifiable {
    public var id: String
    public var actorId: String?
    public var agentId: String?
    /// After the name: "changed the status from Planned to Active".
    public var text: String
    public var date: Date
}

extension Workspace {
    /// The latest changes to a project, newest first, that can be said in words.
    public func recent(_ entries: [ProjectActivity], limit: Int = 5) -> [PlaceActivity] {
        newest(entries.compactMap { a in describe(a).map { PlaceActivity(id: a.id, actorId: a.actorId, agentId: a.agentId, text: $0, date: a.date) } }, limit)
    }

    public func recent(_ entries: [InitiativeActivity], limit: Int = 5) -> [PlaceActivity] {
        newest(entries.compactMap { a in describe(a).map { PlaceActivity(id: a.id, actorId: a.actorId, agentId: a.agentId, text: $0, date: a.date) } }, limit)
    }

    private func newest(_ list: [PlaceActivity], _ limit: Int) -> [PlaceActivity] {
        // Two entries of one moment may carry the same id.
        var seen: Set<String> = []
        return Array(list.sorted { $0.date > $1.date }.filter { seen.insert($0.id).inserted }.prefix(limit))
    }

    /// "added member Ola Berg", "joined", "left": a change to who is on a project or initiative.
    func membershipChange(field: String?, from: JSON?, to: JSON?, agent actor: String?) -> String? {
        let agents = field == "agent_ids"
        guard agents || field == "member_ids" else { return nil }
        let ids = { (v: JSON?) in Set((v?.array ?? []).compactMap(\.string)) }
        let added = ids(to).subtracting(ids(from)), removed = ids(from).subtracting(ids(to))
        if agents, let actor {
            if added == [actor], removed.isEmpty { return "joined" }
            if removed == [actor], added.isEmpty { return "left" }
        }
        func names(_ verb: String, _ set: Set<String>) -> String? {
            guard !set.isEmpty else { return nil }
            let list = set.map { id in agents ? agent(id)?.name ?? "an agent" : users[id]?.name ?? "a former member" }.sorted()
            return "\(verb) \(agents ? "agent" : "member")\(list.count == 1 ? "" : "s") \(list.joined(separator: ", "))"
        }
        let parts = [names("added", added), names("removed", removed)].compactMap { $0 }
        return parts.isEmpty ? nil : parts.joined(separator: " and ")
    }
}
