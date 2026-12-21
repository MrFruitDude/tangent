import Foundation

// Issue labels beyond toggling: groups, scopes, creating from the picker, cross-team matching,
// archive, delete, merge, moving between the workspace and a team, usage and references.
// The server enforces the same rules (server/src/labels.rs); these keep the UI from offering
// what it would refuse.

/// What the label picker makes of typed text: `Name`, or `Group/Name` to put the label in a
/// group (made when it does not exist yet). Spaces are tidied; `nil` when there is no name.
public struct LabelInput: Equatable, Sendable {
    public var group: String?
    public var name: String

    public init(group: String? = nil, name: String) {
        self.group = group
        self.name = name
    }

    /// `Group:Name` works as `Group/Name`; the first separator splits.
    public static func parse(_ text: String) -> LabelInput? {
        func tidy(_ s: Substring) -> String { s.split(whereSeparator: \.isWhitespace).joined(separator: " ") }
        guard let slash = text.firstIndex(where: { $0 == "/" || $0 == ":" }) else {
            let name = tidy(Substring(text))
            return name.isEmpty ? nil : LabelInput(name: name)
        }
        let group = tidy(text[..<slash])
        // Only the first slash splits; a name cannot hold another one.
        let name = tidy(text[text.index(after: slash)...])
        guard !name.isEmpty, !name.contains("/") else { return nil }
        return LabelInput(group: group.isEmpty ? nil : group, name: name)
    }
}

/// Usage of one label, from `GET /api/labels/usage`: issues the viewer can see that carry it,
/// and when it was last applied in a team they can see.
public struct LabelUsage: Decodable, Hashable, Sendable {
    public var id: String
    public var issues: Int
    public var lastAppliedAt: String?

    public init(id: String, issues: Int, lastAppliedAt: String?) {
        (self.id, self.issues, self.lastAppliedAt) = (id, issues, lastAppliedAt)
    }

    enum CodingKeys: String, CodingKey { case id, issues, lastAppliedAt = "last_applied_at" }

    public var lastApplied: Date? { Dates.parse(lastAppliedAt) }
}

extension SyncEngine {
    public func labelUsage() async throws -> [String: LabelUsage] {
        guard let req = request("/api/labels/usage") else { throw SyncError.badResponse(0) }
        struct Response: Decodable { var labels: [LabelUsage] }
        let list = try JSONDecoder().decode(Response.self, from: try await send(req)).labels
        return Dictionary(list.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
    }
}

extension Workspace {
    /// Built-in property names a label cannot use (the server's `labels::RESERVED`).
    public static let reservedLabelNames: Set<String> = [
        "status", "priority", "estimate", "assignee", "creator", "project", "cycle", "milestone", "team", "title",
        "description", "due date", "label", "labels", "no label", "parent", "sub-issue", "sub-issues", "created",
        "updated", "completed", "canceled", "archived", "subscriber",
    ]
    public static let labelGroupLimit = 250

    /// Why `name` cannot be a label name, or nil when it can.
    public static func labelNameProblem(_ name: String) -> String? {
        let n = name.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        if n.isEmpty { return "A label needs a name" }
        if n.count > 60 { return "Label names are at most 60 characters" }
        if n.contains("/") { return "Label names cannot contain \"/\"" }
        if reservedLabelNames.contains(n.lowercased()) { return "\"\(n)\" is a built-in property" }
        return nil
    }

    private func newLabelId() -> String { UUID().uuidString.lowercased() }

    // MARK: Reading

    /// Labels (not groups) sorted by group then name.
    public var sortedLabelsGrouped: [Label] {
        labels.values.filter { !$0.isGroup }.sorted { (labelPath($0).lowercased(), $0.teamId ?? "") < (labelPath($1).lowercased(), $1.teamId ?? "") }
    }

    public var labelGroups: [Label] {
        labels.values.filter(\.isGroup).sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    public func labels(inGroup id: String) -> [Label] {
        labels.values.filter { $0.parentId == id }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// "Group/Name" for a label in a group, else its name.
    public func labelPath(_ l: Label) -> String {
        if let p = l.parentId, let g = labels[p] { return "\(g.name)/\(l.name)" }
        return l.name
    }

    /// Hover text for a label wherever it is applied: its path and description.
    public func labelTooltip(_ id: String) -> String? {
        guard let l = labels[id] else { return nil }
        var parts = [labelPath(l)]
        if let d = l.description { parts.append(d) }
        if l.isArchived { parts.append("Archived") }
        return parts.joined(separator: " — ")
    }

    /// Labels usable on issues of every team in `teamIds`: not a group, not archived (nor in an
    /// archived group), and the workspace's or (with one team) that team's.
    public func applicableLabels(teams teamIds: Set<String>) -> [Label] {
        sortedLabelsGrouped.filter { l in
            guard !l.isArchived, !(l.parentId.flatMap { labels[$0] }?.isArchived ?? false) else { return false }
            guard let t = l.teamId else { return true }
            // A team's labels serve its sub-teams too (TEAM-21).
            return teamIds.isEmpty || teamIds.allSatisfy { teamsLending(to: $0).contains(t) }
        }
    }

    /// Labels a picker for `issueIds` offers: those usable in all their teams, plus each team's
    /// own labels when one name exists in every team (they behave as one).
    public func pickerLabels(for issueIds: [String]) -> [Label] {
        let teams = Set(issueIds.compactMap { issues[$0]?.teamId })
        if teams.count <= 1 { return applicableLabels(teams: teams) }
        var out = applicableLabels(teams: teams)
        var seen = Set(out.map(labelKey))
        for l in sortedLabelsGrouped where l.teamId != nil && !l.isArchived && !seen.contains(labelKey(l)) {
            let key = labelKey(l)
            if teams.allSatisfy({ t in equivalentLabel(l.id, team: t) != nil }) && labels[l.id].map(labelKey) == key {
                out.append(l)
                seen.insert(key)
            }
        }
        return out
    }

    // MARK: Cross-team matching

    /// Labels with the same key are one label across teams: the group name (if any) and the
    /// name, ignoring case.
    public func labelKey(_ l: Label) -> String { labelPath(l).lowercased() }

    /// The one id that stands for every label of this key (the smallest id), for sections.
    public func canonicalLabel(_ id: String) -> String? {
        guard let l = labels[id], !l.isGroup else { return nil }
        let index = indexed("labelCanonical") {
            Dictionary(labels.values.filter { !$0.isGroup }.map { (labelKey($0), $0.id) }, uniquingKeysWith: min)
        }
        return index[labelKey(l)]
    }

    /// Whether two label ids name the same label, across teams.
    public func sameLabel(_ a: String, _ b: String) -> Bool {
        if a == b { return true }
        guard let x = labels[a], let y = labels[b], !x.isGroup, !y.isGroup else { return false }
        return labelKey(x) == labelKey(y)
    }

    /// The label `id` stands for in team `team`: itself when usable there, else that team's (or
    /// the workspace's) label of the same name.
    public func equivalentLabel(_ id: String, team: String) -> String? {
        guard let l = labels[id] else { return nil }
        if l.teamId == nil || l.teamId == team || l.teamId.map(teamsLending(to: team).contains) == true { return id }
        let key = labelKey(l)
        return labels.values.first { !$0.isGroup && ($0.teamId == team || $0.teamId == nil) && labelKey($0) == key }?.id
    }

    /// Same-named labels in two or more teams and in no workspace label: candidates to promote
    /// to one workspace label. Each entry lists the label ids, the one to keep first.
    public var promotableLabels: [[String]] {
        let teamLabels = labels.values.filter { $0.teamId != nil && !$0.isGroup && $0.parentId == nil }
        let byName = Dictionary(grouping: teamLabels, by: labelKey)
        return byName.compactMap { key, list -> [String]? in
            guard Set(list.compactMap(\.teamId)).count > 1,
                  !labels.values.contains(where: { $0.teamId == nil && !$0.isGroup && labelKey($0) == key }) else { return nil }
            let usage = labelIssueCounts
            return list.sorted { (usage[$0.id] ?? 0, $1.id) > (usage[$1.id] ?? 0, $0.id) }.map(\.id)
        }.sorted { (labels[$0[0]]?.name ?? "") < (labels[$1[0]]?.name ?? "") }
    }

    /// Promotes same-named team labels to one workspace label: the first moves to the
    /// workspace, the rest merge into it. One batch, so the server applies it together.
    public func promoteLabels(_ ids: [String]) {
        guard let keep = ids.first, ids.count > 1 else { return }
        var muts = [Mutation(entity: Label.entity, id: keep, kind: "update", data: ["team_id": .null])]
        muts += ids.dropFirst().map { Mutation(entity: Label.entity, id: $0, kind: "update", data: ["merge_into": .string(keep)]) }
        submit(muts)
    }

    // MARK: Applying

    /// An issue's labels after toggling `id`: picking a label of a single-pick group replaces
    /// that group's other label.
    public func labelsAfterToggle(_ current: [String], _ id: String) -> [String] {
        var out = current
        if let i = out.firstIndex(of: id) {
            out.remove(at: i)
            return out
        }
        if let p = labels[id]?.parentId, labels[p]?.exclusive == true {
            out.removeAll { labels[$0]?.parentId == p }
        }
        out.append(id)
        return out
    }

    /// Toggles a label on issues as a picker does: on when any issue lacks it, else off. Each
    /// issue gets the label of the same name usable in its own team.
    public func applyLabel(_ ids: [String], _ labelId: String) {
        let ids = ids.filter { issues[$0]?.archivedAt == nil }
        let have = ids.allSatisfy { id in issues[id].map { i in i.labelIds.contains { sameLabel($0, labelId) } } ?? true }
        let muts = ids.compactMap { id -> Mutation? in
            guard let issue = issues[id] else { return nil }
            var list = issue.labelIds
            if have {
                list.removeAll { sameLabel($0, labelId) }
            } else {
                guard let own = equivalentLabel(labelId, team: issue.teamId), !list.contains(own) else { return nil }
                list = labelsAfterToggle(list, own)
            }
            guard list != issue.labelIds else { return nil }
            return Mutation(entity: Issue.entity, id: id, kind: "update", data: ["label_ids": .array(list.map(JSON.string))])
        }
        if !muts.isEmpty { submit(muts) }
    }

    // MARK: Creating

    @discardableResult
    public func createLabel(name: String, teamId: String?, color: String? = nil, description: String? = nil,
                            parentId: String? = nil, isGroup: Bool = false, exclusive: Bool = false) -> String {
        let id = newLabelId()
        submit([labelCreate(id, name: name, teamId: teamId, color: color, description: description, parentId: parentId, isGroup: isGroup, exclusive: exclusive)])
        patchLocal(entity: Label.entity, id: id, ["created_at": .string(Dates.now())])
        return id
    }

    private func labelCreate(_ id: String, name: String, teamId: String?, color: String?, description: String?,
                             parentId: String?, isGroup: Bool, exclusive: Bool) -> Mutation {
        var data: Row = ["name": .string(name), "team_id": .from(teamId), "is_group": .bool(isGroup), "exclusive": .bool(exclusive)]
        // A stable colour per name, so the same label typed twice gets the same colour.
        let seed = name.lowercased().unicodeScalars.reduce(0) { ($0 &* 31 &+ Int($1.value)) & 0xFFFF }
        data["color"] = .string(color ?? Self.labelColors[seed % Self.labelColors.count])
        if let description, !description.isEmpty { data["description"] = .string(description) }
        if let parentId { data["parent_id"] = .string(parentId) }
        return Mutation(entity: Label.entity, id: id, kind: "create", data: data)
    }

    /// Colours new labels get when none is chosen.
    public static let labelColors = ["#EB5757", "#F2994A", "#F2C94C", "#4CB782", "#26B5CE", "#4EA7FC", "#6E79D6", "#BB87FC", "#F7C8C1", "#8A8F98"]

    /// What typing `text` in the picker would do for issues of `teamId` (nil: the workspace):
    /// the existing label it names, or the label (and group) it would create.
    public enum LabelPick: Equatable, Sendable {
        case existing(String)
        case create(name: String, groupId: String?, newGroup: String?, teamId: String?)
        case invalid(String)
    }

    public func labelPick(_ text: String, teamId: String?) -> LabelPick? {
        guard let input = LabelInput.parse(text) else { return nil }
        if let p = Self.labelNameProblem(input.name) { return .invalid(p) }
        if let g = input.group, let p = Self.labelNameProblem(g) { return .invalid(p) }
        let inScope = { (l: Label) in l.teamId == nil || l.teamId == teamId }
        var groupId: String?
        if let g = input.group {
            groupId = labels.values.first { $0.isGroup && inScope($0) && $0.name.caseInsensitiveCompare(g) == .orderedSame }?.id
        }
        let existing = labels.values.first {
            !$0.isGroup && inScope($0) && $0.name.caseInsensitiveCompare(input.name) == .orderedSame && $0.parentId == groupId
                && (input.group == nil || groupId != nil)
        }
        if let existing { return existing.isArchived ? .invalid("\"\(existing.name)\" is archived") : .existing(existing.id) }
        // Names are unique in a scope whatever the group (the server's rule).
        if let other = labels.values.first(where: { !$0.isGroup && inScope($0) && $0.name.caseInsensitiveCompare(input.name) == .orderedSame }) {
            return .invalid("\"\(labelPath(other))\" already exists")
        }
        // A label made inside an existing group takes the group's scope.
        var scope = teamId
        if let groupId, let g = labels[groupId] {
            if labels(inGroup: groupId).count >= Self.labelGroupLimit { return .invalid("\"\(g.name)\" is full (\(Self.labelGroupLimit) labels)") }
            scope = g.teamId
        }
        return .create(name: input.name, groupId: groupId, newGroup: groupId == nil ? input.group : nil, teamId: scope)
    }

    /// Creates the label (and its group) `text` names in `teamId`'s scope if needed, and
    /// applies it to `issueIds`, all in one batch. Returns the label id.
    @discardableResult
    public func createLabelFromPicker(_ text: String, teamId: String?, applyTo issueIds: [String]) -> String? {
        guard let pick = labelPick(text, teamId: teamId) else { return nil }
        switch pick {
        case .invalid: return nil
        case .existing(let id):
            applyLabel(issueIds, id)
            return id
        case .create(let name, let groupId, let newGroup, let team):
            var muts: [Mutation] = []
            var parent = groupId
            if let newGroup {
                let gid = newLabelId()
                // A group the picker makes starts single-pick; settings can switch it.
                muts.append(labelCreate(gid, name: newGroup, teamId: team, color: nil, description: nil, parentId: nil, isGroup: true, exclusive: true))
                parent = gid
            }
            let id = newLabelId()
            muts.append(labelCreate(id, name: name, teamId: team, color: nil, description: nil, parentId: parent, isGroup: false, exclusive: false))
            for issueId in issueIds {
                guard let issue = issues[issueId] else { continue }
                var list = issue.labelIds
                if let parent, labels[parent]?.exclusive == true { list.removeAll { labels[$0]?.parentId == parent } }
                list.append(id)
                muts.append(Mutation(entity: Issue.entity, id: issueId, kind: "update", data: ["label_ids": .array(list.map(JSON.string))]))
            }
            submit(muts)
            return id
        }
    }

    // MARK: Managing

    public func updateLabel(_ id: String, _ fields: Row) {
        guard labels[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: Label.entity, id: id, kind: "update", data: fields)])
    }

    /// Why `ids` can't join `group`, or nil: labels join groups of their own scope, and a group
    /// holds at most `labelGroupLimit` labels (labels already in it don't count twice).
    public func groupProblem(_ ids: [String], into group: String?) -> String? {
        guard let group, let g = labels[group] else { return nil }
        let joining = ids.compactMap { labels[$0] }.filter { $0.parentId != group }
        if joining.contains(where: { $0.teamId != g.teamId }) { return "Labels join groups of their own scope; move them first." }
        if labels(inGroup: group).count + joining.count > Self.labelGroupLimit { return "\(g.name) can hold at most \(Self.labelGroupLimit) labels." }
        return nil
    }

    /// Puts labels in a group (nil: no group), in one batch, so a refused one moves none. Every
    /// caller (the bulk Group action, the row menu, automation) goes through `groupProblem`
    /// first; returns the problem and sends nothing when there is one.
    @discardableResult
    public func setLabelsParent(_ ids: [String], _ group: String?) -> String? {
        if let p = groupProblem(ids, into: group) { return p }
        let muts = ids.filter { labels[$0] != nil && labels[$0]?.parentId != group }.map {
            Mutation(entity: Label.entity, id: $0, kind: "update", data: ["parent_id": .from(group)])
        }
        if !muts.isEmpty { submit(muts) }
        return nil
    }

    public func setLabelsArchived(_ ids: [String], _ archived: Bool) {
        let muts = ids.filter { labels[$0] != nil }.map {
            Mutation(entity: Label.entity, id: $0, kind: "update", data: ["archived_at": archived ? .string(Dates.now()) : .null])
        }
        if !muts.isEmpty { submit(muts) }
    }

    /// Deletes labels for good; the server strips them from every issue.
    public func deleteLabels(_ ids: [String]) {
        let muts = ids.filter { labels[$0] != nil }.map { Mutation(entity: Label.entity, id: $0, kind: "delete") }
        guard !muts.isEmpty else { return }
        submit(muts)
    }

    /// Merges `sources` into `target`: their issues carry the target and they are deleted.
    public func mergeLabels(_ sources: [String], into target: String) {
        let ids = sources.filter { $0 != target && labels[$0] != nil }
        guard labels[target] != nil, !ids.isEmpty else { return }
        submit(ids.map { Mutation(entity: Label.entity, id: $0, kind: "update", data: ["merge_into": .string(target)]) })
    }

    /// Moves labels to a team (or the workspace with nil). A group takes its labels along; a
    /// label in a group that is not moving leaves its group.
    public func moveLabels(_ ids: [String], toTeam team: String?) {
        let set = Set(ids)
        let muts = ids.compactMap { id -> Mutation? in
            guard let l = labels[id], l.teamId != team else { return nil }
            if let p = l.parentId, set.contains(p) { return nil } // moves with its group
            var data: Row = ["team_id": .from(team)]
            if l.parentId != nil { data["parent_id"] = .null }
            return Mutation(entity: Label.entity, id: id, kind: "update", data: data)
        }
        if !muts.isEmpty { submit(muts) }
    }

    /// Why moving `ids` into `team` would be refused (issues of other teams carry them), or nil.
    /// Issues of the team's sub-teams don't count: they use the labels of every team above.
    public func moveProblem(_ ids: [String], toTeam team: String?) -> String? {
        guard let team else { return nil }
        let all = Set(ids + ids.flatMap { labels(inGroup: $0).map(\.id) })
        let below = teamAndSubTeams(team)
        let n = issues.values.filter { !below.contains($0.teamId) && $0.labelIds.contains { all.contains($0) } }.count
        return n == 0 ? nil : "\(n) issue\(n == 1 ? "" : "s") in other teams use \(ids.count == 1 ? "this label" : "these labels")"
    }

    // MARK: Usage and references

    /// Issues on this replica carrying each label.
    public var labelIssueCounts: [String: Int] {
        indexed("labelIssueCounts") {
            var out: [String: Int] = [:]
            for i in issues.values { for l in i.labelIds { out[l, default: 0] += 1 } }
            return out
        }
    }

    /// Issues carrying the label (or, for a group, any of its labels), with same-named labels
    /// of other teams when `acrossTeams`.
    public func issueIds(withLabel id: String, acrossTeams: Bool = true) -> [String] {
        guard let l = labels[id] else { return [] }
        let ids = l.isGroup ? Set(labels(inGroup: id).map(\.id)) : [id]
        return issues.values.filter { i in
            i.labelIds.contains { x in ids.contains(x) || (acrossTeams && !l.isGroup && sameLabel(x, id)) }
        }.map(\.id)
    }

    /// Where a label is relied on: saved views whose filters name it or a same-named label of
    /// another team (they filter as one; nested groups included), and intake addresses whose
    /// presets add it by name.
    public func labelReferences(_ id: String, intake: [InboundToken] = []) -> [String] {
        guard let l = labels[id] else { return [] }
        func names(_ f: JSON) -> Bool {
            let conds = f.object?["conditions"]?.array ?? []
            if conds.contains(where: { c in c.object?["field"]?.string == "label" && (c.object?["values"]?.array ?? []).contains { $0.string.map { sameLabel($0, id) } ?? false } }) { return true }
            return (f.object?["groups"]?.array ?? []).contains(where: names)
        }
        var out = views.values.filter { names($0.filters) }.map { "View: \($0.name)" }.sorted()
        // Triage and SLA rules whose filter names the label (or, for a group, one of its labels),
        // or that add it.
        let ids = l.isGroup ? Set(labels(inGroup: id).map(\.id) + [id]) : [id]
        func hits(_ x: String) -> Bool { ids.contains(x) || (!l.isGroup && sameLabel(x, id)) }
        func filterNames(_ f: ViewFilter) -> Bool {
            f.conditions.contains { $0.field == .label && $0.values.contains { $0.map(hits) ?? false } } || f.groups.contains(where: filterNames)
        }
        out += allRules.values.filter { r in
            filterNames(r.filter) || (r.actions["label_ids"]?.array ?? []).contains { $0.string.map(hits) ?? false }
        }
        .sorted { ($0.kind == .triage ? 0 : 1, $0.position, $0.name) < ($1.kind == .triage ? 0 : 1, $1.position, $1.name) }
        .map { $0.kind == .triage ? "Triage rule: \($0.name)" : "SLA: \($0.name)" }
        out += intake.filter { t in (t.teamId == l.teamId || l.teamId == nil) && (t.template?.labels ?? []).contains { $0.caseInsensitiveCompare(l.name) == .orderedSame } }
            .map { "Intake: \($0.label ?? $0.emailDisplay ?? "address")" }.sorted()
        return out
    }

    // MARK: Team scope (PROP-08)

    /// A team's labels page: its own labels, and those it inherits from each team above it,
    /// nearest first. Groups come before loose labels, each group followed by its labels.
    public func teamLabelList(_ team: String) -> (own: [Label], inherited: [(teamId: String, labels: [Label])]) {
        func ordered(_ teamId: String) -> [Label] {
            let mine = labels.values.filter { $0.teamId == teamId }
            let byName = { (a: Label, b: Label) in a.name.localizedCaseInsensitiveCompare(b.name) == .orderedAscending }
            var out: [Label] = []
            for g in mine.filter(\.isGroup).sorted(by: byName) { out.append(g); out += mine.filter { $0.parentId == g.id }.sorted(by: byName) }
            out += mine.filter { !$0.isGroup && ($0.parentId == nil || labels[$0.parentId!]?.teamId != teamId) }.sorted(by: byName)
            return out
        }
        let above = teamAncestors(team).map { (teamId: $0, labels: ordered($0)) }.filter { !$0.labels.isEmpty }
        return (ordered(team), above)
    }

    /// Whether I may edit label `id` on the labels page of `team` (nil: the workspace page). A
    /// team's page edits only that team's labels (inherited ones are edited at their own team),
    /// and only when that team lets me edit its labels.
    public func mayEditLabel(_ id: String, from team: String?) -> Bool {
        guard let l = labels[id] else { return false }
        if let team, l.teamId != team { return false }
        guard let owner = l.teamId else { return true }
        return teams[owner].map { TeamRules.mayEdit(self, team: $0, area: .labels) } ?? false
    }

    /// The sub-teams (at any depth) that inherit a team label, by name.
    public func labelUsers(_ id: String) -> [String] {
        guard let owner = labels[id]?.teamId else { return [] }
        return teams.values.filter { $0.id != owner && teamAncestors($0.id).contains(owner) }
            .sorted { (teamAncestors($0.id).count, $0.name) < (teamAncestors($1.id).count, $1.name) }.map(\.id)
    }
}
