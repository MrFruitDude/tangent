import Foundation

// Agents in Assignee menus (wave 13 fix). Agent users are `system` users, so `sortedUsers`
// leaves them out; the assignee picker lists installed agents, and picking one
// delegates the issue to it while a person stays the assignee. The issue menu, the `a`
// command, the composer's picker and the selection bar's bulk delegate all read these.

/// What picking someone in an Assignee menu does.
public enum AssigneePick: Equatable, Sendable {
    /// A person (or nobody) becomes the assignee.
    case assign(String?)
    /// An agent becomes the delegate; the assignee stays.
    case delegate(String)

    public static func resolve(_ userId: String?, users: [String: User]) -> AssigneePick {
        guard let id = userId, let u = users[id], u.isAgent else { return .assign(userId) }
        return .delegate(id)
    }
}

extension Workspace {
    /// Team-wide choices (drafts and rules) never inherit a single-issue grant.
    public func assignablePeople(teams teamIds: Set<String>) -> [User] {
        eligiblePeople(teams: teamIds, grants: [:])
    }

    /// For bulk edits an outsider must have access to every selected issue in
    /// the team. Intersect grants within each team, then check across teams.
    public func assignablePeople(issues ids: [String]) -> [User] {
        var grants: [String: Set<String>] = [:]
        for id in ids {
            guard let issue = issues[id] else { return [] }
            let team = issue.teamId
            if grants[team]?.isEmpty == true { continue }
            var people = Set(sharedWith(id).map(\.user))
            if isSharedWithMe(id), let meId { people.insert(meId) }
            grants[team] = grants[team]?.intersection(people) ?? people
        }
        return eligiblePeople(teams: Set(grants.keys), grants: grants)
    }

    private func eligiblePeople(teams teamIds: Set<String>, grants: [String: Set<String>]) -> [User] {
        let restricted = teamIds.filter { teams[$0]?.isPrivate == true || teams[$0]?.sharedOnly == true }
        var access = grants
        for member in teamMembers.values where teamIds.contains(member.teamId) {
            access[member.teamId, default: []].insert(member.userId)
        }
        return sortedUsers.filter { person in
            person.active && (person.isGuest ? teamIds : restricted).allSatisfy { access[$0]?.contains(person.id) == true }
        }
    }

    /// Validate a single template preset or a draft moved to a different team.
    func canAssign(_ userId: String, team: String) -> Bool {
        guard let user = users[userId], user.active, !user.isSystem else { return false }
        return (!user.isGuest && teams[team]?.isPrivate != true && teams[team]?.sharedOnly != true) || teamMembers.values.contains { $0.teamId == team && $0.userId == userId }
    }

    /// Agents an Assignee menu offers for these issues: active, assignable, and reaching every
    /// issue's team. Empty when the issues span a team an agent can't work in.
    public func assignableAgents(issues ids: [String]) -> [User] {
        let teams = Set(ids.compactMap { issues[$0]?.teamId })
        return assignableAgents(teams: teams)
    }

    /// Agents that can be delegated issues of every one of `teams` (no teams: none).
    public func assignableAgents(teams: Set<String>) -> [User] {
        guard let first = teams.first else { return [] }
        let all = Array(users.values)
        return AgentSessionRules.agents(all, team: first, me: meId).filter { a in teams.allSatisfy { a.agentTeams == nil || a.agentTeams!.contains($0) } }
    }

    /// A pick in an Assignee menu for these issues: a person is assigned; an agent is delegated
    /// (the person assigned stays).
    @discardableResult
    public func pickAssignee(_ ids: [String], _ userId: String?) -> AssigneePick {
        let pick = AssigneePick.resolve(userId, users: users)
        switch pick {
        case .assign(let u): setAssignee(ids, u)
        case .delegate(let a): setDelegate(ids, to: a)
        }
        return pick
    }
}

/// What an Assignee chip shows (wave 21 fix). The assignee is a person, someone invited, or
/// nobody. A delegated agent is not the assignee: an issue delegated to an agent with no
/// person assigned shows no assignee, and the agent appears under Delegate. Only
/// a place with no Delegate row of its own (the composer) shows the agent here, so the pick
/// stays visible.
public enum AssigneeChip: Equatable, Sendable {
    case person(String)
    case invited(String)
    case agent(String)
    case none

    public static func content(assigneeId: String?, pendingEmail: String? = nil, delegateId: String?, delegateShownElsewhere: Bool) -> AssigneeChip {
        if let a = assigneeId { return .person(a) }
        if let e = pendingEmail { return .invited(e) }
        if !delegateShownElsewhere, let d = delegateId { return .agent(d) }
        return .none
    }
}
