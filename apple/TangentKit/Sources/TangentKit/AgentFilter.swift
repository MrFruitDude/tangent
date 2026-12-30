import Foundation

// The filter that Agent work and Agent activity share. The server applies it
// (server/src/agent_filter.rs); here are its values, what they are called and how they are asked for.

public struct AgentFilter: Codable, Hashable, Sendable {
    public enum Field: String, CaseIterable, Sendable, Identifiable {
        case agent, owner, agentTeam, project, team, model, machine, state, period
        public var id: String { rawValue }

        public var title: String {
            switch self {
            case .agent: "Agent"
            case .owner: "Whose agent"
            case .agentTeam: "Agent’s team"
            case .project: "Project"
            case .team: "Team of the issue"
            case .model: "Provider or model"
            case .machine: "Machine"
            case .state: "Status"
            case .period: "Period"
            }
        }

        public var glyph: String {
            switch self {
            case .agent: "bot"
            case .owner: "user-round"
            case .agentTeam: "users"
            case .project: "box"
            case .team: "hexagon"
            case .model: "cpu"
            case .machine: "monitor"
            case .state: "circle-dot"
            case .period: "clock"
            }
        }

        /// What several chosen values are called: "3 agents".
        func several(_ n: Int) -> String {
            switch self {
            case .agent: "\(n) agents"
            case .owner: "\(n) people"
            case .agentTeam, .team: "\(n) teams"
            case .project: "\(n) projects"
            case .model: "\(n) models"
            case .machine: "\(n) machines"
            case .state: "\(n) statuses"
            case .period: "\(n) periods"
            }
        }
    }

    /// By `Field.rawValue`, in the order they were chosen. A field without values is not there.
    private var picked: [String: [String]] = [:]
    public var text = ""

    public init() {}

    public subscript(_ field: Field) -> [String] {
        get { picked[field.rawValue] ?? [] }
        set { picked[field.rawValue] = newValue.isEmpty ? nil : newValue }
    }

    public var isEmpty: Bool { picked.isEmpty && words.isEmpty }
    /// The fields with values, in the order of the menu.
    public var fields: [Field] { Field.allCases.filter { !self[$0].isEmpty } }
    private var words: String { text.trimmingCharacters(in: .whitespacesAndNewlines) }

    public func has(_ field: Field, _ value: String) -> Bool { self[field].contains(value) }

    /// Chooses a value, or takes it back. There is one period at a time.
    public mutating func toggle(_ field: Field, _ value: String) {
        if has(field, value) { self[field].removeAll { $0 == value } }
        else if field == .period { self[field] = [value] }
        else { self[field].append(value) }
    }

    public var period: AgentActivityPeriod? { AgentActivityPeriod(stored: self[.period].first) }

    // MARK: What is remembered

    public var stored: String? { (try? JSONEncoder().encode(self)).map { String(decoding: $0, as: UTF8.self) } }

    public init(stored: String?) {
        self = stored.flatMap { try? JSONDecoder().decode(AgentFilter.self, from: Data($0.utf8)) } ?? AgentFilter()
        picked = picked.filter { Field(rawValue: $0.key) != nil && !$0.value.isEmpty }
    }
}

/// One value a filter can have.
public struct AgentFilterOption: Identifiable, Hashable, Sendable {
    public enum Icon: Hashable, Sendable {
        case agent(String), person(String), team(String), project(String), provider(AgentProvider), state(AgentCard.State), glyph(String)
    }

    /// What the filter keeps.
    public var id: String
    public var title: String
    /// Whose agent, when names alone don't tell.
    public var detail: String?
    public var icon: Icon
}

extension Workspace {
    /// The values `field` can have, by name. Agents come in the order of `recent` first.
    public func agentFilterOptions(_ field: AgentFilter.Field, recent: [String] = []) -> [AgentFilterOption] {
        let byTitle = { (a: AgentFilterOption, b: AgentFilterOption) in a.title.localizedStandardCompare(b.title) == .orderedAscending }
        switch field {
        case .agent:
            let place = Dictionary(recent.enumerated().map { ($1, $0) }, uniquingKeysWith: { a, _ in a })
            let all = agentIdentities.values.map(\.id) + agentUsers.map(\.id)
            return all.compactMap { id in agent(id).map { AgentFilterOption(id: id, title: $0.name, detail: $0.owner == nil ? nil : $0.kindTitle, icon: .agent(id)) } }
                .sorted { a, b in
                    let (x, y) = (place[a.id] ?? .max, place[b.id] ?? .max)
                    return x == y ? byTitle(a, b) : x < y
                }
        case .owner:
            let owners = Set(agentIdentities.values.map(\.ownerId)).union(agentUsers.compactMap(\.agentOwnerId))
            return owners.compactMap { id in users[id].map { AgentFilterOption(id: id, title: $0.name, icon: .person(id)) } }.sorted(by: byTitle)
        case .agentTeam:
            let joined = Set(agentTeams.values.map(\.teamId))
            return allTeamsSorted.filter { $0.isActive && joined.contains($0.id) }.map { AgentFilterOption(id: $0.id, title: $0.name, icon: .team($0.id)) }
        case .team:
            return allTeamsSorted.filter(\.isActive).map { AgentFilterOption(id: $0.id, title: $0.name, icon: .team($0.id)) }
        case .project:
            return projects.values.filter { $0.archivedAt == nil && $0.deletedAt == nil }.map { AgentFilterOption(id: $0.id, title: $0.name, icon: .project($0.id)) }.sorted(by: byTitle)
        case .model:
            // Providers first, then the models beside their logos.
            var providers: [String: AgentProvider] = [:], models: [String: AgentFilterOption] = [:]
            for a in agentIdentities.values {
                if let p = a.runsOn { providers[p.title] = p }
                if let model = a.modelTitle {
                    let id = AgentRuns.model(a)
                    models[id] = AgentFilterOption(id: id, title: model, icon: a.runsOn.map { .provider($0) } ?? .glyph("cpu"))
                }
            }
            return providers.values.map { AgentFilterOption(id: AgentRuns.provider($0), title: $0.title, detail: "All models", icon: .provider($0)) }.sorted(by: byTitle) + models.values.sorted(by: byTitle)
        case .machine:
            return Set(agentIdentities.values.compactMap(\.machine)).map { AgentFilterOption(id: $0, title: $0, icon: .glyph("monitor")) }.sorted(by: byTitle)
        case .state:
            return AgentCard.State.allCases.map { AgentFilterOption(id: $0.rawValue, title: $0.title, icon: .state($0)) }
        case .period:
            return AgentActivityPeriod.presets.map { AgentFilterOption(id: $0.stored, title: Self.sentence($0.phrase()), icon: .glyph("clock")) }
        }
    }

    private static func sentence(_ text: String) -> String { text.prefix(1).uppercased() + text.dropFirst() }

    /// What a filter's values are called on its chip: the one, or how many. A value whose agent or
    /// project is gone still has a chip, to be removed.
    public func agentFilterTitle(_ filter: AgentFilter, _ field: AgentFilter.Field) -> String {
        let values = filter[field]
        guard values.count == 1, let value = values.first else { return field.several(values.count) }
        switch field {
        case .agent: return agent(value)?.name ?? "An agent"
        case .owner: return users[value]?.name ?? "Someone"
        case .agentTeam, .team: return teams[value]?.name ?? "A team"
        case .project: return projects[value]?.name ?? "A project"
        case .period: return filter.period.map { Self.sentence($0.phrase()) } ?? value
        case .state: return AgentCard.State(rawValue: value)?.title ?? value
        case .machine: return value
        case .model: return agentFilterOptions(.model).first { $0.id == value }?.title ?? "A model"
        }
    }

    /// The filter as the server reads it.
    public func query(_ filter: AgentFilter) -> [URLQueryItem] {
        let names: [(AgentFilter.Field, String)] = [(.agent, "agent"), (.owner, "owner"), (.agentTeam, "agent_team"), (.project, "project"), (.team, "team"), (.machine, "machine"), (.state, "state")]
        var out = names.flatMap { field, name in filter[field].map { URLQueryItem(name: name, value: $0) } }
        if !filter[.model].isEmpty {
            let chosen = Set(filter[.model])
            var runs = Set(agentIdentities.values.filter { a in chosen.contains(AgentRuns.model(a)) || a.runsOn.map { chosen.contains(AgentRuns.provider($0)) } == true }.map(AgentRuns.said))
            // Nobody runs on it any more: that is nobody, not everybody.
            if runs.isEmpty { runs = [AgentRuns.nobody] }
            out += runs.sorted().map { URLQueryItem(name: "runs", value: $0) }
        }
        out += filter.period?.query ?? []
        let words = filter.text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        if !words.isEmpty { out.append(URLQueryItem(name: "q", value: String(words.prefix(200)))) }
        return out
    }
}

/// What an agent runs on, for the filter. Agents write the same program and model in different
/// ways; `AgentProvider` knows which belong together. The server is asked for what they wrote.
enum AgentRuns {
    static func provider(_ p: AgentProvider) -> String { "provider:" + p.title }
    static func model(_ a: AgentIdentity) -> String { "model:\(a.runsOn?.title ?? "")/\(a.modelTitle ?? "")" }

    /// `["Codex","OpenAI","GPT-6"]`, with null for what it didn't say.
    static func said(_ a: AgentIdentity) -> String {
        let parts = [a.harness, a.provider, a.model].map { $0.map { $0 as Any } ?? NSNull() }
        return (try? JSONSerialization.data(withJSONObject: parts, options: [.withoutEscapingSlashes])).map { String(decoding: $0, as: UTF8.self) } ?? nobody
    }

    static let nobody = #"["","",""]"#
}

extension [URLQueryItem] {
    /// "?a=b&c=d", or nothing. URLComponents leaves "+" as it is, which a server reads as a space.
    var asQuery: String {
        var parts = URLComponents()
        parts.queryItems = self
        let text = (parts.percentEncodedQuery ?? "").replacingOccurrences(of: "+", with: "%2B")
        return text.isEmpty ? "" : "?" + text
    }
}
