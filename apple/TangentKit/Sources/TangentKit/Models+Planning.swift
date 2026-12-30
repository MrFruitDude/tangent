import Foundation

/// A time-boxed sprint of one team. The server generates them while the team has cycles on.
public struct Cycle: Record {
    public static let entity = "cycles"
    public let id: String
    public var teamId: String
    public var number: Int
    public var name: String?
    public var startsAt: Date
    public var endsAt: Date
    public var completedAt: Date?
    public var archivedAt: Date?
    public var createdAt: Date
    /// What the cycle focuses on.
    public var description: String?

    public init?(row: Row) {
        guard let id = row["id"]?.string, let teamId = row["team_id"]?.string,
              let startsAt = Dates.parse(row["starts_at"]?.string), let endsAt = Dates.parse(row["ends_at"]?.string) else { return nil }
        self.id = id
        self.teamId = teamId
        self.number = row["number"]?.int ?? 0
        self.name = row["name"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        self.startsAt = startsAt
        self.endsAt = endsAt
        self.completedAt = Dates.parse(row["completed_at"]?.string)
        self.archivedAt = Dates.parse(row["archived_at"]?.string)
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? startsAt
        self.description = row["description"]?.string.flatMap { $0.isEmpty ? nil : $0 }
    }

    /// "Cycle 12", or the custom name.
    public var displayName: String { name ?? "Cycle \(number)" }

    public func isActive(at now: Date = Date()) -> Bool { archivedAt == nil && completedAt == nil && startsAt <= now && now < endsAt }
    public func isUpcoming(at now: Date = Date()) -> Bool { archivedAt == nil && completedAt == nil && startsAt > now }
    public func isPast(at now: Date = Date()) -> Bool { completedAt != nil || endsAt <= now }
}

public enum ProjectStatus: String, CaseIterable, Sendable {
    case backlog, planned, started, paused, completed, canceled

    public var title: String {
        switch self {
        case .backlog: "Backlog"
        case .planned: "Planned"
        case .started: "In Progress"
        case .paused: "Paused"
        case .completed: "Completed"
        case .canceled: "Canceled"
        }
    }

    public var isClosed: Bool { self == .completed || self == .canceled }
}

/// A container grouping issues toward an outcome, optionally across teams.
public struct Project: Record {
    public static let entity = "projects"
    public let id: String
    public var name: String
    /// Markdown.
    public var description: String
    public var icon: String?
    /// `project_labels` ids.
    public var labelIds: [String]
    public var color: String
    public var status: ProjectStatus
    /// Its status in the project's set (`project_statuses`); `status` is that status's type.
    public var statusId: String?
    public var leadId: String?
    /// Led by someone invited who has not joined yet (`server/src/invite_assign.rs`).
    public var pendingLeadEmail: String? = nil
    public var teamIds: [String]
    /// `YYYY-MM-DD`.
    public var startDate: String?
    /// `YYYY-MM-DD`.
    public var targetDate: String?
    public var sortOrder: Double
    public var createdAt: Date
    public var updatedAt: Date
    public var completedAt: Date?
    public var canceledAt: Date?
    /// `P-KEY-n`, numbered by the first lead team; nil until the project has a team.
    public var identifier: String?
    public var priority: Priority
    /// The team that owns a multi-team project (always one of `teamIds`).
    public var leadTeamId: String?
    /// People attached to the project besides the lead.
    public var memberIds: [String]
    /// How exact `startDate` / `targetDate` are (a whole quarter, a month, one day…).
    public var startResolution: DateResolution
    public var targetResolution: DateResolution
    /// Set while the project sits in "Recently deleted".
    public var deletedAt: Date?
    /// Set while the project is archived: the server archives closed projects after the lead
    /// team's auto-archive period (`autoArchivedAt` then matches). Restoring clears both.
    public var archivedAt: Date?
    public var autoArchivedAt: Date?
    /// Neither archived nor deleted: listed in project lists, views and pickers.
    public var isLive: Bool { deletedAt == nil && archivedAt == nil }
    public var creatorId: String?
    /// The health of the latest update; nil before the first (server-owned).
    public var health: ProjectHealth?
    public var lastUpdateAt: Date?
    /// Whether an update is owed under the reminder schedule (server-owned).
    public var updateStaleness: UpdateStaleness?
    /// The project's own reminder schedule; nil follows the workspace's.
    public var updateSchedule: UpdateSchedule?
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
        self.summary = row["summary"].map { $0.string ?? "" }
        self.agentInstructions = row["agent_instructions"].map { $0.string ?? "" }
        self.agentIds = row["agent_ids"].map { $0.array?.compactMap(\.string) ?? [] }
        self.health = row["health"]?.string.flatMap(ProjectHealth.init(rawValue:))
        self.lastUpdateAt = Dates.parse(row["last_update_at"]?.string)
        self.updateStaleness = row["update_staleness"]?.string.flatMap(UpdateStaleness.init(rawValue:))
        self.updateSchedule = UpdateSchedule(json: row["update_schedule"])
        self.identifier = row["identifier"]?.string
        self.priority = row["priority"]?.int.flatMap(Priority.init(rawValue:)) ?? .none
        self.leadTeamId = row["lead_team_id"]?.string
        self.memberIds = row["member_ids"]?.array?.compactMap(\.string) ?? []
        self.startResolution = row["start_date_resolution"]?.string.flatMap(DateResolution.init(rawValue:)) ?? .day
        self.targetResolution = row["target_date_resolution"]?.string.flatMap(DateResolution.init(rawValue:)) ?? .day
        self.deletedAt = Dates.parse(row["deleted_at"]?.string)
        self.archivedAt = Dates.parse(row["archived_at"]?.string)
        self.autoArchivedAt = Dates.parse(row["auto_archived_at"]?.string)
        self.creatorId = row["creator_id"]?.string
        self.description = row["description"]?.string ?? ""
        self.icon = row["icon"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        self.labelIds = row["label_ids"]?.array?.compactMap(\.string) ?? []
        self.color = row["color"]?.string ?? "#8A8F98"
        self.status = row["status"]?.string.flatMap(ProjectStatus.init(rawValue:)) ?? .backlog
        self.statusId = row["status_id"]?.string
        self.leadId = row["lead_id"]?.string
        self.pendingLeadEmail = row["pending_lead_email"]?.string
        self.teamIds = row["team_ids"]?.array?.compactMap(\.string) ?? []
        self.startDate = row["start_date"]?.string
        self.targetDate = row["target_date"]?.string
        self.sortOrder = row["sort_order"]?.double ?? 0
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.updatedAt = Dates.parse(row["updated_at"]?.string) ?? self.createdAt
        self.completedAt = Dates.parse(row["completed_at"]?.string)
        self.canceledAt = Dates.parse(row["canceled_at"]?.string)
    }
}

/// A saved, named set of issue filters and display options. `teamId == nil` is a workspace
/// view. A view that is not `shared` exists only on its owner's devices.
///
/// `filters` and `display` are kept as raw JSON; their formats belong to the client
/// (`ViewFilter` and `DisplayOptions`, decoded with `ViewJSON.decode(_, filtersJSON)`).
public struct SavedView: Record {
    public static let entity = "views"
    public let id: String
    public var name: String
    public var description: String?
    public var icon: String?
    public var color: String?
    public var teamId: String?
    public var ownerId: String?
    public var shared: Bool
    public var filters: JSON
    public var display: JSON
    public var createdAt: Date
    public var updatedAt: Date
    /// What the view lists (`ProjectViews.swift`): issues, projects or initiatives.
    public var kind: Kind = .issues
    /// A tab on this project's page (issue views only).
    public var projectId: String?
    /// Shared within this initiative (`views.initiative_id`). Nil when the server does not send it.
    public var initiativeId: String?
    /// A tab on the workspace Projects page (project-list views only).
    public var pinned = false
    /// Order among one page's tabs.
    public var sortOrder: Double?

    public enum Kind: String, Sendable { case issues, projects, initiatives }

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.kind = row["kind"]?.string.flatMap(Kind.init(rawValue:)) ?? .issues
        self.projectId = row["project_id"]?.string
        self.initiativeId = row["initiative_id"]?.string
        self.pinned = row["pinned"]?.bool ?? false
        self.sortOrder = row["sort_order"]?.double
        self.id = id
        self.name = name
        self.description = row["description"]?.string
        self.icon = row["icon"]?.string
        self.color = row["color"]?.string
        self.teamId = row["team_id"]?.string
        self.ownerId = row["owner_id"]?.string
        self.shared = row["shared"]?.bool ?? false
        self.filters = row["filters"] ?? .object([:])
        self.display = row["display"] ?? .object([:])
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.updatedAt = Dates.parse(row["updated_at"]?.string) ?? self.createdAt
    }

    /// `filters` as a JSON string.
    public var filtersJSON: String { JSONCoding.encodeString(filters) }
    /// `display` as a JSON string.
    public var displayJSON: String { JSONCoding.encodeString(display) }
}
