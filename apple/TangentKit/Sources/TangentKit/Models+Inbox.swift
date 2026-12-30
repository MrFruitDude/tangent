import Foundation

/// A user following an issue. One per (issue, user).
public struct IssueSubscription: Record {
    public static let entity = "issue_subscriptions"
    public let id: String
    public var issueId: String
    public var userId: String
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let issueId = row["issue_id"]?.string, let userId = Shared.id(row["user_id"]) else { return nil }
        self.id = id
        self.issueId = issueId
        self.userId = userId
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }
}

public enum NotificationKind: String, CaseIterable, Sendable {
    case assigned, mention, comment, status, priority, unknown
    /// App install requests (`server/src/compat/apps.rs`): to admins, and the decision back.
    case appRequest = "app_request", appRequestApproved = "app_request_approved", appRequestDeclined = "app_request_declined"
    // Projects you follow, and updates (server/src/project_updates.rs).
    case projectIssue = "project_issue"
    case projectDescription = "project_description"
    /// A page was added to a project I follow (server/src/team_home.rs, INBOX-29).
    case projectDocument = "project_document"
    case projectClosed = "project_closed"
    case projectUpdate = "project_update"
    case updateComment = "update_comment"
    case updateMention = "update_mention"
    case updateReminder = "update_reminder"
    /// A personal reminder came due (`server/src/reminders.rs`).
    case reminder
    // Initiatives and discussion threads (server/src/initiatives.rs).
    case initiativeUpdate = "initiative_update"
    case initiativeUpdateComment = "initiative_update_comment"
    case initiativeUpdateMention = "initiative_update_mention"
    case initiativeUpdateReminder = "initiative_update_reminder"
    case initiativeOwner = "initiative_owner"
    case discussionComment = "discussion_comment"
    case discussionMention = "discussion_mention"
    /// A finished issue you created was archived by its team's auto-archive (`server/src/lifecycle.rs`).
    case autoArchived = "auto_archived"
    /// A closed project you lead was archived by its lead team's auto-archive (`server/src/projects.rs`).
    case projectAutoArchived = "project_auto_archived"
    /// A new issue landed in the triage of a team I am on duty for (`server/src/rules.rs`).
    case triageDuty = "triage_duty"
    /// An issue was shared with you from a team you are not in (`IssueSharing.swift`, TEAM-17).
    case issueShared = "issue_shared"
    /// An issue entered a view I follow, or was closed in it (`server/src/saved_views.rs`).
    case viewEntered = "view_entered", viewClosed = "view_closed"
    // Pages (server/src/documents.rs): a comment, a big edit, a mention, a share.
    case documentComment = "document_comment", documentEdit = "document_edit", documentMention = "document_mention", documentShare = "document_share"

    /// About a page.
    public var isDocumentKind: Bool { [.documentComment, .documentEdit, .documentMention, .documentShare].contains(self) }
    /// A project entered a project view I follow, or one in it changed (`server/src/project_views.rs`).
    case projectViewEntered = "project_view_entered", projectViewChanged = "project_view_changed"
    /// An admin's workspace announcement (`server/src/workspace.rs`, TEAM-05).
    case announcement
    /// A webhook I created was turned off after failing for a while (`server/src/compat/webhook_streams.rs`).
    case webhookDisabled = "webhook_disabled"
    /// A run of an automation I own or started failed (`server/src/automations/runs.rs`, AUTO-27).
    case automationRunFailed = "automation_run_failed"
    case codingInput = "coding_input"
    /// My agents need me: a question, a result, or one that stopped or never started (`server/src/agent_apps/board/inbox.rs`).
    case agentWork = "agent_work"
    // Customer requests (server/src/customers.rs): a new request on what I follow, and news
    // from customer pages I follow.
    case customerRequest = "customer_request", customerRequestAdded = "customer_request_added"
    case customerRequestImportant = "customer_request_important"
    case customerRequestCompleted = "customer_request_completed", customerRequestCanceled = "customer_request_canceled"
    // Pull request activity in Reviews (server/src/reviews.rs).
    case prReviewRequested = "pr_review_requested", prTeamReviewRequested = "pr_team_review_requested"
    case prComment = "pr_comment", prReview = "pr_review", prChecks = "pr_checks", prQueue = "pr_queue"
    /// A scheduled summary of the updates I follow (`server/src/pulse.rs`, INBOX-23).
    case pulseDigest = "pulse_digest"

    /// About a pull request in Reviews.
    public var isPullRequestKind: Bool { [.prReviewRequested, .prTeamReviewRequested, .prComment, .prReview, .prChecks, .prQueue].contains(self) }

    /// About a customer request.
    public var isCustomerKind: Bool { [.customerRequest, .customerRequestAdded, .customerRequestImportant, .customerRequestCompleted, .customerRequestCanceled].contains(self) }

    /// About a project or one of its updates rather than an issue.
    public var isProjectKind: Bool {
        switch self {
        case .projectDescription, .projectClosed, .projectAutoArchived, .projectUpdate, .updateComment, .updateMention, .updateReminder,
             .initiativeUpdate, .initiativeUpdateComment, .initiativeUpdateMention, .initiativeUpdateReminder, .initiativeOwner,
             .discussionComment, .discussionMention, .projectViewEntered, .projectViewChanged: true
        default: false
        }
    }

    public var title: String {
        switch self {
        case .projectIssue: "New issue in a project"
        case .projectDescription: "Project description edited"
        case .projectDocument: "Page added to a project"
        case .projectClosed: "Project closed"
        case .projectUpdate: "New project update"
        case .updateComment: "Comment on an update"
        case .updateMention: "Mentioned you in an update"
        case .updateReminder: "Project update due"
        case .reminder: "Reminder"
        case .initiativeUpdate: "New initiative update"
        case .initiativeUpdateComment: "Comment on an initiative update"
        case .initiativeUpdateMention: "Mentioned you in an initiative update"
        case .initiativeUpdateReminder: "Initiative update due"
        case .initiativeOwner: "You own an initiative"
        case .discussionComment: "New comment in a discussion"
        case .discussionMention: "Mentioned you in a discussion"
        case .autoArchived: "Issue archived"
        case .projectAutoArchived: "Project archived"
        case .triageDuty: "New issue in triage"
        case .issueShared: "Shared an issue with you"
        case .viewEntered: "Added to a view you follow"
        case .viewClosed: "Closed in a view you follow"
        case .documentComment: "New comment on a page"
        case .documentEdit: "Page edited"
        case .documentMention: "Mentioned you in a page"
        case .documentShare: "Shared a page with you"
        case .projectViewEntered: "Project added to a view you follow"
        case .projectViewChanged: "Project changed in a view you follow"
        case .announcement: "Announcement"
        case .agentWork: "Your agents need you"
        case .webhookDisabled: "Webhook turned off"
        case .automationRunFailed: "Automation run failed"
        case .codingInput: "Tangent Code needs your input"
        case .customerRequest: "New customer request"
        case .customerRequestAdded: "Customer request added"
        case .customerRequestImportant: "Customer request marked important"
        case .customerRequestCompleted: "Customer request completed"
        case .customerRequestCanceled: "Customer request canceled"
        case .assigned: "Assigned to you"
        case .mention: "Mentioned you"
        case .comment: "New comment"
        case .status: "Status changed"
        case .priority: "Priority changed"
        case .unknown: "Update"
        case .prReviewRequested: "Review requested"
        case .prTeamReviewRequested: "Review requested from your team"
        case .prComment: "New comment on a pull request"
        case .prReview: "New review"
        case .prChecks: "Checks failed"
        case .prQueue: "Merge queue"
        case .appRequest: "App request"
        case .appRequestApproved: "App approved"
        case .appRequestDeclined: "App declined"
        case .pulseDigest: "Update summary"
        }
    }
}

/// An inbox item. The server creates them; only their recipient ever receives them.
public struct InboxNotification: Record {
    public static let entity = "notifications"
    public let id: String
    public var userId: String
    public var actorId: String?
    /// The actor's agent that did it (`AgentIdentity.swift`).
    public var agentId: String?
    public var kind: NotificationKind
    public var issueId: String?
    public var commentId: String?
    public var projectId: String?
    public var projectUpdateId: String?
    /// The initiative or initiative update it is about (`server/src/initiatives.rs`).
    public var initiativeId: String?
    public var initiativeUpdateId: String?
    /// The page it is about (`server/src/documents.rs`).
    public var documentId: String?
    /// Kind-specific details: `status` has `from_state_id`/`to_state_id`, `priority` has `from`/`to`.
    public var data: Row
    public var createdAt: Date
    public var readAt: Date?
    public var snoozedUntil: Date?
    public var deletedAt: Date?

    public init?(row: Row) {
        guard let id = row["id"]?.string, let userId = row["user_id"]?.string else { return nil }
        self.id = id
        self.userId = userId
        self.actorId = row["actor_id"]?.string
        self.agentId = row["agent_id"]?.string
        self.kind = row["kind"]?.string.flatMap(NotificationKind.init(rawValue:)) ?? .unknown
        self.issueId = row["issue_id"]?.string
        self.commentId = row["comment_id"]?.string
        self.projectId = row["project_id"]?.string
        self.projectUpdateId = row["project_update_id"]?.string
        self.initiativeId = row["initiative_id"]?.string
        self.initiativeUpdateId = row["initiative_update_id"]?.string
        self.documentId = row["document_id"]?.string
        self.data = row["data"]?.object ?? [:]
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.readAt = Dates.parse(row["read_at"]?.string)
        self.snoozedUntil = Dates.parse(row["snoozed_until"]?.string)
        self.deletedAt = Dates.parse(row["deleted_at"]?.string)
    }

    /// Whose doing it was, as `InboxActor.id`.
    public var actorKey: String { agentId ?? actorId ?? InboxActor.serverId }

    public var isUnread: Bool { readAt == nil }
    public func isSnoozed(at now: Date = Date()) -> Bool { snoozedUntil.map { $0 > now } ?? false }
}

public enum AttachmentKind: String, CaseIterable, Sendable {
    case file, link
    case pullRequest = "pull_request"
    /// A commit whose message named the issue (`server/src/codehost.rs`).
    case commit
}

/// A file, link or pull request listed on an issue.
public struct Attachment: Record {
    public static let entity = "attachments"
    public let id: String
    public var issueId: String
    public var kind: AttachmentKind
    public var title: String?
    public var subtitle: String?
    /// For files, the server-relative `/api/files/<id>`.
    public var url: String?
    public var fileId: String?
    public var metadata: Row
    public var creatorId: String?
    public var createdAt: Date
    /// The product an external link points into (`zendesk`, `intercom`, …); the server derives
    /// it from the URL when the writer gives none (see `LinkSource`).
    public var source: String?
    /// The record's id in that product; unique per issue and source.
    public var externalId: String?

    public init?(row: Row) {
        guard let id = row["id"]?.string, let issueId = row["issue_id"]?.string,
              let kind = row["kind"]?.string.flatMap(AttachmentKind.init(rawValue:)) else { return nil }
        self.id = id
        self.issueId = issueId
        self.kind = kind
        self.title = row["title"]?.string
        self.subtitle = row["subtitle"]?.string
        self.url = row["url"]?.string
        self.fileId = row["file_id"]?.string
        self.metadata = row["metadata"]?.object ?? [:]
        self.creatorId = row["creator_id"]?.string
        self.createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
        self.source = row["source"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        self.externalId = row["external_id"]?.string
    }

    /// A pull request's state: draft, open, review_requested, approved, merged or closed.
    public var prState: String? { metadata["state"]?.string }
    /// True when the PR names the issue with a closing keyword ("fixes TNG-12").
    public var closesIssue: Bool { metadata["link"]?.string == "closes" }
    public var prNumber: Int? { metadata["number"]?.int }
}

/// People mentions inside Markdown: `[@Name](tangent://user/<id>)`. The server parses the same
/// syntax to subscribe and notify mentioned users.
public enum Mention {
    public static let prefix = "tangent://user/"

    /// The Markdown for mentioning a user.
    public static func markdown(name: String, userId: String) -> String {
        let safe = name.replacingOccurrences(of: "[", with: "(").replacingOccurrences(of: "]", with: ")")
        return "[@\(safe)](\(prefix)\(userId))"
    }

    /// The user id a link target points at, if it is a mention link.
    public static func userId(fromLink url: String) -> String? {
        guard url.hasPrefix(prefix) else { return nil }
        let id = String(url.dropFirst(prefix.count))
        return id.isEmpty ? nil : id
    }

    /// User ids mentioned in Markdown, in order of first appearance, ignoring code.
    public static func userIds(in markdown: String) -> [String] {
        var out: [String] = []
        var fenced = false
        for line in markdown.split(separator: "\n", omittingEmptySubsequences: false) {
            let t = line.drop { $0 == " " || $0 == "\t" }
            if t.hasPrefix("```") || t.hasPrefix("~~~") { fenced.toggle(); continue }
            if fenced { continue }
            for (i, piece) in line.split(separator: "`", omittingEmptySubsequences: false).enumerated() where i % 2 == 0 {
                scan(Substring(piece), into: &out)
            }
        }
        return out
    }

    private static func scan(_ text: Substring, into out: inout [String]) {
        let needle = "](" + prefix
        var rest = text[...]
        while let r = rest.range(of: needle) {
            defer { rest = rest[r.upperBound...] }
            guard let open = text[..<r.lowerBound].lastIndex(of: "["),
                  text[text.index(after: open)..<r.lowerBound].hasPrefix("@") else { continue }
            let tail = rest[r.upperBound...]
            guard let close = tail.firstIndex(of: ")") else { continue }
            let id = String(tail[..<close])
            let valid = !id.isEmpty && id.count <= 64 && id.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-" || $0 == "_") }
            if valid && !out.contains(id) { out.append(id) }
        }
    }
}

/// A file stored on the server by `SyncEngine.upload`.
public struct UploadedFile: Codable, Hashable, Sendable {
    public var id: String
    /// Server-relative, e.g. `/api/files/<id>`.
    public var url: String
    public var sha256: String
    public var size: Int
    public var contentType: String
    public var filename: String

    enum CodingKeys: String, CodingKey {
        case id, url, sha256, size, filename
        case contentType = "content_type"
    }

    public var isMedia: Bool { ["image/", "video/", "audio/"].contains { contentType.hasPrefix($0) } }

    /// How a description or comment embeds this file: an image (or video/audio) inline, any
    /// other file as a link.
    public var markdown: String {
        let label = filename.replacingOccurrences(of: "]", with: ")")
        return isMedia ? "![\(label)](\(url))" : "[\(label)](\(url))"
    }
}


/// A GitHub App installation the connector has seen (read-only; GitHub creates and changes it).
public struct GitHubInstallation: Record {
    public static let entity = "github_installations"
    public let id: String
    public var installationId: Int
    public var accountLogin: String
    public var accountType: String
    /// `all` or `selected`.
    public var repositorySelection: String
    public var repositories: [String]
    public var suspended: Bool

    public init?(row: Row) {
        guard let id = row["id"]?.string, let login = row["account_login"]?.string else { return nil }
        self.id = id
        self.installationId = row["installation_id"]?.int ?? 0
        self.accountLogin = login
        self.accountType = row["account_type"]?.string ?? "Organization"
        self.repositorySelection = row["repository_selection"]?.string ?? "all"
        self.repositories = row["repositories"]?.array?.compactMap { $0.object?["full_name"]?.string } ?? []
        self.suspended = (row["suspended_at"]?.string).map { !$0.isEmpty } ?? false
    }
}

/// An inbound address for a team (`POST /api/inbound/<token>`). The server only shows the
/// token once, when it is created.
public struct InboundToken: Codable, Hashable, Sendable, Identifiable {
    public var id: String
    public var teamId: String
    public var teamKey: String?
    public var label: String?
    public var createdAt: String?
    public var lastUsedAt: String?
    /// Only on creation.
    public var token: String?
    public var url: String?
    /// The email local part: mail to `<alias>@<intake domain>` files issues here too.
    public var emailAlias: String?
    /// The full email address, when the server has an intake domain.
    public var emailAddress: String?
    /// Presets every issue filed through this address gets (a per-template address).
    public var template: InboundPresets?
    /// Whether vendor adapters must sign their deliveries for this address.
    public var signed: Bool?
    public var allQuietRegion: String?

    public init(id: String, teamId: String, teamKey: String? = nil, label: String? = nil, emailAlias: String? = nil, emailAddress: String? = nil, template: InboundPresets? = nil) {
        self.id = id
        self.teamId = teamId
        self.teamKey = teamKey
        self.label = label
        self.emailAlias = emailAlias
        self.emailAddress = emailAddress
        self.template = template
    }

    enum CodingKeys: String, CodingKey {
        case id, label, token, url, template, signed
        case allQuietRegion = "allquiet_region"
        case teamId = "team_id", teamKey = "team_key", createdAt = "created_at", lastUsedAt = "last_used_at"
        case emailAlias = "email_alias", emailAddress = "email_address"
    }

    /// Where mail goes: the full address, or the alias with the domain still to be set.
    public var emailDisplay: String? {
        if let emailAddress, !emailAddress.isEmpty { return emailAddress }
        if let emailAlias, !emailAlias.isEmpty { return "\(emailAlias)@…" }
        return nil
    }
}

/// An inbound address's issue presets (`template` on the server): a title prefix, labels,
/// priority, assignee (email) and project. The delivery's own values win; labels combine.
public struct InboundPresets: Codable, Hashable, Sendable {
    public var titlePrefix: String?
    public var labels: [String]?
    public var priority: Priority?
    public var assignee: String?
    public var project: String?

    public init(titlePrefix: String? = nil, labels: [String]? = nil, priority: Priority? = nil, assignee: String? = nil, project: String? = nil) {
        self.titlePrefix = titlePrefix
        self.labels = labels
        self.priority = priority
        self.assignee = assignee
        self.project = project
    }

    enum CodingKeys: String, CodingKey {
        case labels, priority, assignee, project
        case titlePrefix = "title_prefix"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        titlePrefix = try c.decodeIfPresent(String.self, forKey: .titlePrefix)
        labels = try c.decodeIfPresent([String].self, forKey: .labels)
        assignee = try c.decodeIfPresent(String.self, forKey: .assignee)
        project = try c.decodeIfPresent(String.self, forKey: .project)
        // The server accepts a number (0-4) or a name ("high").
        if let n = try? c.decodeIfPresent(Int.self, forKey: .priority) {
            priority = Priority(rawValue: n)
        } else if let name = try? c.decodeIfPresent(String.self, forKey: .priority) {
            priority = Priority.allCases.first { $0.title.lowercased() == name.lowercased() || ($0 == .none && name.lowercased() == "none") }
        } else {
            priority = nil
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encodeIfPresent(titlePrefix, forKey: .titlePrefix)
        if let labels, !labels.isEmpty { try c.encode(labels, forKey: .labels) }
        try c.encodeIfPresent(priority?.rawValue, forKey: .priority)
        try c.encodeIfPresent(assignee, forKey: .assignee)
        try c.encodeIfPresent(project, forKey: .project)
    }

    public var isEmpty: Bool { summary.isEmpty }

    /// One line for settings, e.g. `Prefix "[Email] " · Bug, Customer · High`.
    public var summary: String {
        var parts: [String] = []
        if let titlePrefix, !titlePrefix.isEmpty { parts.append("Prefix \"\(titlePrefix)\"") }
        if let labels, !labels.isEmpty { parts.append(labels.joined(separator: ", ")) }
        if let priority, priority != .none { parts.append(priority.title) }
        if let assignee, !assignee.isEmpty { parts.append("to \(assignee)") }
        if let project, !project.isEmpty { parts.append(project) }
        return parts.joined(separator: " · ")
    }
}
