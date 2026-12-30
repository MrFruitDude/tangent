import Foundation

/// An agent's place in a team (`agent_teams`, server/src/agent_teams.rs). Agents join and leave
/// over MCP. It says where they work: it gives no access, and it never changes which teams the
/// person they work for is in.
public struct AgentTeam: Record {
    public static let entity = "agent_teams"
    public let id: String
    public var agentId: String
    public var teamId: String
    /// What it does there, in its own words.
    public var role: String?
    public var joinedAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let agent = row["agent_id"]?.string, let team = row["team_id"]?.string else { return nil }
        self.id = id
        self.agentId = agent
        self.teamId = team
        self.role = row["role"]?.string
        self.joinedAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// An agent as a member of one team.
public struct AgentInTeam: Identifiable, Hashable, Sendable {
    public var agent: AgentIdentity
    public var role: String?
    public var joinedAt: Date
    public var id: String { agent.id }
}

/// A team as one of an agent's.
public struct TeamOfAgent: Identifiable, Hashable, Sendable {
    public var team: Team
    public var role: String?
    public var id: String { team.id }
}

extension Workspace {
    /// The agents in a team, latest to join first.
    public func agents(inTeam team: String) -> [AgentInTeam] {
        agentTeams.values.filter { $0.teamId == team }
            .compactMap { m in agentIdentities[m.agentId].map { AgentInTeam(agent: $0, role: m.role, joinedAt: m.joinedAt) } }
            .sorted { ($1.joinedAt, $0.agent.name) < ($0.joinedAt, $1.agent.name) }
    }

    /// The teams an agent works in that I see, by name.
    public func teams(ofAgent agent: String) -> [TeamOfAgent] {
        agentTeams.values.filter { $0.agentId == agent }
            .compactMap { m in teams[m.teamId].map { TeamOfAgent(team: $0, role: m.role) } }
            .filter { $0.team.retiredAt == nil && $0.team.deletedAt == nil }
            .sorted { $0.team.name.localizedCaseInsensitiveCompare($1.team.name) == .orderedAscending }
    }
}

/// "3 members · 2 agents"; without agents only the members.
public enum TeamCount {
    public static func text(members: Int, agents: Int) -> String {
        let people = members == 1 ? "1 member" : "\(members) members"
        return agents == 0 ? people : "\(people) · \(agents == 1 ? "1 agent" : "\(agents) agents")"
    }
}

extension Team {
    /// Its letter or symbol is black instead of white: only on colors too light for white, so
    /// that ordinary ones keep the white they always had.
    public var wantsDarkInk: Bool { AgentLook.luminance(color) > 0.5 }
}
