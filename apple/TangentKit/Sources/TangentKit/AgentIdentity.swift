import Foundation

/// The profile an agent made for itself (`agent_identities`, server/src/agent_identity.rs): one
/// per working agent, owned by the person it works for. The server vouches for the owner; the
/// name, model, harness and machine are what the agent said about itself.
public struct AgentIdentity: Record {
    public static let entity = "agent_identities"
    public let id: String
    /// The person it works for.
    public var ownerId: String
    public var name: String
    public var about: String?
    public var color: String
    /// The avatar it designed. Nil for the stand-in of agents that never introduced themselves.
    public var avatar: AgentLook?
    public var model: String?
    /// Who provides the model to it, and its reasoning level.
    public var provider: String?
    public var effort: String?
    public var harness: String?
    public var machine: String?
    /// The agent that started it (same owner).
    public var parentId: String?
    /// False when it chose no name: numbered by the server ("Robin's agent #7"), or the stand-in
    /// for agents nobody can tell apart.
    public var introduced: Bool
    /// Numbered: one agent of its own, still without a name.
    public var isNumbered: Bool { !introduced && avatar != nil }
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let owner = row["owner_id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.ownerId = owner
        self.name = name
        self.about = row["about"]?.string
        self.color = row["color"]?.string ?? Author.plainColor
        self.avatar = AgentLook(row["avatar"])
        self.model = row["model"]?.string
        self.provider = row["provider"]?.string
        self.effort = row["effort"]?.string
        self.harness = row["harness"]?.string
        self.machine = row["machine"]?.string
        self.parentId = row["parent_id"]?.string
        self.introduced = row["introduced"]?.bool ?? true
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// Who did something, as every view, export and alert names them: a person, or an agent and
/// the person it works for.
public struct Author: Hashable, Sendable {
    public var name: String
    public var initials: String
    public var color: String
    /// The avatar an agent designed for itself, if it did.
    public var avatar: AgentLook?
    public var isAgent: Bool
    /// The profile, when one of a person's own agents did it.
    public var agentId: String?
    /// The person, or the installed agent's own user.
    public var userId: String?
    /// The person an agent works for.
    public var owner: String?
    /// Its name is only a number that already says whose it is: "Robin's agent #7".
    public var isNumbered = false

    /// What an agent's activity is asked for by (`AgentActivityEntry.who`). Nil for people.
    public var who: String? { isAgent ? agentId ?? userId : nil }

    static let plainColor = "#6B6F76"

    /// "Robin's agent", or "Agent" when its person isn't known here.
    public var kindTitle: String { isNumbered ? "No name yet" : owner.map { "\($0)'s agent" } ?? "Agent" }
    /// For plain text, where no avatar or label tells agents from people: "Harbor (Robin's agent)".
    public var signature: String { isNumbered ? name : isAgent ? "\(name) (\(owner.map { "\($0)'s agent" } ?? "agent"))" : name }
}

extension Workspace {
    /// Who did something: `agent` when the server says that person's agent did. Nil when it was
    /// nobody (the server itself) or someone this device doesn't know.
    public func author(_ user: String?, agent: String? = nil) -> Author? {
        let person = user.flatMap { users[$0] }
        if let agent {
            let identity = agentIdentities[agent]
            // Guests don't get profiles: they see that an agent wrote it, not which one.
            let name = identity?.name ?? "An agent"
            return Author(name: name, initials: identity.map { Self.initials($0.name) } ?? "A", color: identity?.color ?? Author.plainColor, avatar: identity?.avatar,
                          isAgent: true, agentId: agent, userId: user, owner: person?.name, isNumbered: identity?.isNumbered == true)
        }
        guard let person else { return nil }
        return Author(name: person.name, initials: person.initials, color: person.color, isAgent: person.isAgent, userId: user,
                      owner: person.agentOwnerId.flatMap { users[$0]?.name })
    }

    /// The agent that `AgentActivityEntry.who` names: a profile's id, or an installed agent's user id.
    public func agent(_ who: String) -> Author? {
        if let identity = agentIdentities[who] { return author(identity.ownerId, agent: who) }
        return author(who).flatMap { $0.isAgent ? $0 : nil }
    }

    /// The agents that led to this one, nearest first: who started it, who started that one.
    public func lineage(of agent: String) -> [AgentIdentity] {
        var out: [AgentIdentity] = []
        var at = agentIdentities[agent]?.parentId
        while let id = at, id != agent, !out.contains(where: { $0.id == id }), let next = agentIdentities[id] {
            out.append(next)
            at = next.parentId
        }
        return out
    }

    /// Who changed a comment's text after it was posted, when that wasn't its own author.
    public func editor(of c: Comment) -> Author? {
        guard let edited = c.editedBy else { return nil }
        return author(c.userId, agent: edited.agentId)
    }

    private static func initials(_ name: String) -> String {
        name.split(separator: " ").prefix(2).compactMap { $0.first.map(String.init) }.joined().uppercased()
    }
}

/// `comments.edited_by`: the text was last changed by another hand than its author's, by the
/// person's agent `agentId`, or by the person themselves when that is nil.
public struct CommentEditor: Hashable, Sendable {
    public var agentId: String?

    init?(_ json: JSON?) {
        guard let o = json?.object else { return nil }
        agentId = o["agent_id"]?.string
    }
}
