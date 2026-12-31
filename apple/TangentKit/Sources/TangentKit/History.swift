import Foundation

/// One change in an issue's history, as `GET /api/issues/{id}/history` returns it. The server
/// sends raw ids; `Workspace.describe` turns them into a sentence.
public struct HistoryEntry: Decodable, Hashable, Sendable, Identifiable {
    /// "created" or "changed".
    public var kind: String
    public var at: String
    public var actorId: String?
    /// The actor's agent that did it (`AgentIdentity.swift`).
    public var agentId: String?
    public var field: String?
    public var from: JSON?
    public var to: JSON?

    /// Unique within one issue's history: two sub-issues added in one write share `at` and field.
    public var id: String { "\(at)|\(field ?? kind)|\(to?.string ?? from?.string ?? "")" }
    public var date: Date { Dates.parse(at) ?? .distantPast }

    public init(kind: String, at: String, actorId: String?, agentId: String? = nil, field: String?, from: JSON?, to: JSON?) {
        (self.kind, self.at, self.actorId, self.agentId, self.field, self.from, self.to) = (kind, at, actorId, agentId, field, from, to)
    }

    enum CodingKeys: String, CodingKey {
        case kind, at, field, from, to
        case actorId = "actor_id"
        case agentId = "agent_id"
    }
}

extension SyncEngine {
    /// An issue's history, oldest first. Which fields appear follows the team's verbose-history setting.
    public func issueHistory(_ issueId: String) async throws -> [HistoryEntry] {
        guard let req = request("/api/issues/\(issueId)/history") else { throw SyncError.badResponse(0) }
        struct Response: Decodable { var entries: [HistoryEntry] }
        return try JSONDecoder().decode(Response.self, from: try await send(req)).entries
    }
}

extension Workspace {
    /// What a history entry did, after the actor's name: "changed status from Todo to In Progress".
    /// `nil` for entries the activity feed doesn't show (creation is shown separately). `team` is
    /// the issue's team, whose scale estimates are read in ("M" on T-shirt sizes).
    public func describe(_ e: HistoryEntry, team: String? = nil) -> String? {
        if e.kind == "rule_skipped" { return Self.ruleSkipped(e) }
        guard e.kind == "changed", let field = e.field else { return nil }
        let from = e.from.flatMap { $0.isNull ? nil : $0 }
        let to = e.to.flatMap { $0.isNull ? nil : $0 }
        func name(_ v: JSON?, _ lookup: (String) -> String?, missing: String) -> String? {
            v?.string.map { lookup($0) ?? missing }
        }
        func change(_ what: String, _ a: String?, _ b: String?, set: String, unset: String) -> String {
            switch (a, b) {
            case (nil, let b?): "\(set) \(b)"
            case (let a?, nil): "\(unset) \(a)"
            case (let a?, let b?): "changed \(what) from \(a) to \(b)"
            default: "changed \(what)"
            }
        }
        switch field {
        case "team_id":
            let t = { (id: String) in self.teams[id]?.name }
            return change("team", name(from, t, missing: "a deleted team"), name(to, t, missing: "a deleted team"), set: "moved the issue to", unset: "moved the issue out of")
                .replacingOccurrences(of: "changed team from", with: "moved the issue from")
        case "state_id":
            // A move to another team swaps the status for the new team's status of that name.
            if let a = from?.string.flatMap({ self.states[$0] }), let b = to?.string.flatMap({ self.states[$0] }), a.teamId != b.teamId, a.name == b.name { return nil }
            let s = { (id: String) in self.states[id]?.name }
            return change("status", name(from, s, missing: "a deleted status"), name(to, s, missing: "a deleted status"),
                          set: "set status to", unset: "cleared status")
        case "assignee_id":
            let u = { (id: String) in self.users[id]?.name }
            let a = name(from, u, missing: "a former member"), b = name(to, u, missing: "a former member")
            if a == nil, e.agentId == nil, to?.string == e.actorId, b != nil { return "self-assigned the issue" }
            return change("assignee", a, b, set: "assigned to", unset: "unassigned")
        case "delegate_id", "delegate_agent_id":
            // ISS-36: issues are delegated to agents; set, swap and clear show like the assignee.
            // An agent that takes an issue itself says so.
            if from == nil, let me = e.agentId, to?.string == me { return "took on the issue" }
            let u = { (id: String) in self.agent(id)?.name ?? self.users[id]?.name }
            let a = name(from, u, missing: "a removed agent"), b = name(to, u, missing: "a removed agent")
            switch (a, b) {
            case (nil, let b?): return "delegated the issue to \(b)"
            case (let a?, nil): return "removed the delegate \(a)"
            case (let a?, let b?): return "changed the delegate from \(a) to \(b)"
            default: return nil
            }
        case "priority":
            let p = { (v: JSON?) in v?.int.flatMap(Priority.init(rawValue:)).flatMap { $0 == .none ? nil : $0.title } }
            return change("priority", p(from), p(to), set: "set priority to", unset: "removed priority")
        case "project_id":
            let p = { (id: String) in self.projects[id]?.name }
            return change("project", name(from, p, missing: "a deleted project"), name(to, p, missing: "a deleted project"),
                          set: "added to project", unset: "removed from project")
        case "cycle_id":
            let c = { (id: String) in self.cycles[id]?.displayName }
            return change("cycle", name(from, c, missing: "a deleted cycle"), name(to, c, missing: "a deleted cycle"),
                          set: "added to", unset: "removed from")
        case "parent_id":
            let i = { (id: String) in self.issues[id].map(self.identifier) }
            return change("parent", name(from, i, missing: "a deleted issue"), name(to, i, missing: "a deleted issue"),
                          set: "made this a sub-issue of", unset: "removed parent")
        case "sub_issues":
            // On the parent: a sub-issue filed under it or moved under it, or moved out.
            let i = { (id: String) in self.issues[id].map(self.identifier) }
            if let b = name(to, i, missing: "a sub-issue") { return "added sub-issue \(b)" }
            if let a = name(from, i, missing: "a sub-issue") { return "removed sub-issue \(a)" }
            return nil
        case "title":
            guard let b = to?.string else { return "changed the title" }
            return from?.string.map { "changed the title from “\($0)” to “\(b)”" } ?? "set the title to “\(b)”"
        case "description":
            return to == nil ? "removed the description" : "updated the description"
        case "estimate":
            let scale = team.map { estimateSettings(team: $0).scale }
            let pts = { (v: JSON?) -> String? in
                v?.int.map { n in scale == .tshirt ? EstimateScale.tshirt.label(n) : n == 1 ? "1 point" : "\(n) points" }
            }
            if pts(from) != nil, pts(to) == nil { return "removed the estimate" }
            return change("the estimate", pts(from), pts(to), set: "set the estimate to", unset: "removed the estimate")
        case "label_ids":
            let a = Set((from?.array ?? []).compactMap(\.string)), b = Set((to?.array ?? []).compactMap(\.string))
            let label = { (id: String) in self.labels[id]?.name ?? "a deleted label" }
            let added = b.subtracting(a).map(label).sorted(), removed = a.subtracting(b).map(label).sorted()
            var parts: [String] = []
            if !added.isEmpty { parts.append("added \(added.count == 1 ? "label" : "labels") \(added.joined(separator: ", "))") }
            if !removed.isEmpty { parts.append("removed \(removed.count == 1 ? "label" : "labels") \(removed.joined(separator: ", "))") }
            return parts.isEmpty ? nil : parts.joined(separator: " and ")
        default:
            return nil
        }
    }
}

extension Workspace {
    /// A triage rule action that was skipped (`rule_skipped`: `field` the action, `to`
    /// `{rule_id, rule_name, reason}`), after the actor's name (the Tangent system user):
    /// "skipped changing the assignee for rule “Route bugs”: the assignee is no longer …".
    nonisolated static func ruleSkipped(_ e: HistoryEntry) -> String {
        let rule = e.to?.object?["rule_name"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        let reason = e.to?.object?["reason"]?.string.flatMap { $0.isEmpty ? nil : $0 }
        let what = e.field.map(Self.issueFieldTitle).map { "skipped changing the \($0)" } ?? "skipped an action"
        return what + (rule.map { " for rule “\($0)”" } ?? " for a triage rule") + (reason.map { ": \($0)" } ?? "")
    }

    /// An issue field as a sentence names it: `assignee_id` → "assignee".
    nonisolated static func issueFieldTitle(_ f: String) -> String {
        switch f {
        case "team_id": "team"
        case "state_id": "status"
        case "assignee_id": "assignee"
        case "delegate_id", "delegate_agent_id": "delegate"
        case "project_id": "project"
        case "label_ids": "labels"
        case "cycle_id": "cycle"
        case "parent_id": "parent"
        case "project_milestone_id", "milestone_id": "milestone"
        case "due_date": "due date"
        default: (f.hasSuffix("_id") ? String(f.dropLast(3)) : f).replacingOccurrences(of: "_", with: " ")
        }
    }
}

extension Workspace {
    /// The title and body of a desktop alert for an inbox item: "TNG-2 WebSocket resume…" /
    /// "Maya Chen mentioned you".
    public func alertText(_ n: InboxNotification) -> (title: String, body: String) {
        let issue = n.issueId.flatMap { issues[$0] }
        let project = n.projectId.flatMap { projects[$0] }
        let title = issue.map { "\(identifier($0)) \($0.title)" } ?? project?.name ?? n.initiativeId.flatMap { initiatives[$0]?.name } ?? n.kind.title
        let who = author(n.actorId, agent: n.agentId)?.signature ?? "Someone"
        if let what = projectSentence(n) {
            var body = n.kind == .updateReminder || n.kind == .reminder || n.kind == .initiativeUpdateReminder ? what : "\(who) \(what)"
            if let c = n.commentId.flatMap({ comment($0) }) {
                let text = Self.plainText(c.body)
                if !text.isEmpty { body += ": " + String(text.prefix(140)) }
            }
            return (title, body)
        }
        let what: String = switch n.kind {
        case .assigned: "assigned the issue to you"
        case .mention: "mentioned you"
        case .comment: "commented"
        case .status: n.data["to_state_id"]?.string.flatMap { states[$0]?.name }.map { "changed the status to \($0)" } ?? "changed the status"
        case .priority: n.data["to"]?.int.flatMap(Priority.init(rawValue:)).map { "changed the priority to \($0.title)" } ?? "changed the priority"
        case .appRequest, .appRequestApproved, .appRequestDeclined: n.appRequestSentence(who: who)
        case .autoArchived: "archived the issue: it was closed and untouched for \(Workspace.monthsTitle(n.data["months"]?.int ?? 1))"
        default: "updated the issue"
        }
        var body = "\(who) \(what)"
        if let c = n.commentId.flatMap({ comment($0) }), n.kind == .comment || n.kind == .mention {
            let text = Self.plainText(c.body)
            if !text.isEmpty { body += ": " + String(text.prefix(140)) }
        }
        return (title, body)
    }
}

extension Workspace {
    /// What a project or update alert says after the actor's name ("posted an update: At risk"),
    /// or the whole sentence for a reminder. `nil` for issue alerts.
    public func projectSentence(_ n: InboxNotification) -> String? {
        let project = n.projectId.flatMap { projects[$0]?.name } ?? "the project"
        switch n.kind {
        case .projectIssue:
            return "added an issue to \(project)"
        case .projectDescription: return "edited the description of \(project)"
        case .projectDocument: return "added \(n.documentId.flatMap { documents[$0]?.title } ?? "a page") to \(project)"
        case .projectClosed:
            return n.data["status"]?.string == "canceled" ? "canceled \(project)" : "completed \(project)"
        case .projectAutoArchived:
            return "archived \(project): it was closed for \(Workspace.monthsTitle(n.data["months"]?.int ?? 6))"
        case .projectUpdate:
            let h = n.data["health"]?.string.flatMap(ProjectHealth.init(rawValue:))?.title
            return "posted an update on \(project)" + (h.map { ": \($0)" } ?? "")
        case .updateComment:
            let reply = n.data["thread_id"]?.string != nil && n.data["thread_id"]?.string != n.commentId
            return reply ? "replied on an update" : "commented on an update"
        case .updateMention: return "mentioned you in an update"
        case .reminder:
            let issue = n.issueId.flatMap { issues[$0] }.map { identifier($0) }
            let other = n.documentId.flatMap { documents[$0]?.title } ?? n.initiativeId.flatMap { initiatives[$0]?.name }
            return "Reminder: \(issue ?? (n.projectId == nil ? other : nil) ?? project)"
        case .updateReminder:
            return n.data["follow_up"]?.bool == true ? "Reminder: \(project) still needs an update" : "Time to post an update on \(project)"
        case .initiativeUpdate, .initiativeUpdateComment, .initiativeUpdateMention, .initiativeUpdateReminder, .initiativeOwner, .discussionComment, .discussionMention:
            return initiativeSentence(n)
        case .documentComment, .documentEdit, .documentMention, .documentShare:
            let page = n.documentId.flatMap { documents[$0]?.title } ?? "a page"
            switch n.kind {
            case .documentComment: return n.data["thread_id"]?.string != nil ? "replied on \(page)" : "commented on \(page)"
            case .documentEdit: return "made big changes to \(page)"
            case .documentMention: return "mentioned you in \(page)"
            default: return n.data["access"]?.string == "view" ? "shared \(page) with you (view)" : "shared \(page) with you"
            }
        case .projectViewEntered, .projectViewChanged:
            let view = n.data["view_name"]?.string ?? "a view"
            if n.kind == .projectViewEntered { return "moved \(project) into “\(view)”" }
            let names = (n.data["fields"]?.array ?? []).compactMap(\.string).map(Self.projectFieldTitle)
            return names.isEmpty ? "changed \(project) in “\(view)”" : "changed the \(Self.listed(names)) of \(project) in “\(view)”"
        case .customerRequest, .customerRequestAdded, .customerRequestImportant, .customerRequestCompleted, .customerRequestCanceled:
            return customerSentence(n)
        // A workspace announcement (TEAM-05).
        case .announcement: return "posted an announcement: \(n.data["title"]?.string ?? "")"
        default: return nil
        }
    }

    /// How a project-view notification names a changed project field.
    nonisolated static func projectFieldTitle(_ f: String) -> String {
        switch f {
        case "lead_id": "lead"
        case "member_ids": "members"
        case "team_ids": "teams"
        case "label_ids": "labels"
        case "start_date": "start date"
        case "target_date": "target date"
        default: f
        }
    }

    /// "a, b and c".
    nonisolated static func listed(_ items: [String]) -> String {
        items.count <= 1 ? items.joined() : items.dropLast().joined(separator: ", ") + " and " + items.last!
    }

    /// Markdown as one line of plain text for alerts: links and mentions keep their text,
    /// images and files their name, emphasis markers and tags go.
    nonisolated public static func plainText(_ markdown: String) -> String {
        var s = markdown
        for (pattern, template) in [(#"!?\[([^\]]*)\]\([^)]*\)"#, "$1"), (#"</?u>"#, ""), (#"(\*\*|~~|`)"#, ""), (#"\s+"#, " ")] {
            s = s.replacingOccurrences(of: pattern, with: template, options: .regularExpression)
        }
        return s.trimmingCharacters(in: .whitespaces)
    }
}

/// Read-only pre-import changes share the issue's timeline. Only the source
/// changes are paged, so hiding older changes never hides a comment thread.
public enum IssueActivityItem: Identifiable {
    case change(HistoryEntry, String)
    case comment(Comment)
    case imported(Int, ImportsAPI.HistoryEntry, Date)

    public var id: String {
        switch self {
        case .change(let e, _): "h:" + e.id
        case .comment(let c): "c:" + c.id
        case .imported(let index, _, _): "i:\(index)"
        }
    }

    public var date: Date {
        switch self {
        case .change(let e, _): e.date
        case .comment(let c): c.createdAt
        case .imported(_, _, let date): date
        }
    }

    public static func timeline(changes: [IssueActivityItem], comments: [Comment], imported: [ImportsAPI.HistoryEntry],
                                visible: Int, commentsOnly: Bool) -> [IssueActivityItem] {
        var rows = commentsOnly ? [] : changes
        if !commentsOnly {
            for index in imported.indices.suffix(max(0, visible)) {
                let entry = imported[index]
                rows.append(.imported(index, entry, Dates.parse(entry.at) ?? .distantPast))
            }
        }
        rows.append(contentsOf: comments.map(IssueActivityItem.comment))
        // Stable sort keeps the original order for multiple edits at the same timestamp.
        return rows.sorted { $0.date < $1.date }
    }
}
