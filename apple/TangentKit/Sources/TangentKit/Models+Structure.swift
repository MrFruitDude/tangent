import Foundation

public enum RelationType: String, CaseIterable, Sendable {
    /// `issue_id` blocks `related_issue_id`.
    case blocks
    /// No direction.
    case related
    /// `issue_id` is a duplicate of `related_issue_id`.
    case duplicate
}

/// A link between two issues. Relations are never updated: delete one and create another.
public struct IssueRelation: Record {
    public static let entity = "issue_relations"
    public let id: String
    public var issueId: String
    public var relatedIssueId: String
    public var type: RelationType
    public var creatorId: String?
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let a = row["issue_id"]?.string, let b = row["related_issue_id"]?.string,
              let type = row["type"]?.string.flatMap(RelationType.init(rawValue:)) else { return nil }
        self.id = id
        self.issueId = a
        self.relatedIssueId = b
        self.type = type
        self.creatorId = row["creator_id"]?.string
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// A checkpoint inside one project. Issues of the project can belong to one milestone.
public struct Milestone: Record {
    public static let entity = "milestones"
    public let id: String
    public var projectId: String
    public var name: String
    public var description: String?
    /// `YYYY-MM-DD`.
    public var targetDate: String?
    public var sortOrder: Double
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let projectId = row["project_id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.projectId = projectId
        self.name = name
        self.description = row["description"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        self.targetDate = row["target_date"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        self.sortOrder = row["sort_order"]?.double ?? 0
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// A resource on a project or initiative page: a spec, a design file, a dashboard.
public struct ProjectLink: Record {
    public static let entity = "project_links"
    public let id: String
    /// The project it is on, or the initiative (exactly one of the two).
    public var projectId: String?
    public var initiativeId: String?
    public var label: String
    public var url: String
    public var sortOrder: Double
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let url = row["url"]?.string else { return nil }
        self.id = id
        self.projectId = row["project_id"]?.string
        self.initiativeId = row["initiative_id"]?.string
        self.url = url
        self.label = row["label"]?.string.flatMap { $0.isEmpty ? nil : $0 } ?? url
        self.sortOrder = row["sort_order"]?.double ?? 0
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// Labels for projects (separate from issue labels): the workspace's or one team's, optionally
/// grouped one level deep (`ProjectTaxonomy.swift`).
public struct ProjectLabel: Record {
    public static let entity = "project_labels"
    public let id: String
    public var name: String
    public var color: String
    public var createdAt: Date
    public var description: String? = nil
    /// The group it sits in.
    public var parentId: String? = nil
    public var isGroup = false
    /// A single-choice group: one of its labels per project.
    public var exclusive = false
    /// Nil: the workspace's.
    public var teamId: String? = nil

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.name = name
        self.color = row["color"]?.string.flatMap { $0.isEmpty ? nil : $0 } ?? "#8A8F98"
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.description = row["description"]?.string
        self.parentId = row["parent_id"]?.string
        self.isGroup = row["is_group"]?.bool ?? false
        self.exclusive = row["exclusive"]?.bool ?? false
        self.teamId = row["team_id"]?.string
    }
}

public enum FavoriteKind: String, CaseIterable, Sendable {
    case issue, project, view, cycle, team, label
    /// A customer's page (Customers.swift).
    case customer
    /// A built-in screen; `targetId` names it (`inbox`, `mine`, `views`, `projects`) or a
    /// team's page (`team:<id>:active`, see `FavoritePage`).
    case page
    /// A named folder of favorites; `targetId` is its own id.
    case folder
    /// A page (documents), an initiative, a dashboard, a release, or a pull request in my
    /// review list (NAV-01).
    case document, initiative, dashboard, release
    case pullRequest = "pull_request"
}

/// Something one person pinned to their sidebar. Private to them.
public struct Favorite: Record {
    public static let entity = "favorites"
    public let id: String
    public var userId: String
    public var kind: FavoriteKind
    public var targetId: String
    public var sortOrder: Double
    /// The folder it is filed in (another favorite of kind `.folder`), if any.
    public var folderId: String?
    /// A folder's name.
    public var name: String?
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let userId = row["user_id"]?.string, let targetId = row["target_id"]?.string,
              let kind = row["kind"]?.string.flatMap(FavoriteKind.init(rawValue:)) else { return nil }
        self.id = id
        self.userId = userId
        self.kind = kind
        self.targetId = targetId
        self.sortOrder = row["sort_order"]?.double ?? 0
        self.folderId = row["folder_id"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        self.name = row["name"]?.string
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// Following one reply thread (its top-level comment). Private to the follower.
public struct ThreadSubscription: Record {
    public static let entity = "thread_subscriptions"
    public let id: String
    public var userId: String
    public var commentId: String
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let userId = row["user_id"]?.string, let commentId = row["comment_id"]?.string else { return nil }
        self.id = id
        self.userId = userId
        self.commentId = commentId
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// A person's membership in a team.
public struct TeamMember: Record {
    public static let entity = "team_members"
    public let id: String
    public var teamId: String
    public var userId: String
    public var createdAt: Date
    /// `owner` or `member` (`server/src/teams.rs`).
    public var role: String
    public var isOwner: Bool { role == "owner" }

    public init?(row: Row) {
        guard let id = row["id"]?.string, let teamId = row["team_id"]?.string, let userId = row["user_id"]?.string else { return nil }
        self.id = id
        self.teamId = teamId
        self.userId = userId
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.role = row["role"]?.string ?? "member"
    }
}

/// One personal setting (`key`, a JSON `value`) that follows its owner to every device.
/// Private to them.
public struct UserPreference: Record {
    public static let entity = "user_preferences"
    public let id: String
    public var userId: String
    public var key: String
    public var value: JSON

    public init?(row: Row) {
        guard let id = row["id"]?.string, let userId = row["user_id"]?.string, let key = row["key"]?.string else { return nil }
        self.id = id
        self.userId = userId
        self.key = key
        self.value = row["value"] ?? .null
    }
}
