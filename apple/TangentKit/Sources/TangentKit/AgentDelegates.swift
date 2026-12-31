import Foundation

// The agent an issue is delegated to while a person stays its assignee: an installed one
// (`delegate_id`, AgentSessions.swift) or one of a person's own (`delegate_agent_id`,
// server/src/agent_delegate.rs). An issue has one of them at most. Delegating to a person's own
// agent says who works on it. It starts nothing.

extension Issue {
    /// The agent working on it, of either kind (`Workspace.agent`).
    public var delegate: String? { delegateId ?? delegateAgentId }
}

extension Workspace {
    /// The agent an issue is delegated to. Nil when it has none, and when the agent isn't known
    /// here: then nobody is shown as responsible.
    public func delegate(of issue: Issue) -> Author? { issue.delegate.flatMap { agent($0) } }

    /// Delegate issues to an agent of either kind (nil: to nobody). A person stays assignee.
    public func setDelegate(_ issueIds: [String], to agent: String?) {
        let own = agent.map { agentIdentities[$0] != nil } ?? false
        let list = issueIds.compactMap { issues[$0] }
        var fields: Row = [:]
        if let agent { fields[own ? "delegate_agent_id" : "delegate_id"] = .string(agent) }
        // The other kind is cleared only where there is one: a server from before a person's own
        // agents could be delegates doesn't know their column.
        if agent == nil || own, list.contains(where: { $0.delegateId != nil }) { fields["delegate_id"] = .null }
        if !own, list.contains(where: { $0.delegateAgentId != nil }) { fields["delegate_agent_id"] = .null }
        if !fields.isEmpty { updateIssues(list.map(\.id), fields) }
    }

    /// My own agents a menu offers for issues of `team`: those that work in the team, then the
    /// ones that came last. The one it has now is always there.
    public func ownAgentChoices(team: String?, current: String? = nil, most: Int = 12) -> [Author] {
        let inTeam = Set(team.map { agents(inTeam: $0).map(\.agent.id) } ?? [])
        let mine = agentIdentities.values.filter { $0.ownerId == meId && $0.introduced && $0.id != current }
            .sorted { (inTeam.contains($0.id) ? 1 : 0, $0.createdAt, $0.id) > (inTeam.contains($1.id) ? 1 : 0, $1.createdAt, $1.id) }
        let now = current.flatMap { agentIdentities[$0] == nil ? nil : $0 }
        return ((now.map { [$0] } ?? []) + mine.prefix(most).map(\.id)).compactMap { agent($0) }
    }

    /// Agents to filter issues by: the installed ones, and people's own that have an issue.
    public var delegatesInUse: [Author] {
        let own = Set(issues.values.compactMap(\.delegateAgentId)).compactMap { agent($0) }
        return agentUsers.compactMap { agent($0.id) } + own.sorted { ($0.name, $0.agentId ?? "") < ($1.name, $1.agentId ?? "") }
    }
}
