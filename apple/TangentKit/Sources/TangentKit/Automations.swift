import Foundation

// Automations (`server/src/automations/`): background agent workflows a trigger starts. The
// `automations` and `automation_runs` rows sync like any entity; webhook secrets, run now, dry
// runs, follow-up chats and the workspace switch go over HTTP (`AutomationsAPI`).

/// What starts an automation.
public enum AutomationTriggerKind: String, CaseIterable, Sendable, Hashable {
    case schedule, event, triage, webhook, pullRequest = "pull_request", slack

    public var title: String {
        switch self {
        case .schedule: "Schedule"
        case .event: "Work item event"
        case .triage: "Issue enters triage"
        case .webhook: "Webhook"
        case .pullRequest: "Pull request"
        case .slack: "Slack"
        }
    }

    public var glyph: String {
        switch self {
        case .schedule: "calendar-clock"
        case .event: "circle-dot"
        case .triage: "circle-dot-dashed"
        case .webhook: "link"
        case .pullRequest: "git-pull-request"
        case .slack: "message-square"
        }
    }
}

/// One condition of an event or triage trigger.
public struct AutomationCondition: Sendable, Hashable {
    public var field: String
    public var op: String
    public var values: [String]

    public init(field: String, op: String, values: [String] = []) {
        self.field = field; self.op = op; self.values = values
    }

    init?(_ j: JSON) {
        guard let o = j.object, let f = o["field"]?.string else { return nil }
        field = f
        op = o["op"]?.string ?? "is"
        switch o["value"] {
        case .array(let a)?: values = a.compactMap { $0.string ?? $0.int.map(String.init) }
        case .string(let s)?: values = [s]
        case .number(let n)?: values = [String(Int(n))]
        default: values = []
        }
    }

    var json: JSON {
        let numeric = ["priority", "estimate"].contains(field)
        let vals: [JSON] = values.map { v in numeric ? (Int(v).map { .number(Double($0)) } ?? .string(v)) : .string(v) }
        let needsValue = !["is_empty", "is_not_empty"].contains(op)
        return ["field": .string(field), "op": .string(op), "value": needsValue ? (vals.count == 1 && op != "includes" && op != "excludes" ? vals[0] : .array(vals)) : .null]
    }
}

/// A schedule: hourly to yearly, from a start date at a time in a time zone.
public struct AutomationSchedule: Sendable, Hashable {
    public var frequency: String
    public var interval: Int
    public var startDate: String
    public var time: String
    public var timezone: String
    public var weekdays: [Int]

    public init(frequency: String = "weekly", interval: Int = 1, startDate: String, time: String = "09:00", timezone: String = TimeZone.current.identifier, weekdays: [Int] = [1]) {
        self.frequency = frequency; self.interval = interval; self.startDate = startDate; self.time = time; self.timezone = timezone; self.weekdays = weekdays
    }

    init?(_ j: JSON?) {
        guard let o = j?.object, let f = o["frequency"]?.string else { return nil }
        frequency = f
        interval = o["interval"]?.int ?? 1
        startDate = o["start_date"]?.string ?? ""
        time = o["time"]?.string ?? "09:00"
        timezone = o["timezone"]?.string ?? "UTC"
        weekdays = o["weekdays"]?.array?.compactMap(\.int) ?? []
    }

    var json: JSON {
        ["frequency": .string(frequency), "interval": .number(Double(interval)), "start_date": .string(startDate), "time": .string(time),
         "timezone": .string(timezone), "weekdays": .array(weekdays.sorted().map { .number(Double($0)) })]
    }

    public static let frequencies = ["hourly", "daily", "weekly", "monthly", "yearly"]
    public static let dayNames = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"]

    /// "Every Monday and Wednesday at 09:00", "Every 2 hours from 09:00", "Every month on day 31".
    public var summary: String {
        let every = { (unit: String) in interval == 1 ? "Every \(unit)" : "Every \(interval) \(unit)s" }
        switch frequency {
        case "hourly": return "\(every("hour")) from \(time)"
        case "daily": return "\(every("day")) at \(time)"
        case "weekly":
            let names = weekdays.sorted().compactMap { (1...7).contains($0) ? Self.dayNames[$0 - 1] : nil }
            let list = names.count > 1 ? names.dropLast().joined(separator: ", ") + " and " + names.last! : names.first ?? "—"
            return interval == 1 ? "Every \(list) at \(time)" : "Every \(interval) weeks on \(list) at \(time)"
        case "monthly": return "\(every("month")) on day \(Int(startDate.suffix(2)) ?? 1) at \(time)"
        default: return "\(every("year")) on \(startDate.suffix(5)) at \(time)"
        }
    }
}

/// An automation's trigger, as the editor edits it.
public struct AutomationTrigger: Sendable, Hashable {
    public var kind: AutomationTriggerKind?
    public var schedule: AutomationSchedule?
    public var entity: String
    public var event: String
    public var conditions: [AutomationCondition]
    public var prEvents: [String]
    public var repos: [String]
    public var labels: [String]
    /// Pull request filters (AUTO-15): labels present after the change, authors, base branches.
    public var prFilters: [String: [String]]
    /// Slack triggers (AUTO-19, AUTO-20): `message_posted` or `reaction_added` (in `event`), the
    /// Slack workspace, channel ids (with names when known) and reactions.
    public var slackWorkspace: String
    public var channels: [String]
    public var channelNames: [String]
    public var reactions: [String]

    public init(kind: AutomationTriggerKind? = nil, schedule: AutomationSchedule? = nil, entity: String = "issues", event: String = "created",
                conditions: [AutomationCondition] = [], prEvents: [String] = [], repos: [String] = [], labels: [String] = [],
                prFilters: [String: [String]] = [:], slackWorkspace: String = "", channels: [String] = [], channelNames: [String] = [], reactions: [String] = []) {
        self.kind = kind; self.schedule = schedule; self.entity = entity; self.event = event; self.conditions = conditions
        self.prEvents = prEvents; self.repos = repos; self.labels = labels; self.prFilters = prFilters
        self.slackWorkspace = slackWorkspace; self.channels = channels; self.channelNames = channelNames; self.reactions = reactions
    }

    public init(_ j: JSON?) {
        let o = j?.object ?? [:]
        let strings: (JSON?) -> [String] = { $0?.array?.compactMap(\.string) ?? [] }
        let kind = o["type"]?.string.flatMap(AutomationTriggerKind.init(rawValue:))
        self.init(kind: kind,
                  schedule: AutomationSchedule(o["schedule"]),
                  entity: o["entity"]?.string ?? "issues", event: o["event"]?.string ?? (kind == .slack ? "message_posted" : "created"),
                  conditions: o["conditions"]?.array?.compactMap(AutomationCondition.init) ?? [],
                  prEvents: strings(o["events"]), repos: strings(o["repos"]),
                  labels: strings(o["labels"]),
                  prFilters: (o["filters"]?.object ?? [:]).mapValues { strings($0) }.filter { !$0.value.isEmpty },
                  slackWorkspace: o["workspace_id"]?.string ?? "", channels: strings(o["channels"]), channelNames: strings(o["channel_names"]),
                  reactions: strings(o["reactions"]))
    }

    public var json: JSON {
        guard let kind else { return [:] }
        switch kind {
        case .schedule: return ["type": "schedule", "schedule": schedule?.json ?? .null]
        case .event: return ["type": "event", "entity": .string(entity), "event": .string(event), "conditions": .array(conditions.map(\.json))]
        case .triage: return ["type": "triage", "conditions": .array(conditions.map(\.json))]
        case .webhook: return ["type": "webhook"]
        case .pullRequest:
            return ["type": "pull_request", "events": .from(prEvents), "repos": .from(repos), "labels": .from(labels),
                    "filters": .object(prFilters.filter { !$0.value.isEmpty }.mapValues { .from($0) })]
        case .slack:
            var o: [String: JSON] = ["type": "slack", "event": .string(event), "workspace_id": .string(slackWorkspace), "channels": .from(channels)]
            if event == "reaction_added" { o["reactions"] = .from(reactions) }
            return .object(o)
        }
    }

    /// Slack trigger events (AUTO-19, AUTO-20).
    public static let slackEvents = ["message_posted", "reaction_added"]
    public static func slackEventTitle(_ e: String) -> String { e == "reaction_added" ? "Reaction added" : "Message posted" }
    /// Pull request filters (AUTO-15), as the editor names them.
    public static let prFilterKeys: [(key: String, title: String, placeholder: String)] = [
        ("labels", "Labels", "Any of these labels on the pull request after the change"),
        ("authors", "Authors", "GitHub usernames"),
        ("base_branches", "Base branch", "Branches it merges into, such as main"),
    ]
    /// Entities whose triggers take no conditions (AUTO-46, AUTO-47).
    public static let unconditional: Set<String> = ["customers", "documents", "teams"]

    /// Entities an event trigger watches, and their events.
    public static let entities = ["issues", "projects", "initiatives", "cycles", "releases", "customers", "documents", "teams"]
    /// Entities that belong to the workspace: only workspace automations watch them.
    public static let workspaceEntities: Set<String> = ["initiatives", "releases", "customers"]
    public static func events(of entity: String) -> [String] {
        switch entity {
        case "issues": ["created", "updated", "matches", "commented"]
        case "projects", "initiatives": ["created", "updated", "matches", "update_posted"]
        case "customers": ["created", "updated"]
        case "documents": ["content_changed"]
        case "teams": ["created", "member_joined", "member_left", "issue_moved_in"]
        default: ["created", "updated", "matches"]
        }
    }
    /// The events an automation in `team` (nil: the workspace) can watch: a team automation never
    /// sees a new team.
    public static func events(of entity: String, team: String?) -> [String] {
        events(of: entity).filter { !(team != nil && entity == "teams" && $0 == "created") }
    }
    public static let prEventKeys = ["opened", "ready_for_review", "converted_to_draft", "closed", "reopened", "merged", "reviewers_added", "reviewers_removed",
                                     "team_reviewers_added", "team_reviewers_removed", "label_added", "label_removed", "commits_pushed",
                                     "checks_passed", "checks_failed", "review_approved", "review_changes_requested", "review_commented",
                                     "comment_added", "comment_resolved"]
    /// The pull request events, in the editor's groups (created, status, reviewers, labels, code, reviews, comments).
    public static let prEventGroups: [[String]] = [
        ["opened", "ready_for_review"], ["converted_to_draft", "closed", "reopened", "merged"],
        ["reviewers_added", "reviewers_removed", "team_reviewers_added", "team_reviewers_removed"], ["label_added", "label_removed"],
        ["commits_pushed", "checks_passed", "checks_failed"], ["review_approved", "review_changes_requested", "review_commented"], ["comment_added", "comment_resolved"],
    ]

    public static func entityTitle(_ entity: String) -> String {
        entity == "teams" ? "Teams" : entity.capitalized
    }

    public static func eventTitle(_ entity: String, _ event: String) -> String {
        let one = String(entity.dropLast())
        switch event {
        case "created": return "\(one.capitalized) created"
        case "updated": return "\(one.capitalized) updated"
        case "matches": return "\(one.capitalized) starts matching"
        case "commented": return "New comment"
        case "update_posted": return "Update posted"
        case "content_changed": return "Document content changed"
        case "member_joined": return "Member joins the team"
        case "member_left": return "Member leaves the team"
        case "issue_moved_in": return "Issue moved into the team"
        default: return event
        }
    }

    public static func prEventTitle(_ key: String) -> String {
        switch key {
        case "ready_for_review": "Ready for review"
        case "converted_to_draft": "Converted to draft"
        case "reviewers_added": "Reviewers added"
        case "reviewers_removed": "Reviewers removed"
        case "label_added": "Label added"
        case "label_removed": "Label removed"
        case "commits_pushed": "Commits pushed"
        case "review_approved": "Review: approved"
        case "review_changes_requested": "Review: changes requested"
        case "review_commented": "Review: commented"
        case "opened": "Created"
        case "merged": "Status: merged"
        case "closed": "Status: closed"
        case "reopened": "Status: reopened"
        case "team_reviewers_added": "Team reviewers added"
        case "team_reviewers_removed": "Team reviewers removed"
        case "checks_passed": "Checks passed"
        case "checks_failed": "Checks failed"
        case "comment_added": "New comment"
        case "comment_resolved": "Comment resolved"
        default: key.capitalized
        }
    }

    /// One line for lists: "Every Monday at 09:00", "When an issue is created · 2 conditions".
    public var summary: String {
        guard let kind else { return "No trigger yet" }
        let conds = conditions.isEmpty ? "" : " · \(conditions.count) condition\(conditions.count == 1 ? "" : "s")"
        switch kind {
        case .schedule: return schedule?.summary ?? "Schedule"
        case .event: return Self.eventTitle(entity, event) + conds
        case .triage: return "Issue enters triage" + conds
        case .webhook: return "Webhook"
        case .pullRequest:
            let filters = prFilters.values.reduce(0) { $0 + ($1.isEmpty ? 0 : 1) }
            return "Pull request: " + (prEvents.isEmpty ? "no events" : prEvents.map(Self.prEventTitle).joined(separator: ", ")) + (filters == 0 ? "" : " · \(filters) filter\(filters == 1 ? "" : "s")")
        case .slack:
            let names = slackChannelLabels(channelName: { _ in nil }).joined(separator: ", ")
            let what = event == "reaction_added" ? "Reaction " + reactions.map { ":\($0):" }.joined(separator: " ") : "Message posted"
            return "Slack: \(what)\(names.isEmpty ? "" : " in \(names)")"
        }
    }

    /// "#name" for each Slack channel: the name the server gave, else `channelName` (the picker's
    /// list), else the id.
    public func slackChannelLabels(channelName: (String) -> String?) -> [String] {
        channels.enumerated().map { i, id in
            let known = i < channelNames.count && !channelNames[i].isEmpty ? channelNames[i] : nil
            return "#" + (known ?? channelName(id) ?? id)
        }
    }

    /// `summary`, naming Slack channels the trigger itself doesn't name yet through `channelName`.
    public func summary(channelName: (String) -> String?) -> String {
        guard kind == .slack else { return summary }
        var t = self
        t.channelNames = slackChannelLabels(channelName: channelName).map { String($0.dropFirst()) }
        return t.summary
    }

    /// This trigger with what the server fills in when saving it taken from `saved`: the names of
    /// the same Slack channels. An editor compares the result with the saved trigger, so a saved
    /// Slack trigger doesn't look changed.
    public func absorbing(_ saved: AutomationTrigger) -> AutomationTrigger {
        var t = self
        if t.kind == .slack, saved.kind == .slack, t.slackWorkspace == saved.slackWorkspace, t.channels == saved.channels {
            t.channelNames = saved.channelNames
        }
        return t
    }

    /// Run now works for schedules and item triggers whose event isn't needed (AUTO-29).
    public var runsOnDemand: Bool {
        switch kind {
        case .schedule, .triage: true
        case .event: !["commented", "update_posted"].contains(event) && !Self.unconditional.contains(entity)
        default: false
        }
    }

    /// The kind of item run now asks for, if any.
    public var targetKind: String? {
        switch kind {
        case .event: Self.unconditional.contains(entity) ? nil : String(entity.dropLast())
        case .triage: "issue"
        default: nil
        }
    }
}

public struct AutomationRecord: Record {
    public static let entity = "automations"
    public let id: String
    public var name: String
    public var description: String
    public var teamId: String?
    public var enabled: Bool
    public var draft: Bool
    public var trigger: AutomationTrigger
    public var instructions: String
    public var write: Bool
    public var accessTeams: [String]?
    /// Who may edit it (AUTO-34) and what its runs may do (AUTO-36..42, AUTO-49): AutomationAccess.swift.
    public var editors: AutomationEditors
    public var capabilities: AutomationCapabilities
    public var deletedAt: Date?
    public var ownerId: String?
    /// Who owned it before someone changed what it does (the server moves ownership then).
    public var ownerTransferredFrom: String?
    public var ownerTransferredAt: Date?
    public var nextRunAt: Date?
    public var lastRunAt: Date?
    public var runCount: Int
    public var pausedReason: String?
    public var pausedUntil: Date?
    public var createdAt: Date?
    public var updatedAt: Date?

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.name = name
        self.description = row["description"]?.string ?? ""
        self.teamId = row["team_id"]?.string
        self.enabled = row["enabled"]?.bool ?? false
        self.draft = row["draft"]?.bool ?? true
        self.trigger = AutomationTrigger(row["trigger"])
        self.instructions = row["instructions"]?.string ?? ""
        let access = row["access"]?.object
        self.write = access?["write"]?.bool ?? true
        self.accessTeams = access?["teams"]?.array?.compactMap(\.string)
        self.editors = row["editors"]?.string.flatMap(AutomationEditors.init(rawValue:)) ?? .everyone
        self.capabilities = AutomationCapabilities(row["capabilities"])
        self.deletedAt = Dates.parse(row["deleted_at"]?.string)
        self.ownerId = row["owner_id"]?.string
        self.ownerTransferredFrom = row["owner_transferred_from"]?.string
        self.ownerTransferredAt = Dates.parse(row["owner_transferred_at"]?.string)
        self.nextRunAt = Dates.parse(row["next_run_at"]?.string)
        self.lastRunAt = Dates.parse(row["last_run_at"]?.string)
        self.runCount = row["run_count"]?.int ?? 0
        self.pausedReason = row["paused_reason"]?.string
        self.pausedUntil = Dates.parse(row["paused_until"]?.string)
        self.createdAt = Dates.parse(row["created_at"]?.string)
        self.updatedAt = Dates.parse(row["updated_at"]?.string)
    }

    /// The list's status pill: Draft, Paused, Off or On.
    public var status: String {
        if deletedAt != nil { return "Deleted" }
        if draft { return "Draft" }
        if pausedReason != nil { return "Paused" }
        return enabled ? "On" : "Off"
    }
}

/// One step a run took: a tool call and its outcome.
public struct AutomationStep: Sendable, Hashable {
    public var tool: String
    public var label: String
    public var failed: Bool
    public var detail: String
    public var dry: Bool
    /// A connector call (AUTO-23): the connector's name.
    public var connector: String? = nil
    /// A connector call waiting for, or decided by, approval (AUTO-25): its id and `pending`,
    /// `approved` or `denied`.
    public var approvalId: String? = nil
    public var approvalStatus: String? = nil
    /// The call's arguments, shown with an approval request.
    public var args: String? = nil

    public var waitingForApproval: Bool { approvalStatus == "pending" }

    /// An argument value as text: strings as they are, anything else as JSON.
    public static func text(_ v: JSON) -> String {
        if let s = v.string { return s }
        return (try? JSONEncoder().encode(v)).flatMap { String(data: $0, encoding: .utf8) } ?? ""
    }

    /// The step's label in words. Runs recorded before the server labelled every tool read
    /// "Running reactivate_user"; those show the tool's name in words ("Reactivate user").
    public static func readable(_ label: String, tool: String) -> String {
        guard label.isEmpty || label == "Running \(tool)" else { return label }
        let words = tool.replacingOccurrences(of: "_", with: " ").replacingOccurrences(of: "-", with: " ")
        return words.prefix(1).uppercased() + words.dropFirst()
    }
}

/// A record a run changed, or a message it posted (AUTO-48).
public struct AutomationChange: Sendable, Hashable {
    public var text: String
    public var dry: Bool
}

public struct AutomationRun: Record {
    public static let entity = "automation_runs"
    public let id: String
    public var automationId: String
    public var triggerKind: String
    public var triggerLabel: String
    public var item: String?
    public var trigger: [String: JSON]
    public var dryRun: Bool
    public var status: String
    public var steps: [AutomationStep]
    public var changed: [AutomationChange]
    public var posted: [AutomationChange]
    public var outcome: String?
    public var error: String?
    /// The row carries the run's steps, summary or answer (absent when redacted for me).
    public var hasDetails: Bool
    /// The server sent me the redacted copy (`redacted: true`).
    public var redacted: Bool
    public var startedBy: String?
    /// Whom it acted as: the owner, or for a dry run whoever started it.
    public var runAs: String?
    public var createdAt: Date?
    public var startedAt: Date?
    public var finishedAt: Date?

    public init?(row: Row) {
        guard let id = row["id"]?.string, let a = row["automation_id"]?.string else { return nil }
        self.id = id
        automationId = a
        triggerKind = row["trigger_kind"]?.string ?? ""
        trigger = row["trigger"]?.object ?? [:]
        triggerLabel = trigger["label"]?.string ?? "Run"
        item = trigger["item"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        dryRun = row["dry_run"]?.bool ?? false
        status = row["status"]?.string ?? "queued"
        steps = (row["actions"]?.array ?? []).compactMap { s in
            guard let o = s.object else { return nil }
            let tool = o["tool"]?.string ?? ""
            let approval = o["approval"]?.object
            let args = o["args"]?.object.flatMap { a in a.isEmpty ? nil : a.keys.sorted().map { k in "\(k): \(AutomationStep.text(a[k] ?? .null))" }.joined(separator: ", ") }
            return AutomationStep(tool: tool, label: AutomationStep.readable(o["label"]?.string ?? "", tool: tool), failed: ["failed", "denied", "cancelled"].contains(o["state"]?.string ?? ""),
                                  detail: o["detail"]?.string ?? "", dry: o["dry"]?.bool ?? false, connector: o["connector"]?.string,
                                  approvalId: approval?["id"]?.string, approvalStatus: approval?["status"]?.string, args: args)
        }
        let summary = row["summary"]?.object ?? [:]
        changed = (summary["changed"]?.array ?? []).compactMap { c in
            guard let o = c.object else { return nil }
            let action = o["action"]?.string ?? "changed"
            let verb = (o["dry"]?.bool ?? false) ? "Would have \(action)" : action.capitalized
            return AutomationChange(text: "\(verb) \(o["kind"]?.string ?? "record") \(o["label"]?.string ?? "")".trimmingCharacters(in: .whitespaces), dry: o["dry"]?.bool ?? false)
        }
        posted = (summary["posted"]?.array ?? []).compactMap { p in
            guard let o = p.object else { return nil }
            return AutomationChange(text: "\(o["where"]?.string ?? ""): \(o["text"]?.string ?? "")", dry: o["dry"]?.bool ?? false)
        }
        outcome = row["outcome"]?.string
        error = row["error"]?.string
        // Only the person it ran as and admins get what a run did; everyone else gets status,
        // timing and trigger, marked `redacted` (actions `[]`, summary `{}`, the rest null).
        // Older servers left the detail fields out (or null) instead.
        redacted = row["redacted"]?.bool ?? false
        hasDetails = !redacted && ["actions", "summary", "outcome"].contains { k in row[k].map { $0 != .null } ?? false }
        startedBy = row["started_by"]?.string
        runAs = row["run_as"]?.string
        createdAt = Dates.parse(row["created_at"]?.string)
        startedAt = Dates.parse(row["started_at"]?.string)
        finishedAt = Dates.parse(row["finished_at"]?.string)
    }

    public var finished: Bool { !["queued", "running"].contains(status) }

    /// Whether the run can still be cancelled: queued, running, paused by a spend limit, or
    /// waiting for tool call approvals (the server cancels all four and expires the approvals).
    public var cancellable: Bool { ["queued", "running", "blocked", "needs_approval"].contains(status) }

    public var statusTitle: String {
        switch status {
        case "queued": "Queued"
        case "running": "Running"
        case "succeeded": "Succeeded"
        case "failed": "Failed"
        case "cancelled": "Cancelled"
        case "blocked": "Paused"
        case "needs_approval": "Needs approval"
        default: status.capitalized
        }
    }

    /// "4 changes, 1 message" for the history list; empty when the details aren't mine to see.
    public var summaryLine: String {
        guard hasDetails else { return "" }
        var parts: [String] = []
        if !changed.isEmpty { parts.append("\(changed.count) change\(changed.count == 1 ? "" : "s")") }
        if !posted.isEmpty { parts.append("\(posted.count) message\(posted.count == 1 ? "" : "s")") }
        if parts.isEmpty { parts.append(steps.isEmpty ? "No actions" : "\(steps.count) step\(steps.count == 1 ? "" : "s"), no changes") }
        return parts.joined(separator: ", ")
    }
}

/// The automations list's tabs.
public enum AutomationsTab: String, CaseIterable, Sendable {
    case active, drafts, deleted
    public var title: String {
        switch self {
        case .active: "Automations"
        case .drafts: "Drafts"
        case .deleted: "Recently deleted"
        }
    }
}

/// Where an automation lives: the workspace, or one team.
public struct AutomationPlace: Sendable, Hashable, Identifiable {
    public var teamId: String?
    public var title: String
    public var id: String { teamId ?? "workspace" }
    public init(teamId: String?, title: String) { self.teamId = teamId; self.title = title }
}

/// The workspace switch, limits and what I may do (`GET /api/automations/settings`).
public struct AutomationSettings: Decodable, Sendable, Hashable {
    public struct Limits: Decodable, Sendable, Hashable {
        public var perTeam: Int
        public var workspace: Int
        public var draftsPerPerson: Int
        public var name: Int
        public var description: Int
        public var conditions: Int
        public init(perTeam: Int = 100, workspace: Int = 500, draftsPerPerson: Int = 100, name: Int = 64, description: Int = 255, conditions: Int = 8) {
            self.perTeam = perTeam; self.workspace = workspace; self.draftsPerPerson = draftsPerPerson; self.name = name; self.description = description; self.conditions = conditions
        }
    }
    public var enabled: Bool
    public var teams: [String]?
    public var canManageSettings: Bool
    public var canCreateWorkspace: Bool
    public var limits: Limits
    public var prRepos: [String]
    /// The repositories automations may access (AUTO-39; the same list pull request triggers use),
    /// the external origins owners trust (AUTO-41) and whether I may change those.
    public var codeRepos: [String]? = nil
    public var codingRepos: [String]? = nil
    public var trustedSources: [String]? = nil
    public var externalSources: [AutomationSource]? = nil
    public var canManageSources: Bool? = nil

    public init(enabled: Bool = false, teams: [String]? = nil, canManageSettings: Bool = false, canCreateWorkspace: Bool = false,
                limits: Limits = Limits(), prRepos: [String] = []) {
        self.enabled = enabled; self.teams = teams; self.canManageSettings = canManageSettings; self.canCreateWorkspace = canCreateWorkspace
        self.limits = limits; self.prRepos = prRepos
    }

    /// Whether automations may live in `team` (nil: the workspace).
    public func allows(_ team: String?) -> Bool {
        guard enabled else { return false }
        guard let teams else { return true }
        return team.map(teams.contains) ?? false
    }
}

public struct AutomationWebhook: Decodable, Sendable, Hashable {
    public var url: String
    /// Empty once revoked (AUTO-18).
    public var secret: String
    public var example: String
    /// The secret was revoked: nothing authenticates until Rotate makes a new one.
    public var revoked: Bool
    enum CodingKeys: String, CodingKey { case url, secret, example, revoked }
    public init(url: String, secret: String, example: String, revoked: Bool = false) {
        self.url = url; self.secret = secret; self.example = example; self.revoked = revoked
    }
    public init(from d: Decoder) throws {
        let c = try d.container(keyedBy: CodingKeys.self)
        url = try c.decode(String.self, forKey: .url)
        secret = try c.decodeIfPresent(String.self, forKey: .secret) ?? ""
        example = try c.decodeIfPresent(String.self, forKey: .example) ?? ""
        revoked = try c.decodeIfPresent(Bool.self, forKey: .revoked) ?? false
    }
}

@MainActor public enum AutomationRules {
    public static let maxName = 64
    public static let maxDescription = 255
    public static let maxConditions = 8

    /// A team's `automation_management` / `skill_management`: "members" or "owners". A team row
    /// from a server older than `skill_management` falls back to `agent_skills_owner_only`.
    public static func teamRule(_ ws: Workspace, team: String, key: String = "automation_management") -> String {
        _ = ws.revision
        let row = ws.rawRow(Team.entity, team)
        if let rule = row?[key]?.string { return rule }
        if key == "skill_management", row?["agent_skills_owner_only"]?.bool == true { return "owners" }
        return "members"
    }

    /// Whether I may create, change or delete automations in `team` (nil: the workspace) (MEM-12).
    public static func mayManage(_ ws: Workspace, team: String?, permissions: MemberAdminAPI.Permissions?) -> Bool {
        guard let me = ws.me, !me.isGuest else { return false }
        guard let team else { return MemberRules.may("manage_automations", me: me, permissions: permissions) }
        if me.isAdmin { return true }
        if teamRule(ws, team: team) == "owners" { return TeamRules.manages(ws, team: team) }
        return TeamRules.isMember(ws, team: team)
    }

    /// The places the New automation menu offers: the workspace (when allowed) and my teams.
    public static func places(_ ws: Workspace, settings: AutomationSettings, permissions: MemberAdminAPI.Permissions?) -> [AutomationPlace] {
        var out: [AutomationPlace] = []
        if settings.allows(nil), mayManage(ws, team: nil, permissions: permissions) { out.append(AutomationPlace(teamId: nil, title: "Workspace")) }
        for t in ws.teams.values.sorted(by: { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending })
        where t.isActive && settings.allows(t.id) && mayManage(ws, team: t.id, permissions: permissions) {
            out.append(AutomationPlace(teamId: t.id, title: t.name))
        }
        return out
    }

    /// The list for a page (nil team: every automation I see) and tab, newest first.
    public static func list(_ ws: Workspace, team: String?, tab: AutomationsTab) -> [AutomationRecord] {
        ws.automations.filter { a in
            let inTab: Bool = switch tab {
            case .active: a.deletedAt == nil && !a.draft
            case .drafts: a.deletedAt == nil && a.draft
            case .deleted: a.deletedAt != nil
            }
            return inTab && (team == nil || a.teamId == team) && (a.teamId.map { ws.teams[$0] != nil } ?? true)
        }
        .sorted { ($0.createdAt ?? .distantPast, $0.id) > ($1.createdAt ?? .distantPast, $1.id) }
    }

    /// "Workspace" or the team's name.
    public static func placeTitle(_ ws: Workspace, _ a: AutomationRecord) -> String {
        a.teamId.flatMap { ws.teams[$0]?.name } ?? "Workspace"
    }

    /// Why the editor can't create (publish) the automation yet, if it can't.
    public static func publishProblem(name: String, description: String, instructions: String, trigger: AutomationTrigger) -> String? {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if n.isEmpty { return "Give the automation a name." }
        if n.count > maxName { return "Names are limited to \(maxName) characters." }
        if description.count > maxDescription { return "Descriptions are limited to \(maxDescription) characters." }
        guard let kind = trigger.kind else { return "Choose a trigger." }
        if trigger.conditions.count > maxConditions { return "An automation can have at most \(maxConditions) conditions." }
        if kind == .schedule, trigger.schedule?.frequency == "weekly", trigger.schedule?.weekdays.isEmpty != false { return "Pick at least one weekday." }
        if kind == .event, trigger.event == "matches", trigger.conditions.isEmpty { return "A “starts matching” trigger needs a condition." }
        if kind == .pullRequest, trigger.prEvents.isEmpty { return "Choose at least one pull request event." }
        if kind == .slack {
            if trigger.slackWorkspace.isEmpty { return "Choose the Slack workspace." }
            if trigger.channels.isEmpty { return "Choose at least one channel." }
            if trigger.event == "reaction_added", trigger.reactions.isEmpty { return "Choose at least one reaction." }
        }
        if instructions.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return "Write instructions for the agent." }
        return nil
    }

    /// Runs of an automation, newest first.
    public static func runs(_ ws: Workspace, of automation: String) -> [AutomationRun] {
        ws.automationRuns.filter { $0.automationId == automation }
            .sorted { ($0.createdAt ?? .distantPast, $0.id) > ($1.createdAt ?? .distantPast, $1.id) }
    }

    /// Days left in Recently deleted.
    public static let purgeDays = 30
}

// MARK: Ownership and private run details

/// What saving an edit does to who an automation runs as. An automation runs with its owner's
/// access, so a person who isn't the owner and changes its instructions, trigger or access
/// becomes the owner (the server moves it); an admin may keep the owner instead (`keep_owner`).
@MainActor public enum AutomationOwnership {
    /// The fields whose change by someone else makes the automation theirs.
    public static let ownerFields: Set<String> = ["instructions", "trigger", "access", "capabilities"]

    public static let transferMessage = "Saving makes this automation yours. It will run with your access."
    public static let dryRunNotice = "Dry run started. It runs with your access, and nothing it does is saved or sent."
    public static let dryRunHelp = "Try the automation with your access. Nothing it does is saved or sent."

    public enum SaveDecision: Equatable, Sendable {
        /// Save at once.
        case save
        /// Ask first: saving makes it mine. `keepOwnerLabel` ("Keep Maya Chen as owner") is offered to admins.
        case confirm(message: String, keepOwnerLabel: String?)
    }

    /// Whether saving `changes` (the editor's changed fields) needs the "makes it yours" confirmation.
    public static func decision(_ ws: Workspace, automation a: AutomationRecord, changes: Row) -> SaveDecision {
        guard let me = ws.me, a.ownerId != me.id, !ownerFields.isDisjoint(with: changes.keys) else { return .save }
        let owner = a.ownerId.flatMap { ws.users[$0]?.name }
        let keep = me.isAdmin && a.ownerId != nil ? "Keep \(owner ?? "the current owner") as owner" : nil
        return .confirm(message: transferMessage, keepOwnerLabel: keep)
    }

    /// The fields to send: `keep_owner` only when an admin chose to keep the owner.
    public static func saveFields(_ changes: Row, keepOwner: Bool) -> Row {
        var out = changes
        if keepOwner { out["keep_owner"] = .bool(true) }
        return out
    }

    /// The note after a save, from the owner the automation has now (the server's answer, once synced).
    public static func savedNotice(_ ws: Workspace, automation a: AutomationRecord?, previousOwner: String?) -> String {
        guard let a, let now = a.ownerId, now != previousOwner else { return "Saved." }
        if now == ws.meId { return "Saved. You now own this automation; it runs with your access." }
        return "Saved. \(ws.users[now]?.name ?? "Someone else") now owns this automation."
    }

    /// The owner and admins see what runs did; everyone else only status, timing and trigger.
    public static func seesRunDetails(_ ws: Workspace, automation a: AutomationRecord) -> Bool {
        guard let me = ws.me else { return false }
        return me.isAdmin || a.ownerId == me.id
    }

    /// One run's details go to the person it ran as and admins (after an ownership move, the
    /// new owner doesn't see earlier runs, which acted with someone else's access).
    public static func seesRunDetails(_ ws: Workspace, automation a: AutomationRecord, run: AutomationRun) -> Bool {
        guard let me = ws.me else { return false }
        if me.isAdmin { return true }
        if run.redacted { return false }
        return (run.runAs ?? a.ownerId) == me.id
    }

    /// The editor's note after ownership moved: "Ownership moved from Sam Lee 2 hours ago."
    /// Nil when it never moved.
    public static func transferNote(_ ws: Workspace, automation a: AutomationRecord, relative: (Date) -> String) -> String? {
        guard let from = a.ownerTransferredFrom else { return nil }
        let who = ws.users[from]?.name ?? "a former member"
        let to = a.ownerId.flatMap { ws.users[$0]?.name }
        let when = a.ownerTransferredAt.map(relative).flatMap { $0.isEmpty ? nil : " \($0)" } ?? ""
        return "Ownership moved from \(who)\(to.map { " to \($0)" } ?? "")\(when). It runs with \(a.ownerId == ws.meId ? "your" : "the new owner's") access."
    }
}

/// The parts of a run's detail pane, in order. A run whose details are left out for me shows
/// only its header (status, timing, trigger), never empty Steps, Changes or Messages panels.
public enum AutomationRunSection: String, Sendable, Hashable {
    case steps, changes, messages, answer, error, hiddenNote, ask

    public static let hiddenNoteText = "Only admins and the person this run acted as see what it did."

    public static func sections(_ run: AutomationRun, seesDetails: Bool) -> [AutomationRunSection] {
        var out: [AutomationRunSection] = []
        if run.hasDetails {
            if !run.steps.isEmpty { out.append(.steps) }
            out += [.changes, .messages]
            if let o = run.outcome, !o.isEmpty { out.append(.answer) }
        }
        if run.error != nil { out.append(.error) }
        if !run.hasDetails && !seesDetails && run.finished { out.append(.hiddenNote) }
        // Anyone who sees the run may ask about it; the server gives the agent only
        // what the asker sees of it.
        out.append(.ask)
        return out
    }
}

// MARK: Replica

extension Workspace {
    /// Every automation I can see (`automations` rows in the replica).
    public var automations: [AutomationRecord] {
        indexed("automations", on: [AutomationRecord.entity]) { rawRows(AutomationRecord.entity).values.compactMap(AutomationRecord.init(row:)) }
    }

    public var automationRuns: [AutomationRun] {
        indexed("automation_runs", on: [AutomationRun.entity]) { rawRows(AutomationRun.entity).values.compactMap(AutomationRun.init(row:)) }
    }

    /// One automation. Reads `revision`, so views that show it redraw when it syncs.
    public func automation(_ id: String) -> AutomationRecord? {
        _ = revision
        return rawRow(AutomationRecord.entity, id).flatMap(AutomationRecord.init(row:))
    }

    /// A new draft in `team` (nil: the workspace); returns its id.
    @discardableResult
    public func createAutomation(name: String, teamId: String?, description: String = "", trigger: AutomationTrigger = AutomationTrigger(),
                                 instructions: String = "", write: Bool = true, publish: Bool = false) -> String {
        let id = UUID().uuidString.lowercased()
        var data: Row = ["name": .string(name), "description": .string(description), "team_id": .from(teamId), "trigger": trigger.json,
                         "instructions": .string(instructions), "access": ["write": .bool(write), "teams": .null], "draft": .bool(!publish), "enabled": .bool(publish)]
        if teamId == nil { data["team_id"] = .null }
        submit([Mutation(entity: AutomationRecord.entity, id: id, kind: "create", data: data)])
        patchLocal(entity: AutomationRecord.entity, id: id, ["owner_id": .from(meId), "created_at": .string(Dates.now())])
        return id
    }

    public func updateAutomation(_ id: String, _ fields: Row) {
        guard rawRow(AutomationRecord.entity, id) != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: AutomationRecord.entity, id: id, kind: "update", data: fields)])
    }

    /// AUTO-30: switch an automation on or off.
    public func setAutomationEnabled(_ id: String, _ on: Bool) { updateAutomation(id, ["enabled": .bool(on)]) }

    /// AUTO-31: to Recently deleted (stops its runs) and back.
    public func deleteAutomation(_ id: String) { updateAutomation(id, ["deleted_at": .string(Dates.now())]) }
    public func restoreAutomation(_ id: String) { updateAutomation(id, ["deleted_at": .null]) }
}

// MARK: HTTP

public enum AutomationsAPI {
    private static let decoder: JSONDecoder = {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }()

    public static func json(_ body: [String: Any]) -> Data { (try? JSONSerialization.data(withJSONObject: body)) ?? Data("{}".utf8) }

    private static func call<T: Decodable>(_ c: ServerConfig, _ path: String, _ method: String, _ body: Data?, _ type: T.Type, session: URLSession) async throws -> T {
        let data = try await Membership.send(c.url, path, method: method, body: body, token: c.token, session: session)
        return try decoder.decode(T.self, from: data)
    }

    public static func settings(_ c: ServerConfig, session: URLSession = .shared) async throws -> AutomationSettings {
        try await call(c, "/api/automations/settings", "GET", nil, AutomationSettings.self, session: session)
    }

    /// Settings › Automations' repository list (admins, AUTO-39) and trusted trigger sources
    /// (owners, AUTO-41); nil leaves one alone.
    public static func setAccessSettings(_ c: ServerConfig, codeRepos: [String]? = nil, trustedSources: [String]? = nil, session: URLSession = .shared) async throws -> AutomationSettings {
        var body: [String: Any] = [:]
        if let codeRepos { body["code_repos"] = codeRepos }
        if let trustedSources { body["trusted_sources"] = trustedSources }
        return try await call(c, "/api/automations/settings", "PUT", json(body), AutomationSettings.self, session: session)
    }

    /// `teams`: nil leaves the team list alone; `.some(nil)` means every team.
    public static func setSettings(_ c: ServerConfig, enabled: Bool?, teams: [String]??, session: URLSession = .shared) async throws -> AutomationSettings {
        var body: [String: Any] = [:]
        if let enabled { body["enabled"] = enabled }
        if let teams { body["teams"] = teams.map { $0 as Any } ?? NSNull() }
        return try await call(c, "/api/automations/settings", "PUT", json(body), AutomationSettings.self, session: session)
    }

    public static func webhook(_ c: ServerConfig, id: String, rotate: Bool = false, session: URLSession = .shared) async throws -> AutomationWebhook {
        try await call(c, "/api/automations/\(id)/webhook\(rotate ? "/rotate" : "")", rotate ? "POST" : "GET", rotate ? json([:]) : nil, AutomationWebhook.self, session: session)
    }

    struct RunId: Decodable { var id: String }

    /// Run now (AUTO-29) or a dry run (AUTO-45); returns the run's id.
    /// `target`: an issue identifier, or a project's, initiative's or cycle's name or id (`targetKind`).
    public static func run(_ c: ServerConfig, id: String, dry: Bool, target: String?, targetKind: String? = nil, instructions: String? = nil, session: URLSession = .shared) async throws -> String {
        var body: [String: Any] = [:]
        if let target { body["target"] = ["kind": targetKind ?? "issue", "id": target] }
        if let instructions { body["instructions"] = instructions }
        return try await call(c, "/api/automations/\(id)/\(dry ? "dry-run" : "run")", "POST", json(body), RunId.self, session: session).id
    }

    public static func cancel(_ c: ServerConfig, run: String, session: URLSession = .shared) async throws {
        _ = try await Membership.send(c.url, "/api/automation-runs/\(run)/cancel", method: "POST", body: json([:]), token: c.token, session: session)
    }

    /// Ask the agent about a run (AUTO-26); returns the new chat's id.
    public static func askAboutRun(_ c: ServerConfig, run: String, message: String, session: URLSession = .shared) async throws -> String {
        try await call(c, "/api/automation-runs/\(run)/chat", "POST", json(["message": message]), RunId.self, session: session).id
    }
}

// MARK: Slack for automations (AUTO-19 to AUTO-22)

/// One connected Slack workspace as Settings › Automations › Slack shows it: the admin's two
/// switches (both must be on for Slack triggers and the Slack connector) and whether I linked my
/// Slack account there (needed to set up Slack automations).
public struct AutomationSlackWorkspace: Decodable, Sendable, Hashable, Identifiable {
    public var workspaceId: String
    public var workspaceName: String?
    public var agent: Bool
    public var automations: Bool
    public var linked: Bool
    public var id: String { workspaceId }
    public var title: String { workspaceName ?? workspaceId }
    /// Slack triggers and the connector work only with both switches on.
    public var open: Bool { agent && automations }
    public init(workspaceId: String, workspaceName: String? = nil, agent: Bool = false, automations: Bool = false, linked: Bool = false) {
        self.workspaceId = workspaceId; self.workspaceName = workspaceName; self.agent = agent; self.automations = automations; self.linked = linked
    }
}

public struct AutomationSlackSettings: Decodable, Sendable, Hashable {
    public var workspaces: [AutomationSlackWorkspace]
    public var canManage: Bool
    public init(workspaces: [AutomationSlackWorkspace] = [], canManage: Bool = false) { self.workspaces = workspaces; self.canManage = canManage }

    /// Why a Slack trigger or connector can't be set up in `workspace` right now, if it can't.
    public func problem(_ workspace: String) -> String? {
        guard let w = workspaces.first(where: { $0.workspaceId == workspace }) else { return "That Slack workspace isn't connected." }
        if !w.open { return "An admin must turn on “Enable the agent in Slack” and “Allow automations” for \(w.title) in Settings › Automations." }
        if !w.linked { return "Connect your Slack account in \(w.title) first." }
        return nil
    }
}

public struct AutomationSlackChannel: Decodable, Sendable, Hashable, Identifiable {
    public var id: String
    public var name: String
    public var `private`: Bool?
}

extension AutomationsAPI {
    struct Channels: Decodable { var channels: [AutomationSlackChannel] }

    private static let snake: JSONDecoder = {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }()

    public static func slack(_ c: ServerConfig, session: URLSession = .shared) async throws -> AutomationSlackSettings {
        let data = try await Membership.send(c.url, "/api/automations/slack", method: "GET", body: nil, token: c.token, session: session)
        return try snake.decode(AutomationSlackSettings.self, from: data)
    }

    /// Set a Slack workspace's switches (admins); nil leaves one alone.
    public static func setSlack(_ c: ServerConfig, workspace: String, agent: Bool? = nil, automations: Bool? = nil, session: URLSession = .shared) async throws -> AutomationSlackSettings {
        var body: [String: Any] = ["workspace_id": workspace]
        if let agent { body["agent"] = agent }
        if let automations { body["automations"] = automations }
        let data = try await Membership.send(c.url, "/api/automations/slack", method: "PUT", body: json(body), token: c.token, session: session)
        return try snake.decode(AutomationSlackSettings.self, from: data)
    }

    /// The channels the Tangent app is in, for the Slack trigger's picker. The server asks for the
    /// right to manage automations where the automation lives: `team` for a team's automation.
    public static func slackChannels(_ c: ServerConfig, workspace: String, team: String? = nil, session: URLSession = .shared) async throws -> [AutomationSlackChannel] {
        let enc = { (v: String) in v.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? v }
        let path = "/api/automations/slack/channels?workspace_id=\(enc(workspace))" + (team.map { "&team_id=\(enc($0))" } ?? "")
        let data = try await Membership.send(c.url, path, method: "GET", body: nil, token: c.token, session: session)
        return try snake.decode(Channels.self, from: data).channels
    }
}
