import Foundation

// Documents: pages with a Markdown body that live somewhere (nowhere, the workspace, a team, a
// project, an initiative or an issue), nest under each other, are shared with people and
// followed. The server owns the rules (server/src/documents.rs); these types decode its rows.

/// Where a top page lives, which decides who sees it.
public enum DocumentPlace: Hashable, Sendable {
    /// Private: its creator and the people it is shared with.
    case personal
    /// Everyone in the workspace but guests.
    case workspace
    case team(String)
    case project(String)
    case initiative(String)
    case issue(String)

    /// The columns that put a top page here (the others cleared).
    public var fields: Row {
        var r: Row = ["workspace": .bool(self == .workspace), "team_id": .null, "project_id": .null, "initiative_id": .null, "issue_id": .null]
        switch self {
        case .team(let id): r["team_id"] = .string(id)
        case .project(let id): r["project_id"] = .string(id)
        case .initiative(let id): r["initiative_id"] = .string(id)
        case .issue(let id): r["issue_id"] = .string(id)
        case .personal, .workspace: break
        }
        return r
    }

    /// The server's `location` for a top page here.
    public var location: String {
        switch self {
        case .personal: "personal"
        case .workspace: "workspace"
        case .team: "team"
        case .project: "project"
        case .initiative: "initiative"
        case .issue: "issue"
        }
    }

    init(row: Row) {
        if let t = row["team_id"]?.string { self = .team(t) }
        else if let p = row["project_id"]?.string { self = .project(p) }
        else if let i = row["initiative_id"]?.string { self = .initiative(i) }
        else if let i = row["issue_id"]?.string { self = .issue(i) }
        else if row["workspace"]?.bool == true || row["workspace"]?.double == 1 { self = .workspace }
        else { self = .personal }
    }
}

public enum DocumentAccess: String, CaseIterable, Sendable {
    case edit, view

    public var title: String {
        switch self {
        case .edit: "Can edit"
        case .view: "Can view"
        }
    }
}

/// Library tabs, including the workspace list in the Documents menu.
public enum DocumentsTab: String, CaseIterable, Sendable {
    case recent, mine, shared, workspace

    public var title: String {
        switch self {
        case .recent: "Recent"
        case .mine: "My documents"
        case .shared: "Shared with me"
        case .workspace: "Workspace"
        }
    }
}

public struct Document: Record {
    public static let entity = "documents"
    /// How deep pages nest: a top page and four levels of sub-pages (the server's `MAX_DEPTH`).
    public static let maxDepth = 5
    public let id: String
    public var title: String
    public var icon: String?
    public var color: String?
    /// Markdown.
    public var body: String
    /// The body is on the server but not in memory: `body` is empty and says nothing
    /// (`Workspace+Details.swift`).
    public var isTextMissing = false
    /// The page it sits under; nil for a top page.
    public var parentId: String?
    /// Where a top page lives (a sub-page's own columns are cleared: it lives with its top page).
    public var place: DocumentPlace
    public var sortOrder: Double
    public var creatorId: String?
    public var createdAt: Date
    public var updatedAt: Date
    public var updatedBy: String?
    /// The agents that made the page and last changed it, for those people (`AgentIdentity.swift`).
    public var agentId: String?
    public var updatedByAgentId: String?
    /// A team page's cycle (CYC-23, server/src/team_home.rs).
    public var cycleId: String?
    /// The body's revision on the server (`doc_collab.rs`); edits are merged against it.
    public var revision: Int

    public init?(row: Row) {
        guard let id = row["id"]?.string, let title = row["title"]?.string else { return nil }
        self.revision = row["revision"]?.int ?? 0
        self.id = id
        self.title = title
        self.icon = row["icon"]?.string
        self.color = row["color"]?.string
        self.body = row["body"]?.string ?? ""
        self.isTextMissing = row["body_ref"] != nil
        self.parentId = row["parent_id"]?.string
        self.place = DocumentPlace(row: row)
        self.cycleId = row["cycle_id"]?.string
        self.sortOrder = row["sort_order"]?.double ?? 0
        self.creatorId = Shared.id(row["creator_id"])
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.updatedAt = Dates.parse(row["updated_at"]?.string) ?? createdAt
        self.updatedBy = row["updated_by"]?.string
        self.agentId = row["agent_id"]?.string
        self.updatedByAgentId = row["updated_by_agent_id"]?.string
    }
}

/// A page shared with one person.
public struct DocumentShare: Record {
    public static let entity = "document_shares"
    public let id: String
    public var documentId: String
    public var userId: String
    public var access: DocumentAccess
    public var creatorId: String?
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let doc = row["document_id"]?.string, let user = row["user_id"]?.string else { return nil }
        self.id = id
        self.documentId = doc
        self.userId = user
        self.access = row["access"]?.string.flatMap(DocumentAccess.init(rawValue:)) ?? .edit
        self.creatorId = row["creator_id"]?.string
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

/// Someone following a page.
public struct DocumentSubscription: Record {
    public static let entity = "document_subscriptions"
    public let id: String
    public var documentId: String
    public var userId: String
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let doc = row["document_id"]?.string, let user = row["user_id"]?.string else { return nil }
        self.id = id
        self.documentId = doc
        self.userId = user
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}
