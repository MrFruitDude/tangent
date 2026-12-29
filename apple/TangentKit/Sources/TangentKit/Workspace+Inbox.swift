import Foundation

// The inbox's list (INBOX-06/07/08/28): the Priority tab, the quick filter, the actor filter,
// display options and the badge count, plus personal reminders (INBOX-10).

/// A notification property the inbox rows can show (display options).
public enum InboxField: String, CaseIterable, Codable, Sendable {
    case identifier, status, priority, assignee, project, time

    public var title: String {
        switch self {
        case .identifier: "ID"
        case .status: "Status"
        case .priority: "Priority"
        case .assignee: "Assignee"
        case .project: "Project"
        case .time: "Time"
        }
    }
}

/// How the inbox list groups notifications.
public enum InboxGrouping: String, CaseIterable, Codable, Sendable {
    /// One row per notification.
    case none
    /// One row per issue or project: the newest, with how many more there are.
    case issue
    /// Sections per notification type.
    case kind
    /// Sections per team.
    case team

    public var title: String {
        switch self {
        case .none: "No grouping"
        case .issue: "Issue"
        case .kind: "Type"
        case .team: "Team"
        }
    }
}

/// What the app icon's badge counts.
public enum InboxBadge: String, CaseIterable, Codable, Sendable {
    case all, priority

    public var title: String { self == .all ? "All unread" : "Priority unread" }
}

public enum InboxTab: String, CaseIterable, Sendable {
    case all, priority
    public var title: String { self == .all ? "All" : "Priority" }
}

/// My inbox display options. Synced to every device as the `inbox` user preference.
public struct InboxOptions: Codable, Equatable, Sendable {
    public var fields: Set<InboxField> = [.identifier, .status, .time]
    public var grouping: InboxGrouping = .none
    public var unreadFirst = false
    public var showSnoozed = false
    public var badge: InboxBadge = .all
    public var priorityTab = true
    /// The notification kinds the Priority tab collects.
    public var priorityKinds: Set<NotificationKind> = InboxOptions.defaultPriorityKinds

    public static let defaultPriorityKinds: Set<NotificationKind> = [.assigned, .mention, .updateMention, .reminder, .updateReminder, .appRequest]

    /// The kinds a person can choose from for the Priority tab, in menu order.
    public static let choosableKinds: [NotificationKind] = [
        .assigned, .mention, .comment, .status, .priority, .reminder,
        .projectIssue, .projectDescription, .projectDocument, .projectClosed, .projectUpdate, .updateComment, .updateMention, .updateReminder, .appRequest,
    ]

    public init() {}

    enum CodingKeys: String, CodingKey {
        case fields, grouping, badge
        case unreadFirst = "unread_first", showSnoozed = "show_snoozed", priorityTab = "priority_tab", priorityKinds = "priority_kinds"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        if let v = try? c.decodeIfPresent([String].self, forKey: .fields) { fields = Set(v.compactMap(InboxField.init(rawValue:))) }
        if let v = try? c.decodeIfPresent(String.self, forKey: .grouping), let g = InboxGrouping(rawValue: v) { grouping = g }
        if let v = try? c.decodeIfPresent(Bool.self, forKey: .unreadFirst) { unreadFirst = v }
        if let v = try? c.decodeIfPresent(Bool.self, forKey: .showSnoozed) { showSnoozed = v }
        if let v = try? c.decodeIfPresent(String.self, forKey: .badge), let b = InboxBadge(rawValue: v) { badge = b }
        if let v = try? c.decodeIfPresent(Bool.self, forKey: .priorityTab) { priorityTab = v }
        if let v = try? c.decodeIfPresent([String].self, forKey: .priorityKinds) {
            priorityKinds = Set(v.compactMap(NotificationKind.init(rawValue:)).filter { $0 != .unknown })
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(fields.map(\.rawValue).sorted(), forKey: .fields)
        try c.encode(grouping.rawValue, forKey: .grouping)
        try c.encode(unreadFirst, forKey: .unreadFirst)
        try c.encode(showSnoozed, forKey: .showSnoozed)
        try c.encode(badge.rawValue, forKey: .badge)
        try c.encode(priorityTab, forKey: .priorityTab)
        try c.encode(priorityKinds.map(\.rawValue).sorted(), forKey: .priorityKinds)
    }
}

/// One row of the inbox list: a notification, and with grouping by issue the older ones on the
/// same issue or project folded under it.
public struct InboxEntry: Identifiable, Sendable {
    public var notification: InboxNotification
    public var folded: [String] = []
    public var id: String { notification.id }
    /// Every notification this row stands for (acting on the row acts on all of them).
    public var ids: [String] { [notification.id] + folded }
}

public struct InboxSection: Identifiable, Sendable {
    public var id: String
    /// nil: the list has no section headers.
    public var title: String?
    public var entries: [InboxEntry]
}

/// Someone (or the server, `userId` nil) whose actions sent me notifications. An agent is its
/// own actor, apart from the person it works for.
public struct InboxActor: Identifiable, Hashable, Sendable {
    public var userId: String?
    public var agentId: String?
    public var name: String
    public var count: Int
    public var id: String { agentId ?? userId ?? InboxActor.serverId }
    public static let serverId = "server"
}

/// A personal reminder about an issue, project, page or initiative. Only its owner ever
/// receives it.
public struct Reminder: Record {
    public static let entity = "reminders"
    public let id: String
    public var userId: String
    public var issueId: String?
    public var projectId: String?
    public var documentId: String?
    public var initiativeId: String?
    public var remindAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let userId = row["user_id"]?.string, let at = Dates.parse(row["remind_at"]?.string) else { return nil }
        self.id = id
        self.userId = userId
        self.issueId = row["issue_id"]?.string
        self.projectId = row["project_id"]?.string
        self.documentId = row["document_id"]?.string
        self.initiativeId = row["initiative_id"]?.string
        self.remindAt = at
    }
}

/// What a reminder is about.
public enum ReminderTarget: Hashable, Sendable {
    case issue(String), project(String), document(String), initiative(String)
    var column: (String, String) {
        switch self {
        case .issue(let id): ("issue_id", id)
        case .project(let id): ("project_id", id)
        case .document(let id): ("document_id", id)
        case .initiative(let id): ("initiative_id", id)
        }
    }
}

extension InboxNotification {
    /// When it arrived, or came back from a snooze (`data.woke_at`, set by the server).
    public var listedAt: Date { Dates.parse(data["woke_at"]?.string) ?? createdAt }
}

extension Workspace {
    private func iid() -> String { UUID().uuidString.lowercased() }

    // MARK: Options

    /// The `user_preferences` key of my inbox display options.
    public static let inboxOptionsKey = "inbox"

    private var myInboxRow: UserPreference? {
        guard let me = meId else { return nil }
        return userPreferences.values.first { $0.userId == me && $0.key == Self.inboxOptionsKey }
    }

    /// My inbox display options (the defaults until I change one).
    public var inboxOptions: InboxOptions {
        guard let row = myInboxRow, row.value != .null,
              let o = try? JSONCoding.decoder.decode(InboxOptions.self, from: JSONCoding.encode(row.value)) else { return InboxOptions() }
        return o
    }

    /// Saves my inbox display options to my synced settings row (created on first change).
    public func setInboxOptions(_ options: InboxOptions) {
        guard let me = meId, let value = try? JSONCoding.decoder.decode(JSON.self, from: JSONCoding.encode(options)) else { return }
        if let row = myInboxRow {
            submit([Mutation(entity: UserPreference.entity, id: row.id, kind: "update", data: ["value": value])])
        } else {
            let id = iid()
            submit([Mutation(entity: UserPreference.entity, id: id, kind: "create", data: ["key": .string(Self.inboxOptionsKey), "value": value])])
            patchLocal(entity: UserPreference.entity, id: id, ["user_id": .string(me)])
        }
    }

    public func updateInboxOptions(_ change: (inout InboxOptions) -> Void) {
        var o = inboxOptions
        change(&o)
        setInboxOptions(o)
    }

    // MARK: Listing

    public func isPriority(_ n: InboxNotification, options: InboxOptions? = nil) -> Bool {
        (options ?? inboxOptions).priorityKinds.contains(n.kind)
    }

    /// The words a quick filter looks in: the issue's title and identifier, the notification
    /// type, the assignee, the team, the project and the priority.
    public func inboxSearchText(_ n: InboxNotification) -> String {
        var parts: [String] = [n.kind.title]
        if let issue = n.issueId.flatMap({ issues[$0] }) {
            parts.append(issue.title)
            parts.append(identifier(issue))
            if let a = issue.assigneeId.flatMap({ users[$0]?.name }) { parts.append(a) }
            if let t = teams[issue.teamId] { parts.append(t.name); parts.append(t.key) }
            if let p = issue.projectId.flatMap({ projects[$0]?.name }) { parts.append(p) }
            parts.append(issue.priority.title)
        }
        if let p = n.projectId.flatMap({ projects[$0] }) {
            parts.append(p.name)
            for t in p.teamIds { if let team = teams[t] { parts.append(team.name); parts.append(team.key) } }
        }
        if let app = n.data["app_name"]?.string { parts.append(app) }
        return parts.joined(separator: " ").lowercased()
    }

    /// Whether every word of `query` appears in what the quick filter looks at.
    public func inboxMatches(_ n: InboxNotification, query: String) -> Bool {
        let words = query.lowercased().split(whereSeparator: \.isWhitespace)
        guard !words.isEmpty else { return true }
        let hay = inboxSearchText(n)
        return words.allSatisfy { hay.contains($0) }
    }

    /// The notifications one tab shows with these options, quick filter and actor filter, in
    /// list order (newest first; unread before read with `unreadFirst`).
    public func inboxItems(tab: InboxTab = .all, query: String = "", actor: String? = nil, options: InboxOptions? = nil, now: Date = Date()) -> [InboxNotification] {
        let o = options ?? inboxOptions
        var items = inbox(includeSnoozed: o.showSnoozed, now: now)
        if tab == .priority { items = items.filter { o.priorityKinds.contains($0.kind) } }
        if let actor { items = items.filter { $0.actorKey == actor } }
        if !query.trimmingCharacters(in: .whitespaces).isEmpty { items = items.filter { inboxMatches($0, query: query) } }
        items.sort { a, b in
            if o.unreadFirst, a.isUnread != b.isUnread { return a.isUnread }
            return (a.listedAt, a.id) > (b.listedAt, b.id)
        }
        return items
    }

    /// `inboxItems`, grouped as the options say.
    public func inboxSections(tab: InboxTab = .all, query: String = "", actor: String? = nil, options: InboxOptions? = nil, now: Date = Date()) -> [InboxSection] {
        let o = options ?? inboxOptions
        let items = inboxItems(tab: tab, query: query, actor: actor, options: o, now: now)
        switch o.grouping {
        case .none:
            return [InboxSection(id: "all", title: nil, entries: items.map { InboxEntry(notification: $0) })]
        case .issue:
            var order: [String] = []
            var byKey: [String: InboxEntry] = [:]
            for n in items {
                let key = n.issueId.map { "i:" + $0 } ?? n.projectId.map { "p:" + $0 } ?? "n:" + n.id
                if byKey[key] == nil { order.append(key); byKey[key] = InboxEntry(notification: n) } else { byKey[key]?.folded.append(n.id) }
            }
            return [InboxSection(id: "all", title: nil, entries: order.compactMap { byKey[$0] })]
        case .kind, .team:
            var order: [String] = []
            var titles: [String: String] = [:]
            var groups: [String: [InboxEntry]] = [:]
            for n in items {
                let (key, title): (String, String)
                if o.grouping == .kind {
                    (key, title) = (n.kind.rawValue, n.kind.title)
                } else {
                    let team = n.issueId.flatMap { issues[$0]?.teamId } ?? n.projectId.flatMap { projects[$0]?.teamIds.first }
                    (key, title) = (team ?? "-", team.flatMap { teams[$0]?.name } ?? "No team")
                }
                if groups[key] == nil { order.append(key); titles[key] = title }
                groups[key, default: []].append(InboxEntry(notification: n))
            }
            return order.map { InboxSection(id: $0, title: titles[$0], entries: groups[$0] ?? []) }
        }
    }

    /// Everyone who sent me notifications now in the inbox, most first.
    public func inboxActors(now: Date = Date()) -> [InboxActor] {
        var actors: [String: InboxActor] = [:]
        for n in inbox(includeSnoozed: true, now: now) {
            let name = author(n.actorId, agent: n.agentId)?.name ?? (n.actorId == nil ? "Tangent" : "Someone")
            actors[n.actorKey, default: InboxActor(userId: n.actorId, agentId: n.agentId, name: name, count: 0)].count += 1
        }
        return actors.values
        .sorted { ($0.count, $1.name) > ($1.count, $0.name) }
    }

    /// The notification ids an actor sent me (`InboxActor.id`), snoozed ones included.
    public func inboxIds(from actor: String, now: Date = Date()) -> [String] {
        inbox(includeSnoozed: true, now: now).filter { $0.actorKey == actor }.map(\.id)
    }

    /// Bulk clear: delete every notification from one person (or the server).
    public func clearInbox(from actor: String, now: Date = Date()) { deleteNotifications(inboxIds(from: actor, now: now)) }

    /// What the app icon's badge shows: unread notifications, or only the priority ones.
    public func inboxBadgeCount(options: InboxOptions? = nil, now: Date = Date()) -> Int {
        let o = options ?? inboxOptions
        return inbox(now: now).filter { $0.isUnread && (o.badge == .all || o.priorityKinds.contains($0.kind)) }.count
    }

    public func unreadCount(tab: InboxTab, now: Date = Date()) -> Int {
        inboxItems(tab: tab, now: now).filter(\.isUnread).count
    }

    // MARK: Reminders

    public func reminder(on target: ReminderTarget) -> Reminder? {
        guard let me = meId else { return nil }
        return reminders.values.first { r in
            guard r.userId == me else { return false }
            switch target {
            case .issue(let id): return r.issueId == id
            case .project(let id): return r.projectId == id
            case .document(let id): return r.documentId == id
            case .initiative(let id): return r.initiativeId == id
            }
        }
    }

    /// Remind me about an issue, project, page or initiative at `date`: schedules a new reminder, or reschedules
    /// the one I have there.
    public func setReminder(on target: ReminderTarget, at date: Date) {
        if let r = reminder(on: target) {
            submit([Mutation(entity: Reminder.entity, id: r.id, kind: "update", data: ["remind_at": .from(date)])])
            return
        }
        let id = iid()
        let (col, value) = target.column
        submit([Mutation(entity: Reminder.entity, id: id, kind: "create", data: [col: .string(value), "remind_at": .from(date)])])
        patchLocal(entity: Reminder.entity, id: id, ["user_id": .from(meId)])
    }

    public func cancelReminder(on target: ReminderTarget) {
        guard let r = reminder(on: target) else { return }
        submit([Mutation(entity: Reminder.entity, id: r.id, kind: "delete")])
    }
}
