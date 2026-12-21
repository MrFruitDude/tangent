import Foundation

/// Issue fields a template presets (`templates.fields`, and each child's). Unset fields leave
/// the composer's value alone.
public struct IssuePresets: Hashable, Sendable {
    public var stateId: String?
    public var priority: Int?
    public var assigneeId: String?
    /// The agent the issue is delegated to (ISS-47): an installed agent that can work in the team.
    public var delegateId: String?
    public var labelIds: [String]?
    public var projectId: String?
    public var milestoneId: String?
    public var cycleId: String?
    public var estimate: Int?
    public var dueDate: String?

    public init() {}

    public init(json: JSON?) {
        let o = json?.object ?? [:]
        stateId = o["state_id"]?.string
        priority = o["priority"]?.int
        assigneeId = o["assignee_id"]?.string
        delegateId = o["delegate_id"]?.string
        labelIds = o["label_ids"]?.array?.compactMap(\.string)
        projectId = o["project_id"]?.string
        milestoneId = o["milestone_id"]?.string
        cycleId = o["cycle_id"]?.string
        estimate = o["estimate"]?.int
        dueDate = o["due_date"]?.string
    }

    /// The `fields` object stored on the template.
    public var json: JSON {
        var o: [String: JSON] = [:]
        if let stateId { o["state_id"] = .string(stateId) }
        if let priority { o["priority"] = .from(priority) }
        if let assigneeId { o["assignee_id"] = .string(assigneeId) }
        if let delegateId { o["delegate_id"] = .string(delegateId) }
        if let labelIds, !labelIds.isEmpty { o["label_ids"] = .from(labelIds) }
        if let projectId { o["project_id"] = .string(projectId) }
        if let milestoneId { o["milestone_id"] = .string(milestoneId) }
        if let cycleId { o["cycle_id"] = .string(cycleId) }
        if let estimate { o["estimate"] = .from(estimate) }
        if let dueDate { o["due_date"] = .string(dueDate) }
        return .object(o)
    }

    public var isEmpty: Bool { json.object?.isEmpty ?? true }
}

/// A sub-issue a template creates with its issue.
public struct TemplateChild: Hashable, Sendable {
    public var title: String
    public var description: String
    public var fields: IssuePresets

    public init(title: String, description: String = "", fields: IssuePresets = IssuePresets()) {
        self.title = title
        self.description = description
        self.fields = fields
    }

    init?(json: JSON) {
        guard let o = json.object, let title = o["title"]?.string else { return nil }
        self.init(title: title, description: o["description"]?.string ?? "", fields: IssuePresets(json: o["fields"]))
    }

    public var json: JSON {
        var o: [String: JSON] = ["title": .string(title)]
        if !description.isEmpty { o["description"] = .string(description) }
        if !fields.isEmpty { o["fields"] = fields.json }
        return .object(o)
    }
}

/// One input of a form template.
public struct FormInput: Hashable, Sendable, Identifiable {
    public enum Kind: String, CaseIterable, Sendable {
        case text, textarea, dropdown, checkboxes, date, upload, instructions
        public var title: String {
            switch self {
            case .text: "Short text"
            case .textarea: "Long text"
            case .dropdown: "Dropdown"
            case .checkboxes: "Checkboxes"
            case .date: "Date"
            case .upload: "File upload"
            case .instructions: "Instructions"
            }
        }
        /// Files are attached to the issue; they never fill an issue field.
        public var canFillField: Bool { self != .instructions && self != .upload }
    }

    /// Issue fields an input may fill (`maps_to`).
    public enum Target: String, CaseIterable, Sendable {
        case title, description, priority, labels = "label_ids", dueDate = "due_date", estimate
        /// A customer's name or domain (text or dropdown). An Ask records a request on that customer.
        case customer
    }

    public var id: String
    public var label: String
    public var kind: Kind
    public var required: Bool
    public var options: [String]
    public var mapsTo: Target?
    public var help: String?

    public init(id: String, label: String, kind: Kind, required: Bool = false, options: [String] = [], mapsTo: Target? = nil, help: String? = nil) {
        self.id = id
        self.label = label
        self.kind = kind
        self.required = required
        self.options = options
        self.mapsTo = mapsTo
        self.help = help
    }

    init?(json: JSON) {
        guard let o = json.object, let id = o["id"]?.string, let kind = o["type"]?.string.flatMap(Kind.init(rawValue:)) else { return nil }
        self.init(id: id, label: o["label"]?.string ?? "", kind: kind, required: o["required"]?.bool ?? false,
                  options: o["options"]?.array?.compactMap(\.string) ?? [], mapsTo: o["maps_to"]?.string.flatMap(Target.init(rawValue:)),
                  help: o["help"]?.string)
    }

    public var json: JSON {
        var o: [String: JSON] = ["id": .string(id), "label": .string(label), "type": .string(kind.rawValue)]
        if required { o["required"] = true }
        if !options.isEmpty { o["options"] = .from(options) }
        if let mapsTo { o["maps_to"] = .string(mapsTo.rawValue) }
        if let help, !help.isEmpty { o["help"] = .string(help) }
        return .object(o)
    }

    /// Instructions are text for the person filing; everything else takes an answer.
    public var takesAnswer: Bool { kind != .instructions }
}

/// A reusable issue preset (`templates`): workspace-wide (`teamId` nil) or one team's.
public struct IssueTemplate: Record {
    public static let entity = "templates"
    public let id: String
    public var name: String
    public var summary: String?
    public var teamId: String?
    public var isForm: Bool
    public var title: String?
    /// Starter description. `{{…}}` marks placeholder text (`Placeholders`).
    public var body: String
    public var fields: IssuePresets
    public var children: [TemplateChild]
    public var form: [FormInput]
    public var sortOrder: Double
    public var creatorId: String?
    public var updatedAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.name = name
        self.summary = row["description"]?.string
        self.teamId = row["team_id"]?.string
        self.isForm = row["kind"]?.string == "form"
        self.title = row["title"]?.string
        self.body = row["body"]?.string ?? ""
        self.fields = IssuePresets(json: row["fields"])
        self.children = row["children"]?.array?.compactMap(TemplateChild.init(json:)) ?? []
        self.form = row["form"]?.array?.compactMap(FormInput.init(json:)) ?? []
        self.sortOrder = row["sort_order"]?.double ?? 0
        self.creatorId = row["creator_id"]?.string
        self.updatedAt = Dates.parse(row["updated_at"]?.string) ?? Date()
    }
}

/// One of my drafts (`drafts`): an issue saved for later, or an unsent comment on an issue.
public struct Draft: Record {
    public static let entity = "drafts"
    public enum Kind: String, Sendable { case issue, comment }
    public let id: String
    public var userId: String?
    public var kind: Kind
    public var teamId: String?
    public var issueId: String?
    /// The thread a reply draft answers.
    public var parentId: String?
    public var title: String
    public var body: String
    /// The composer's other fields (`IssueFields.json`).
    public var fields: JSON
    public var createdAt: Date
    public var updatedAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let kind = row["kind"]?.string.flatMap(Kind.init(rawValue:)) else { return nil }
        self.id = id
        self.userId = row["user_id"]?.string
        self.kind = kind
        self.teamId = row["team_id"]?.string
        self.issueId = row["issue_id"]?.string
        self.parentId = row["parent_id"]?.string
        self.title = row["title"]?.string ?? ""
        self.body = row["body"]?.string ?? ""
        self.fields = row["fields"] ?? .object([:])
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.updatedAt = Dates.parse(row["updated_at"]?.string) ?? createdAt
    }

    /// Days a draft is kept after its last edit (`server/src/schema.rs`, DRAFT_EXPIRY_DAYS).
    public static let expiryDays = 183

    public func expires(now: Date = Date()) -> Date { updatedAt.addingTimeInterval(Double(Self.expiryDays) * 86_400) }
}

/// Where an issue came in (`issues.source`, every value of the server's `ISSUE_SOURCES`).
public enum IssueSource: String, CaseIterable, Sendable {
    case app, link, form, api, mcp, inbound, email, github, slack
    case `import`, zendesk, intercom, front, jira

    public var title: String {
        switch self {
        case .app: "In the app"
        case .link: "New-issue link"
        case .form: "Form"
        case .api: "API"
        case .mcp: "MCP"
        case .inbound: "Inbound"
        case .email: "Email"
        case .github: "GitHub"
        case .slack: "Slack"
        case .import: "Import"
        case .zendesk: "Zendesk"
        case .intercom: "Intercom"
        case .front: "Front"
        case .jira: "Jira"
        }
    }
}
