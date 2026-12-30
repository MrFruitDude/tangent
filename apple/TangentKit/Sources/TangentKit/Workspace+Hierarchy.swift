import Foundation

/// Relation flags, the sub-issue tree and the actions on it: what a new sub-issue inherits,
/// creating several issues at once, duplicating an issue (with its sub-issues), attaching and
/// detaching children, turning a parent into a project, and the parent's sub-issue list.
/// The server's side of these rules is `server/src/relations.rs` (`docs/sync-protocol.md`).
extension Workspace {
    private func hid() -> String { UUID().uuidString.lowercased() }

    // MARK: Relation flags

    /// Issues blocked by an open issue, and open issues that block an open issue. Built once
    /// per replica revision, so list rows can ask about every issue cheaply.
    public struct RelationFlags: Equatable, Sendable {
        public var blocked: Set<String> = []
        public var blocking: Set<String> = []
    }

    public var relationFlags: RelationFlags {
        indexed("relationFlags") {
            var out = RelationFlags()
            let issues = self.issues, states = self.states
            let open = { (id: String) -> Bool in issues[id].map { states[$0.stateId]?.type.isClosed == false } ?? false }
            for r in relations.values where r.type == .blocks && open(r.issueId) && open(r.relatedIssueId) {
                out.blocked.insert(r.relatedIssueId)
                out.blocking.insert(r.issueId)
            }
            return out
        }
    }

    /// The issue this one duplicates (the first, if several), for the banner on its page.
    public func canonical(of issueId: String) -> Issue? {
        links(of: issueId).duplicateOf.first.flatMap { issues[$0.relatedIssueId] }
    }

    // MARK: Sub-issues

    /// What a new sub-issue starts with, the way the server fills it in: the parent's
    /// priority and project, its cycle (same team, not finished) and its assignee when that is
    /// me. Never labels.
    public struct SubIssueDefaults: Equatable, Sendable {
        public var teamId: String
        public var priority: Priority
        public var projectId: String?
        public var cycleId: String?
        public var assigneeId: String?
    }

    public func subIssueDefaults(parent parentId: String) -> SubIssueDefaults? {
        guard let p = issues[parentId] else { return nil }
        let cycle = p.cycleId.flatMap { cycles[$0] }.flatMap { $0.teamId == p.teamId && $0.completedAt == nil ? $0.id : nil }
        let assignee = p.assigneeId != nil && p.assigneeId == meId ? meId : nil
        return SubIssueDefaults(teamId: p.teamId, priority: p.priority, projectId: p.projectId, cycleId: cycle, assigneeId: assignee)
    }

    /// The titles the composer creates. One line (what people type) is one title, used exactly
    /// as typed apart from surrounding spaces. Several non-empty lines (a pasted list) are one
    /// title each, without list markers (`- `, `* `, `• `, `[ ] `, and `1. ` / `2) ` when a
    /// space follows, so "2.0 migration" keeps its number).
    public static func batchTitles(_ text: String) -> [String] {
        let lines = text.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
        guard lines.count > 1 else { return lines }
        return lines.compactMap { line -> String? in
            var s = line
            for marker in ["- [ ] ", "- [x] ", "* [ ] ", "[ ] ", "- ", "* ", "• "] where s.hasPrefix(marker) {
                s = String(s.dropFirst(marker.count)); break
            }
            if let dot = s.firstIndex(where: { !$0.isNumber }), dot != s.startIndex, s[dot] == "." || s[dot] == ")" {
                let rest = s[s.index(after: dot)...]
                if rest.first?.isWhitespace == true { s = String(rest) }
            }
            s = s.trimmingCharacters(in: .whitespaces)
            return s.isEmpty ? nil : s
        }
    }

    /// What an edit of the composer's title means.
    public enum ComposerTitleChange: Equatable, Sendable {
        /// Keep the new text (typing, or a paste that keeps its lines).
        case edit(String)
        /// Return was pressed: submit, with the title as it was before the line break.
        case submit(String)
    }

    /// The title field accepts several lines so a pasted list keeps them. A Return must still
    /// submit, on every platform: a change that inserts exactly one line break (wherever the
    /// caret is) is that Return, anything else is an edit.
    public static func composerTitleChange(from old: String, to new: String) -> ComposerTitleChange {
        guard new.count == old.count + 1 else { return .edit(new) }
        var i = new.startIndex, j = old.startIndex
        while j < old.endIndex, new[i] == old[j] {
            i = new.index(after: i); j = old.index(after: j)
        }
        guard new[i].isNewline, new[new.index(after: i)...] == old[j...] else { return .edit(new) }
        return .submit(old)
    }

    /// The issues a duplicate would copy: the issue, then (with `includeChildren`) its whole
    /// sub-tree, parents before children.
    public func duplicationPlan(_ id: String, includeChildren: Bool) -> [Issue] {
        guard let root = issues[id] else { return [] }
        var out = [root]
        guard includeChildren else { return out }
        var queue = [root.id]
        while !queue.isEmpty {
            let next = queue.removeFirst()
            for child in subIssues(of: next) {
                out.append(child)
                queue.append(child.id)
            }
        }
        return out
    }

    /// Copies an issue (title, description, status, priority, assignee, labels, estimate, due
    /// date, project, milestone, cycle, parent) and, if asked, its sub-issues under the copy.
    /// One batch. Returns the copy's id.
    @discardableResult
    public func duplicateIssue(_ id: String, includeChildren: Bool) -> String? {
        let plan = duplicationPlan(id, includeChildren: includeChildren)
        // A copy of a text that isn't here would be an empty one (`whenReady` loads them first).
        guard !plan.isEmpty, !plan.contains(where: \.isTextMissing) else { return nil }
        var newIds: [String: String] = [:]
        // Copies are numbered top to bottom and keep the originals' order among themselves.
        let base = issues.values.map(\.sortOrder).max() ?? 0
        // (the top copy goes above everything, like any new issue).
        var rank = Dictionary(uniqueKeysWithValues: plan.dropFirst().sorted { $0.sortOrder < $1.sortOrder }.enumerated().map { ($1.id, Double($0 + 1)) })
        rank[id] = Double(plan.count)
        var muts: [Mutation] = []
        for issue in plan {
            let nid = hid()
            newIds[issue.id] = nid
            let order = base + (rank[issue.id] ?? 1)
            var data: Row = [
                "team_id": .string(issue.teamId), "title": .string(issue.title), "description": .string(issue.description),
                "state_id": .string(issue.stateId), "priority": .from(issue.priority.rawValue),
                "label_ids": .array(issue.labelIds.map(JSON.string)), "sort_order": .number(order),
                // Explicit values (nulls included), so the server's inheritance changes nothing.
                "assignee_id": .from(issue.assigneeId), "project_id": .from(issue.projectId), "cycle_id": .from(issue.cycleId),
            ]
            if let e = issue.estimate { data["estimate"] = .from(e) }
            if let d = issue.dueDate { data["due_date"] = .string(d) }
            if let m = issue.milestoneId { data["milestone_id"] = .string(m) }
            // A copy of a child sits under the parent's copy; the top copy keeps the original's parent.
            let parent = issue.id == id ? issue.parentId : issue.parentId.flatMap { newIds[$0] }
            if let parent { data["parent_id"] = .string(parent) }
            muts.append(Mutation(entity: Issue.entity, id: nid, kind: "create", data: data))
        }
        submit(muts)
        for m in muts { patchLocal(entity: Issue.entity, id: m.id, ["created_at": .string(Dates.now()), "updated_at": .string(Dates.now()), "creator_id": .from(meId)]) }
        return newIds[id]
    }

    /// Puts existing issues under `parentId` (those that can go there without a loop).
    public func attach(_ ids: [String], to parentId: String) {
        let allowed = Set(parentCandidates(for: [parentId]).map(\.id))
        let ok = ids.filter { $0 != parentId && issues[$0]?.parentId != parentId && !descendants(of: $0).contains(parentId) && allowed.contains($0) }
        guard !ok.isEmpty else { return }
        updateIssues(ok, ["parent_id": .string(parentId)])
    }

    /// Issues that could be attached under `parentId`: not itself, its ancestors or its
    /// current children, most recent first.
    public func attachCandidates(for parentId: String) -> [Issue] {
        var ancestors = Set<String>([parentId])
        var cur = issues[parentId]?.parentId
        while let c = cur, ancestors.insert(c).inserted { cur = issues[c]?.parentId }
        return issues.values.filter { !ancestors.contains($0.id) && $0.parentId != parentId && $0.archivedAt == nil }
            .sorted { $0.updatedAt > $1.updatedAt }
    }

    /// Makes issues standalone again.
    public func detachFromParent(_ ids: [String]) {
        let ok = ids.filter { issues[$0]?.parentId != nil }
        if !ok.isEmpty { updateIssues(ok, ["parent_id": .null]) }
    }

    /// What promoting an issue to a project would do: the project's fields and the issues
    /// that land in it (the issue and its whole sub-tree, made flat).
    public struct Promotion: Equatable, Sendable {
        public var name: String
        public var description: String
        public var teamIds: [String]
        public var leadId: String?
        public var priority: Priority
        public var issueIds: [String]
    }

    public func promotion(of issueId: String) -> Promotion? {
        guard let issue = issues[issueId], !issue.isTextMissing, !subIssues(of: issueId).isEmpty else { return nil }
        let tree = [issueId] + duplicationPlan(issueId, includeChildren: true).dropFirst().map(\.id)
        var teams: [String] = []
        for id in tree { if let t = issues[id]?.teamId, !teams.contains(t) { teams.append(t) } }
        return Promotion(name: issue.title, description: issue.description, teamIds: teams, leadId: issue.assigneeId, priority: issue.priority, issueIds: tree)
    }

    /// Turns a parent issue into a project: a new project named after it (description, lead,
    /// priority, teams), and the issue and all its sub-issues become flat issues of that
    /// project. One batch. Returns the project id.
    @discardableResult
    public func promoteToProject(_ issueId: String) -> String? {
        guard let plan = promotion(of: issueId) else { return nil }
        let pid = hid()
        var data: Row = ["name": .string(plan.name), "status": .string(ProjectStatus.planned.rawValue), "description": .string(plan.description),
                         "team_ids": .from(plan.teamIds), "sort_order": .number((projects.values.map(\.sortOrder).max() ?? 0) + 1)]
        if let lead = plan.leadId { data["lead_id"] = .string(lead) }
        if plan.priority != .none { data["priority"] = .from(plan.priority.rawValue) }
        var muts = [Mutation(entity: Project.entity, id: pid, kind: "create", data: data)]
        for id in plan.issueIds {
            muts.append(Mutation(entity: Issue.entity, id: id, kind: "update", data: ["project_id": .string(pid), "parent_id": .null, "milestone_id": .null]))
        }
        submit(muts)
        patchLocal(entity: Project.entity, id: pid, ["created_at": .string(Dates.now()), "updated_at": .string(Dates.now()), "creator_id": .from(meId)])
        return pid
    }

    // MARK: Sub-issue list in the parent

    /// One person's settings for the sub-issue list on an issue page.
    public struct SubIssueListOptions: Codable, Equatable, Sendable {
        public enum Field: String, Codable, CaseIterable, Sendable { case identifier, priority, status, assignee, estimate, dueDate }
        public enum Order: String, Codable, CaseIterable, Sendable {
            case manual, status, priority, updated, created
            public var title: String {
                switch self {
                case .manual: "Manual"
                case .status: "Status"
                case .priority: "Priority"
                case .updated: "Last updated"
                case .created: "Created"
                }
            }
        }
        /// Finished (completed or canceled) children are hidden by default.
        public var hideFinished = true
        public var order: Order = .manual
        public var fields: Set<Field> = [.identifier, .status, .assignee]
        public init() {}

        /// Fields a stored value leaves out (or does not know) keep their defaults.
        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            if let v = try? c.decodeIfPresent(Bool.self, forKey: .hideFinished) { hideFinished = v }
            if let v = try? c.decodeIfPresent(String.self, forKey: .order), let o = Order(rawValue: v) { order = o }
            if let v = try? c.decodeIfPresent([String].self, forKey: .fields) { fields = Set(v.compactMap(Field.init(rawValue:))) }
        }
    }

    /// The `user_preferences` key of the sub-issue list settings.
    public static let subIssueListKey = "sub_issue_list"

    private var mySubIssueListRow: UserPreference? {
        guard let me = meId else { return nil }
        return userPreferences.values.first { $0.userId == me && $0.key == Self.subIssueListKey }
    }

    /// My sub-issue list settings, from my synced settings row (the defaults until I change one).
    public var subIssueListOptions: SubIssueListOptions {
        guard let row = mySubIssueListRow, row.value != .null,
              let o = try? JSONCoding.decoder.decode(SubIssueListOptions.self, from: JSONCoding.encode(row.value)) else { return .init() }
        return o
    }

    /// Saves my sub-issue list settings to my synced settings row (created on first change).
    public func setSubIssueListOptions(_ options: SubIssueListOptions) {
        guard let me = meId, let value = try? JSONCoding.decoder.decode(JSON.self, from: JSONCoding.encode(options)) else { return }
        if let row = mySubIssueListRow {
            submit([Mutation(entity: UserPreference.entity, id: row.id, kind: "update", data: ["value": value])])
        } else {
            let id = hid()
            submit([Mutation(entity: UserPreference.entity, id: id, kind: "create", data: ["key": .string(Self.subIssueListKey), "value": value])])
            patchLocal(entity: UserPreference.entity, id: id, ["user_id": .string(me)])
        }
    }

    /// The UserDefaults key under which older builds kept my sub-issue list settings on one
    /// device, before they moved into my synced settings row.
    public func deviceSubIssueListKey() -> String? { meId.map { "subIssueOptions." + $0 } }

    /// Moves sub-issue list settings an older build saved on this device (`data`, its JSON)
    /// into my synced settings row. My synced row wins when I already have one; settings equal
    /// to the defaults need no row. Returns true when the device copy is no longer needed (the
    /// caller then deletes it), false when it should be kept for a later try (not signed in,
    /// or nothing synced yet).
    @discardableResult
    public func adoptDeviceSubIssueListOptions(_ data: Data, synced: Bool) -> Bool {
        guard meId != nil, synced else { return false }
        guard let o = try? JSONCoding.decoder.decode(SubIssueListOptions.self, from: data) else { return true }
        if mySubIssueListRow == nil, o != SubIssueListOptions() { setSubIssueListOptions(o) }
        return true
    }

    /// The children to show under `parentId` with these options, and how many finished ones
    /// are hidden.
    public func subIssueList(_ parentId: String, _ options: SubIssueListOptions) -> (shown: [Issue], hiddenFinished: Int) {
        let all = subIssues(of: parentId)
        let closed = { (i: Issue) in self.states[i.stateId]?.type.isClosed == true }
        let shown = options.hideFinished ? all.filter { !closed($0) } : all
        let sorted: [Issue]
        switch options.order {
        case .manual: sorted = shown
        case .status: sorted = shown.sorted { (states[$0.stateId]?.type.rank ?? 9, -$0.sortOrder) < (states[$1.stateId]?.type.rank ?? 9, -$1.sortOrder) }
        case .priority: sorted = shown.sorted { ($0.priority.rank, -$0.sortOrder) < ($1.priority.rank, -$1.sortOrder) }
        case .updated: sorted = shown.sorted { $0.updatedAt > $1.updatedAt }
        case .created: sorted = shown.sorted { $0.createdAt > $1.createdAt }
        }
        return (sorted, all.count - shown.count)
    }

    // MARK: Team settings

    /// Close a parent when all its sub-issues finish / close open sub-issues when the parent finishes.
    public func setSubIssueSync(team teamId: String, closeParent: Bool? = nil, closeChildren: Bool? = nil) {
        var fields: Row = [:]
        if let closeParent { fields["auto_close_parent"] = .bool(closeParent) }
        if let closeChildren { fields["auto_close_children"] = .bool(closeChildren) }
        if !fields.isEmpty { updateTeam(teamId, fields) }
    }
}
