import Foundation

// Initiatives: workspace goals that bundle projects, with their own status reports. The server
// owns the rules (server/src/initiatives.rs); these types decode its rows.

/// An initiative's lifecycle.
public enum InitiativeStatus: String, CaseIterable, Sendable {
    case proposed, planned, active, done, canceled

    public var title: String {
        switch self {
        case .proposed: "Proposed"
        case .planned: "Planned"
        case .active: "Active"
        case .done: "Completed"
        case .canceled: "Canceled"
        }
    }

    /// Which list of the overview page it sits in.
    public var section: InitiativeSection {
        switch self {
        case .active: .active
        case .proposed, .planned: .planned
        case .done, .canceled: .completed
        }
    }
}

/// The three lists of the initiatives overview.
public enum InitiativeSection: String, CaseIterable, Sendable {
    case active, planned, completed

    public var title: String {
        switch self {
        case .active: "Active"
        case .planned: "Planned"
        case .completed: "Completed"
        }
    }
}

public struct Initiative: Record {
    public static let entity = "initiatives"
    public let id: String
    public var name: String
    /// Markdown.
    public var description: String
    public var icon: String?
    public var color: String
    /// `I-<n>`, given by the server; nil until the create comes back.
    public var identifier: String?
    public var number: Int?
    public var status: InitiativeStatus
    public var priority: Priority
    public var ownerId: String?
    public var leadTeamId: String?
    public var archivedAt: Date?
    public var deletedAt: Date?
    /// `YYYY-MM-DD` (the last day of a fuzzy period).
    public var targetDate: String?
    public var targetResolution: DateResolution
    /// The first of its parents (all of them: `initiativeParents`, InitiativeTree.swift).
    public var parentId: String?
    /// Initiative labels (`InitiativeLabel`).
    public var labelIds: [String]
    public var sortOrder: Double
    public var creatorId: String?
    public var createdAt: Date
    public var startedAt: Date?
    public var completedAt: Date?
    public var canceledAt: Date?
    /// The latest update's health, and when it was posted.
    public var health: ProjectHealth?
    public var lastUpdateAt: Date?
    public var updatedAt: Date?
    /// People on it besides the owner.
    public var memberIds: [String]
    /// One line under the name. This and the next two are nil on a server from before them
    /// (`ProjectPlace.swift`).
    public var summary: String?
    /// AGENTS.md: what every agent that works here is told.
    public var agentInstructions: String?
    /// Agents that joined: profiles (`AgentIdentity`) and installed agents' users.
    public var agentIds: [String]?

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.name = name
        self.description = row["description"]?.string ?? ""
        self.icon = row["icon"]?.string
        self.color = row["color"]?.string ?? "#8A8F98"
        self.identifier = row["identifier"]?.string
        self.number = row["number"]?.int
        self.status = row["status"]?.string.flatMap(InitiativeStatus.init(rawValue:)) ?? .planned
        self.priority = row["priority"]?.int.flatMap(Priority.init(rawValue:)) ?? .none
        self.ownerId = row["owner_id"]?.string
        self.leadTeamId = row["lead_team_id"]?.string
        self.archivedAt = Dates.parse(row["archived_at"]?.string)
        self.deletedAt = Dates.parse(row["deleted_at"]?.string)
        self.targetDate = row["target_date"]?.string
        self.targetResolution = row["target_date_resolution"]?.string.flatMap(DateResolution.init(rawValue:)) ?? .day
        self.parentId = row["parent_id"]?.string
        self.labelIds = row["label_ids"]?.array?.compactMap(\.string) ?? []
        self.sortOrder = row["sort_order"]?.double ?? 0
        self.creatorId = row["creator_id"]?.string
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.startedAt = Dates.parse(row["started_at"]?.string)
        self.completedAt = Dates.parse(row["completed_at"]?.string)
        self.canceledAt = Dates.parse(row["canceled_at"]?.string)
        self.health = row["health"]?.string.flatMap(ProjectHealth.init(rawValue:))
        self.lastUpdateAt = Dates.parse(row["last_update_at"]?.string)
        self.updatedAt = Dates.parse(row["updated_at"]?.string)
        self.memberIds = row["member_ids"]?.array?.compactMap(\.string) ?? []
        self.summary = row["summary"].map { $0.string ?? "" }
        self.agentInstructions = row["agent_instructions"].map { $0.string ?? "" }
        self.agentIds = row["agent_ids"].map { $0.array?.compactMap(\.string) ?? [] }
    }
}

/// A project an initiative tracks.
public struct InitiativeProject: Record {
    public static let entity = "initiative_projects"
    public let id: String
    public var initiativeId: String
    public var projectId: String
    public var sortOrder: Double

    public init?(row: Row) {
        guard let id = row["id"]?.string, let i = row["initiative_id"]?.string, let p = row["project_id"]?.string else { return nil }
        (self.id, initiativeId, projectId) = (id, i, p)
        sortOrder = row["sort_order"]?.double ?? 0
    }
}

/// A status report on an initiative: a health and a Markdown body.
public struct InitiativeUpdate: Record {
    public static let entity = "initiative_updates"
    public let id: String
    public var initiativeId: String
    public var userId: String?
    /// The person's agent that posted it (`AgentIdentity.swift`).
    public var agentId: String?
    public var health: ProjectHealth
    public var body: String
    public var createdAt: Date
    public var editedAt: Date?
    /// What changed on the initiative since the previous update (owner, target date, status),
    /// filled in by the server when posted.
    public var changes: [InitiativeChange]

    public init?(row: Row) {
        guard let id = row["id"]?.string, let i = row["initiative_id"]?.string else { return nil }
        self.changes = (row["changes"]?.array ?? []).compactMap(InitiativeChange.init(json:))
        self.id = id
        self.initiativeId = i
        self.userId = row["user_id"]?.string
        self.agentId = row["agent_id"]?.string
        self.health = row["health"]?.string.flatMap(ProjectHealth.init(rawValue:)) ?? .onTrack
        self.body = row["body"]?.string ?? ""
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.editedAt = Dates.parse(row["edited_at"]?.string)
    }
}

/// The workspace switch (`GET`/`PUT /api/workspace/initiatives`): initiatives on or off, and
/// whether anyone (not only an initiative's owner) may post updates.
public struct InitiativeSettings: Codable, Hashable, Sendable {
    public var enabled: Bool
    public var updatesByAnyone: Bool

    public init(enabled: Bool = true, updatesByAnyone: Bool = false) {
        (self.enabled, self.updatesByAnyone) = (enabled, updatesByAnyone)
    }

    enum CodingKeys: String, CodingKey {
        case enabled
        case updatesByAnyone = "updates_by_anyone"
    }
}

/// One line of an initiative's activity (`GET /api/initiatives/{id}/activity`).
public struct InitiativeActivity: Decodable, Hashable, Sendable, Identifiable {
    /// created, changed, project or update.
    public var kind: String
    public var at: String
    public var actorId: String?
    public var agentId: String?
    public var field: String?
    public var from: JSON?
    public var to: JSON?
    /// project: added or removed.
    public var action: String?
    public var projectId: String?
    public var updateId: String?

    public var id: String { "\(at)|\(kind)|\(field ?? action ?? updateId ?? "")|\(projectId ?? "")" }
    public var date: Date { Dates.parse(at) ?? .distantPast }

    enum CodingKeys: String, CodingKey {
        case kind, at, field, from, to, action
        case actorId = "actor_id"
        case agentId = "agent_id"
        case projectId = "project_id"
        case updateId = "update_id"
    }
}

/// One property change an update carries: `field` is status, owner_id or target_date.
public struct InitiativeChange: Hashable, Sendable {
    public var field: String
    public var from: String?
    public var to: String?

    public init(field: String, from: String?, to: String?) { (self.field, self.from, self.to) = (field, from, to) }

    init?(json: JSON) {
        guard let o = json.object, let f = o["field"]?.string else { return nil }
        (field, from, to) = (f, o["from"]?.string, o["to"]?.string)
    }
}
