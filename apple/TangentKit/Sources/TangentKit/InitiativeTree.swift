import Foundation

// Sub-initiatives and everything that rolls up through them (init-advanced): several parents and
// five levels (server/src/initiative_tree.rs checks it again), the nested overview with collapse,
// context parents and descendant project counts, the health roll-up, project tabs on an
// initiative, the milestone filter, initiative labels, team initiatives, the changes an update
// carries, the combined update feed, and the per-project completion curves of the initiative graph.

/// An initiative under a parent (`initiative_parents`). An initiative may have several.
public struct InitiativeParent: Record {
    public static let entity = "initiative_parents"
    public let id: String
    public var initiativeId: String
    public var parentId: String
    public var sortOrder: Double
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let i = row["initiative_id"]?.string, let p = row["parent_id"]?.string else { return nil }
        (self.id, initiativeId, parentId) = (id, i, p)
        sortOrder = row["sort_order"]?.double ?? 0
        createdAt = Dates.parse(row["created_at"]?.string) ?? .distantPast
    }
}

/// A workspace label for initiatives, or a group of them (one level; single-choice when `exclusive`).
public struct InitiativeLabel: Record, Identifiable {
    public static let entity = "initiative_labels"
    public let id: String
    public var name: String
    public var color: String
    public var description: String?
    public var isGroup: Bool
    public var exclusive: Bool
    public var parentId: String?

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        (self.id, self.name) = (id, name)
        color = row["color"]?.string ?? "#8A8F98"
        description = row["description"]?.string
        isGroup = row["is_group"]?.bool ?? false
        exclusive = row["exclusive"]?.bool ?? false
        parentId = row["parent_id"]?.string
    }
}

/// My display choices for initiatives, synced in `user_preferences` (key `initiative_tree`).
public struct InitiativeTreeOptions: Codable, Hashable, Sendable {
    /// Initiatives whose sub-initiatives are folded away.
    public var collapsed: [String] = []
    /// Project lists show only an initiative's own projects, not its sub-initiatives'.
    public var directProjectsOnly = false
    /// The Updates tab also lists sub-initiatives' and projects' updates.
    public var includeSubUpdates = false
    /// Teams whose sidebar shows the initiatives they lead.
    public var sidebarTeams: [String] = []
    /// The overview without the tree (T): every initiative as its own row.
    public var flat = false

    public init() {}

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        collapsed = (try? c.decodeIfPresent([String].self, forKey: .collapsed)) ?? []
        directProjectsOnly = (try? c.decodeIfPresent(Bool.self, forKey: .directProjectsOnly)) ?? false
        includeSubUpdates = (try? c.decodeIfPresent(Bool.self, forKey: .includeSubUpdates)) ?? false
        sidebarTeams = (try? c.decodeIfPresent([String].self, forKey: .sidebarTeams)) ?? []
        flat = (try? c.decodeIfPresent(Bool.self, forKey: .flat)) ?? false
    }
}

/// One line of the nested overview.
public struct InitiativeTreeRow: Hashable, Sendable, Identifiable {
    /// The path from the top ("a/b/c"): an initiative with two parents shows under both.
    public var id: String
    public var initiativeId: String
    public var depth: Int
    /// Shown only to place a matching sub-initiative (greyed): it is not in the list itself.
    public var context: Bool
    public var hasChildren: Bool
    public var expanded: Bool
}

/// Which milestones the initiative's milestone filter reads.
public enum MilestoneScope: String, CaseIterable, Sendable {
    case next, completed
    public var title: String { self == .next ? "Next milestone" : "Completed milestones" }
}

/// One entry of the Updates tab when it also pulls in sub-initiatives and projects.
public enum InitiativeFeedUpdate: Hashable, Sendable, Identifiable {
    case initiative(InitiativeUpdate)
    case project(ProjectUpdate)

    public var id: String {
        switch self {
        case .initiative(let u): "i:" + u.id
        case .project(let u): "p:" + u.id
        }
    }

    public var createdAt: Date {
        switch self {
        case .initiative(let u): u.createdAt
        case .project(let u): u.createdAt
        }
    }
}

extension Workspace {
    /// How deep initiatives nest: an initiative and four levels above or below it.
    public static let initiativeMaxDepth = 5
    /// The `user_preferences` key of `InitiativeTreeOptions`.
    public static let initiativeTreeKey = "initiative_tree"

    // MARK: Records

    /// Every parent link, oldest first.
    public var initiativeParentLinks: [InitiativeParent] {
        indexed("initiativeParentLinks") {
            rawRows(InitiativeParent.entity).values.compactMap(InitiativeParent.init(row:))
                .sorted { ($0.createdAt, $0.id) < ($1.createdAt, $1.id) }
        }
    }

    public var initiativeLabels: [String: InitiativeLabel] {
        indexed("initiativeLabels") {
            Dictionary(rawRows(InitiativeLabel.entity).values.compactMap(InitiativeLabel.init(row:)).map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        }
    }

    /// Child → parents and parent → children, from the links, plus `parent_id` for initiatives a
    /// server without links describes.
    private var initiativeEdges: (up: [String: [String]], down: [String: [String]]) {
        indexed("initiativeEdges") {
            var up: [String: [String]] = [:], down: [String: [String]] = [:]
            var order: [String: Double] = [:]
            for l in initiativeParentLinks where initiatives[l.initiativeId] != nil && initiatives[l.parentId] != nil {
                up[l.initiativeId, default: []].append(l.parentId)
                down[l.parentId, default: []].append(l.initiativeId)
                order["\(l.parentId)>\(l.initiativeId)"] = l.sortOrder
            }
            for i in initiatives.values where up[i.id] == nil {
                if let p = i.parentId, initiatives[p] != nil {
                    up[i.id] = [p]
                    down[p, default: []].append(i.id)
                }
            }
            for (p, kids) in down {
                down[p] = kids.sorted { a, b in
                    let (oa, ob) = (order["\(p)>\(a)"] ?? 0, order["\(p)>\(b)"] ?? 0)
                    return oa != ob ? oa < ob : (initiatives[a]?.name ?? "") < (initiatives[b]?.name ?? "")
                }
            }
            return (up, down)
        }
    }

    /// An initiative's parents, the first (its `parent_id`) first.
    public func parentIds(of id: String) -> [String] { initiativeEdges.up[id] ?? [] }

    /// Its direct sub-initiatives, in their order under it.
    public func childIds(of id: String) -> [String] { initiativeEdges.down[id] ?? [] }

    /// Every initiative below it, each once, nearest first.
    public func descendantIds(of id: String) -> [String] {
        var seen: Set<String> = [id], out: [String] = [], queue = childIds(of: id)
        while !queue.isEmpty {
            let next = queue.removeFirst()
            guard seen.insert(next).inserted else { continue }
            out.append(next)
            queue.append(contentsOf: childIds(of: next))
        }
        return out
    }

    /// Every initiative above it.
    public func ancestorIds(of id: String) -> Set<String> {
        var out = Set<String>(), queue = parentIds(of: id)
        while let next = queue.popLast() {
            if out.insert(next).inserted { queue.append(contentsOf: parentIds(of: next)) }
        }
        return out
    }

    /// Levels from `id` up its longest chain of parents (`id` counts as one).
    func levelsUp(_ id: String, _ guardSet: Set<String> = []) -> Int {
        guard !guardSet.contains(id) else { return 0 }
        return 1 + (parentIds(of: id).map { levelsUp($0, guardSet.union([id])) }.max() ?? 0)
    }

    /// Levels from `id` down its longest chain of sub-initiatives (`id` counts as one).
    func levelsDown(_ id: String, _ guardSet: Set<String> = []) -> Int {
        guard !guardSet.contains(id) else { return 0 }
        return 1 + (childIds(of: id).map { levelsDown($0, guardSet.union([id])) }.max() ?? 0)
    }

    /// Why `child` cannot go under `parent`, or nil when it can (the server's rules).
    public func nestingProblem(_ child: String, under parent: String) -> String? {
        guard initiatives[child] != nil, initiatives[parent] != nil else { return "That initiative no longer exists." }
        if child == parent { return "An initiative can't be its own parent." }
        if parentIds(of: child).contains(parent) { return "It's already under that initiative." }
        if descendantIds(of: child).contains(parent) { return "That would put the initiative inside itself." }
        if levelsUp(parent) + levelsDown(child) > Self.initiativeMaxDepth { return "Initiatives nest at most \(Self.initiativeMaxDepth) levels deep." }
        return nil
    }

    /// Initiatives `child` may be put under.
    public func parentOptions(for child: String) -> [Initiative] {
        initiatives.values.filter { nestingProblem(child, under: $0.id) == nil }
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// Puts `child` under `parent` as well (dragging one onto another, "Add sub-initiative",
    /// "Add parent initiative"). The first parent also becomes its `parent_id`.
    @discardableResult
    public func addParent(_ parent: String, to child: String) -> Bool {
        guard nestingProblem(child, under: parent) == nil else { return false }
        let id = makeId()
        let order = (childIds(of: parent).compactMap { c in initiativeParentLinks.first { $0.parentId == parent && $0.initiativeId == c }?.sortOrder }.max() ?? 0) + 1
        submit([Mutation(entity: InitiativeParent.entity, id: id, kind: "create",
                         data: ["initiative_id": .string(child), "parent_id": .string(parent), "sort_order": .number(order)])])
        patchLocal(entity: InitiativeParent.entity, id: id, ["created_at": stamp])
        if initiatives[child]?.parentId == nil { overwriteLocal(entity: Initiative.entity, id: child, ["parent_id": .string(parent)]) }
        return true
    }

    /// The one drop handler of the overview (INIT-21): each dragged initiative goes under
    /// `target`, leaving the parent it was dragged out from (a move); with no target (the top
    /// level, or the overview's empty area) it only leaves that parent. Returns whether anything
    /// changed.
    @discardableResult
    public func dropInitiatives(_ items: [String], onto target: String?) -> Bool {
        var any = false
        for item in items {
            guard let (child, from) = InitiativeDrag.parse(item), initiatives[child] != nil else { continue }
            if let target {
                guard target != from else { continue }
                guard addParent(target, to: child) else { continue }
                if let from { removeParent(from, from: child) }
                any = true
            } else if let from, parentIds(of: child).contains(from) {
                removeParent(from, from: child)
                any = true
            }
        }
        return any
    }

    /// Takes `child` out of `parent`. The next parent, if any, becomes its `parent_id`.
    public func removeParent(_ parent: String, from child: String) {
        if let link = initiativeParentLinks.first(where: { $0.initiativeId == child && $0.parentId == parent }) {
            submit([Mutation(entity: InitiativeParent.entity, id: link.id, kind: "delete")])
        } else if initiatives[child]?.parentId == parent {
            updateInitiative(child, ["parent_id": .null])   // a server without links
            return
        }
        if initiatives[child]?.parentId == parent {
            let next = initiativeParentLinks.first { $0.initiativeId == child && $0.parentId != parent }?.parentId
            overwriteLocal(entity: Initiative.entity, id: child, ["parent_id": next.map(JSON.string) ?? .null])
        }
    }

    // MARK: Display options

    private var myInitiativeTreeRow: UserPreference? {
        guard let me = meId else { return nil }
        return userPreferences.values.first { $0.userId == me && $0.key == Self.initiativeTreeKey }
    }

    public var initiativeTreeOptions: InitiativeTreeOptions {
        guard let row = myInitiativeTreeRow, row.value != .null,
              let o = try? JSONCoding.decoder.decode(InitiativeTreeOptions.self, from: JSONCoding.encode(row.value)) else { return .init() }
        return o
    }

    public func setInitiativeTreeOptions(_ options: InitiativeTreeOptions) {
        guard let me = meId, let value = try? JSONCoding.decoder.decode(JSON.self, from: JSONCoding.encode(options)) else { return }
        if let row = myInitiativeTreeRow {
            submit([Mutation(entity: UserPreference.entity, id: row.id, kind: "update", data: ["value": value])])
        } else {
            let id = makeId()
            submit([Mutation(entity: UserPreference.entity, id: id, kind: "create", data: ["key": .string(Self.initiativeTreeKey), "value": value])])
            patchLocal(entity: UserPreference.entity, id: id, ["user_id": .string(me)])
        }
    }

    /// Folds or unfolds an initiative's sub-initiatives in the overview (mine, on every device).
    public func toggleCollapsed(_ id: String) {
        var o = initiativeTreeOptions
        if let i = o.collapsed.firstIndex(of: id) { o.collapsed.remove(at: i) } else { o.collapsed.append(id) }
        setInitiativeTreeOptions(o)
    }

    // MARK: The nested overview

    /// The overview's list as a tree: top-level initiatives, each followed by its sub-initiatives
    /// when expanded. An initiative outside `section` appears greyed when it holds one inside it,
    /// so every match keeps its place.
    public func initiativeTree(in section: InitiativeSection, matching keep: ((Initiative) -> Bool)? = nil) -> [InitiativeTreeRow] {
        let listed = initiatives(in: section).filter { keep?($0) ?? true }
        let matched = Set(listed.map(\.id))
        let rank = Dictionary(listed.enumerated().map { ($1.id, $0) }, uniquingKeysWith: { a, _ in a })
        var holds: [String: Bool] = [:]
        func hasMatch(_ id: String, _ path: Set<String>) -> Bool {
            if let h = holds[id] { return h }
            let h = matched.contains(id) || childIds(of: id).contains { !path.contains($0) && hasMatch($0, path.union([id])) }
            holds[id] = h
            return h
        }
        // A top-level row sorts by the best-placed match in it, so a greyed parent sits where its
        // first matching sub-initiative would.
        let best = { (id: String) -> Int in ([id] + self.descendantIds(of: id)).compactMap { rank[$0] }.min() ?? Int.max }
        let order = { (a: String, b: String) -> Bool in
            let (ra, rb) = (best(a), best(b))
            return ra != rb ? ra < rb : (self.initiatives[a]?.name ?? "") < (self.initiatives[b]?.name ?? "")
        }
        let options = initiativeTreeOptions
        // Without the tree (T): the matches alone, in the list's order.
        if options.flat {
            return listed.map { InitiativeTreeRow(id: $0.id, initiativeId: $0.id, depth: 0, context: false, hasChildren: false, expanded: true) }
        }
        let collapsed = Set(options.collapsed)
        var out: [InitiativeTreeRow] = []
        func walk(_ id: String, _ path: [String]) {
            // Sub-initiatives keep their manual order under the parent.
            let kids = childIds(of: id).filter { !path.contains($0) && hasMatch($0, Set(path + [id])) }
            let expanded = !collapsed.contains(id)
            out.append(InitiativeTreeRow(id: (path + [id]).joined(separator: "/"), initiativeId: id, depth: path.count,
                                         context: !matched.contains(id), hasChildren: !kids.isEmpty, expanded: expanded))
            if expanded { for k in kids { walk(k, path + [id]) } }
        }
        let roots = initiatives.keys.filter { parentIds(of: $0).isEmpty && hasMatch($0, []) }.sorted(by: order)
        for r in roots { walk(r, []) }
        return out
    }

    // MARK: Projects through sub-initiatives

    /// The projects of an initiative and, unless `directOnly`, of every initiative below it; each
    /// once, its own first.
    public func rolledUpProjects(_ id: String, directOnly: Bool = false) -> [Project] {
        var seen = Set<String>(), out: [Project] = []
        for i in [id] + (directOnly ? [] : descendantIds(of: id)) {
            for p in projects(inInitiative: i) where seen.insert(p.id).inserted { out.append(p) }
        }
        return out
    }

    /// Whether a project reaches the initiative only through a sub-initiative.
    public func isInherited(_ projectId: String, in id: String) -> Bool {
        !initiativeProjects.values.contains { $0.initiativeId == id && $0.projectId == projectId }
    }

    /// Active projects across the initiative and its sub-initiatives, counted by latest health
    /// (no update yet counts as nil).
    public func healthRollup(_ id: String) -> [ProjectHealth?: Int] {
        var out: [ProjectHealth?: Int] = [:]
        for p in rolledUpProjects(id) where p.status == .started { out[p.health, default: 0] += 1 }
        return out
    }

    // MARK: Milestone filter

    /// A project's first milestone (in its order) that still has open work, or has no issues yet.
    public func nextMilestone(of projectId: String) -> Milestone? {
        milestones(of: projectId).first { let pr = milestoneProgress($0.id); return pr.total == 0 || pr.done < pr.total }
    }

    /// A project's milestones whose issues are all done.
    public func completedMilestones(of projectId: String) -> [Milestone] {
        milestones(of: projectId).filter { let pr = milestoneProgress($0.id); return pr.total > 0 && pr.done == pr.total }
    }

    /// Projects whose next (or completed) milestones mention `text`, ignoring case. Empty text
    /// keeps every project.
    public func projects(_ list: [Project], milestoneText text: String, scope: MilestoneScope) -> [Project] {
        let q = text.trimmingCharacters(in: .whitespaces)
        guard !q.isEmpty else { return list }
        return list.filter { p in
            let names = scope == .next ? [nextMilestone(of: p.id)].compactMap { $0?.name } : completedMilestones(of: p.id).map(\.name)
            return names.contains { $0.localizedCaseInsensitiveContains(q) }
        }
    }

    // MARK: Views as tabs on an initiative

    /// Project views saved on an initiative, in tab order.
    public func initiativeTabs(_ id: String) -> [SavedView] {
        Self.tabOrder(views.values.filter { $0.kind == .projects && $0.initiativeId == id })
    }

    /// Saves a filtered project list as a tab on the initiative (shared; the server puts it last).
    @discardableResult
    public func createInitiativeTab(_ id: String, name: String, filter: ProjectFilter, display: ProjectViewDisplay = ProjectViewDisplay()) -> String {
        let vid = createView(name: name, filters: ViewJSON.encode(filter), display: ViewJSON.encode(display), shared: true,
                             extra: ["kind": .string("projects"), "initiative_id": .string(id)])
        let max = initiativeTabs(id).filter { $0.id != vid }.compactMap(\.sortOrder).max() ?? 0
        patchLocal(entity: SavedView.entity, id: vid, ["sort_order": .number(max + 1)])
        return vid
    }

    /// A tab's filters, edited with the Projects page's filter menu.
    public func setInitiativeTabFilter(_ viewId: String, _ filter: ProjectFilter) {
        guard let v = views[viewId], v.kind == .projects, v.initiativeId != nil else { return }
        updateView(viewId, filters: ViewJSON.encode(filter))
    }

    public func renameInitiativeTab(_ viewId: String, _ name: String) {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let v = views[viewId], v.initiativeId != nil, !n.isEmpty, n != v.name else { return }
        updateView(viewId, name: n)
    }

    /// Whether a tab can move `offset` places (-1 left, 1 right) among its initiative's tabs.
    public func canMoveInitiativeTab(_ viewId: String, by offset: Int) -> Bool {
        guard let iid = views[viewId]?.initiativeId else { return false }
        let tabs = initiativeTabs(iid)
        guard let i = tabs.firstIndex(where: { $0.id == viewId }) else { return false }
        return tabs.indices.contains(i + offset) && offset != 0
    }

    /// "Move left" and "Move right" in a tab's menu (dragging uses `moveTab(_:before:)`).
    public func moveInitiativeTab(_ viewId: String, by offset: Int) {
        guard canMoveInitiativeTab(viewId, by: offset), let iid = views[viewId]?.initiativeId else { return }
        let others = initiativeTabs(iid).filter { $0.id != viewId }
        let i = initiativeTabs(iid).firstIndex { $0.id == viewId }! + offset
        moveTab(viewId, before: others.indices.contains(i) ? others[i].id : nil)
    }

    /// The projects an initiative lists: its own and its sub-initiatives' (unless `directOnly`),
    /// narrowed by a tab's filter and the milestone filter.
    public func initiativeProjectList(_ id: String, tab viewId: String? = nil, directOnly: Bool = false,
                                      milestoneText: String = "", milestoneScope: MilestoneScope = .next) -> [Project] {
        var list = rolledUpProjects(id, directOnly: directOnly)
        if let viewId { list = projects(list, matching: viewId) }
        return projects(list, milestoneText: milestoneText, scope: milestoneScope)
    }

    // MARK: Labels

    /// Label groups and the labels outside any group, by name.
    public var initiativeLabelGroups: [InitiativeLabel] {
        initiativeLabels.values.filter(\.isGroup).sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    public func initiativeLabels(inGroup groupId: String?) -> [InitiativeLabel] {
        initiativeLabels.values.filter { !$0.isGroup && $0.parentId == groupId }
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    @discardableResult
    public func createInitiativeLabel(name: String, color: String = "#8A8F98", groupId: String? = nil) -> String? {
        let n = name.trimmingCharacters(in: .whitespaces)
        guard !n.isEmpty else { return nil }
        let id = makeId()
        var data: Row = ["name": .string(n), "color": .string(color)]
        if let groupId { data["parent_id"] = .string(groupId) }
        submit([Mutation(entity: InitiativeLabel.entity, id: id, kind: "create", data: data)])
        return id
    }

    /// A group of labels; `exclusive` (single-choice) unless asked otherwise, like the server.
    @discardableResult
    public func createInitiativeLabelGroup(name: String, exclusive: Bool = true, color: String = "#8A8F98") -> String? {
        let n = name.trimmingCharacters(in: .whitespaces)
        guard !n.isEmpty else { return nil }
        let id = makeId()
        submit([Mutation(entity: InitiativeLabel.entity, id: id, kind: "create",
                         data: ["name": .string(n), "color": .string(color), "is_group": .bool(true), "exclusive": .bool(exclusive)])])
        return id
    }

    /// `name`, `color`, `description` or `exclusive` (a group).
    public func updateInitiativeLabel(_ id: String, _ fields: Row) {
        guard initiativeLabels[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: InitiativeLabel.entity, id: id, kind: "update", data: fields)])
    }

    public func deleteInitiativeLabel(_ id: String) {
        guard initiativeLabels[id] != nil else { return }
        submit([Mutation(entity: InitiativeLabel.entity, id: id, kind: "delete")])
    }

    /// Adds or removes a label; picking one of a single-choice group replaces its sibling.
    public func toggleInitiativeLabel(_ initiativeId: String, _ labelId: String) {
        guard let i = initiatives[initiativeId], let l = initiativeLabels[labelId], !l.isGroup else { return }
        var ids = i.labelIds
        if let k = ids.firstIndex(of: labelId) {
            ids.remove(at: k)
        } else {
            if let g = l.parentId, initiativeLabels[g]?.exclusive == true {
                ids.removeAll { initiativeLabels[$0]?.parentId == g }
            }
            ids.append(labelId)
        }
        updateInitiative(initiativeId, ["label_ids": .from(ids)])
    }

    // MARK: Team initiatives

    /// Initiatives a team leads, active ones first.
    public func initiatives(ledBy teamId: String) -> [Initiative] {
        let rank: [InitiativeSection: Int] = [.active: 0, .planned: 1, .completed: 2]
        return initiatives.values.filter { $0.leadTeamId == teamId }
            .sorted { (rank[$0.status.section] ?? 3, $0.priority.rank, $0.name) < (rank[$1.status.section] ?? 3, $1.priority.rank, $1.name) }
    }

    /// Whether my sidebar shows the team's initiatives under the team.
    public func showsInitiativesInSidebar(team teamId: String) -> Bool { initiativeTreeOptions.sidebarTeams.contains(teamId) }

    public func setShowsInitiativesInSidebar(team teamId: String, _ on: Bool) {
        var o = initiativeTreeOptions
        o.sidebarTeams.removeAll { $0 == teamId }
        if on { o.sidebarTeams.append(teamId) }
        setInitiativeTreeOptions(o)
    }

    // MARK: Changes an update carries

    /// "Status changed from Planned to Active", "Owner changed to Maya Chen", "Target date moved
    /// to Q2 2027"…
    public func describe(_ c: InitiativeChange) -> String {
        switch c.field {
        case "status":
            let f = c.from.flatMap(InitiativeStatus.init(rawValue:))?.title ?? "None"
            let t = c.to.flatMap(InitiativeStatus.init(rawValue:))?.title ?? "None"
            return "Status changed from \(f) to \(t)"
        case "owner_id":
            let t = c.to.flatMap { users[$0]?.name }
            let f = c.from.flatMap { users[$0]?.name }
            switch (f, t) {
            case let (f?, t?): return "Owner changed from \(f) to \(t)"
            case let (nil, t?): return "Owner set to \(t)"
            default: return "Owner removed"
            }
        case "target_date":
            switch (c.from, c.to) {
            case let (f?, t?): return "Target date moved from \(f) to \(t)"
            case let (nil, t?): return "Target date set to \(t)"
            default: return "Target date removed"
            }
        default: return "\(c.field) changed"
        }
    }

    /// What the next update will carry: tracked changes in the activity since the last update
    /// (the first value before and the last after; a change undone in between drops out).
    public func pendingChanges(_ id: String, activity: [InitiativeActivity]) -> [InitiativeChange] {
        let since = initiatives[id]?.lastUpdateAt
        guard since != nil else { return [] }
        var first: [String: JSON?] = [:], last: [String: JSON?] = [:]
        for a in activity.sorted(by: { $0.date < $1.date }) where a.kind == "changed" {
            guard let f = a.field, ["status", "owner_id", "target_date"].contains(f), let s = since, a.date > s else { continue }
            if first[f] == nil { first[f] = .some(a.from) }
            last[f] = .some(a.to)
        }
        return ["status", "owner_id", "target_date"].compactMap { f in
            guard let a = first[f], let b = last[f] else { return nil }
            let (fa, fb) = (a?.string, b?.string)
            return fa == fb ? nil : InitiativeChange(field: f, from: fa, to: fb)
        }
    }

    // MARK: The combined update feed

    /// The initiative's updates and, with `includeChildren`, those of its sub-initiatives and of
    /// every project they hold; newest first.
    public func initiativeFeed(_ id: String, includeChildren: Bool) -> [InitiativeFeedUpdate] {
        var out = initiativeUpdates(for: id).map(InitiativeFeedUpdate.initiative)
        if includeChildren {
            for d in descendantIds(of: id) { out += initiativeUpdates(for: d).map(InitiativeFeedUpdate.initiative) }
            for p in rolledUpProjects(id) { out += updates(for: p.id).map(InitiativeFeedUpdate.project) }
        }
        return out.sorted { $0.createdAt > $1.createdAt }
    }
}

// MARK: The initiative graph

/// One project's line in the initiative graph: the share of its work completed at each week.
public struct InitiativeCurve: Hashable, Sendable, Identifiable {
    public var projectId: String
    public var points: [Point]
    public var id: String { projectId }

    public struct Point: Hashable, Sendable {
        public var week: Date
        /// 0...1.
        public var completed: Double
    }
}

public enum InitiativeGraph {
    /// Each project's weekly completed share, on one shared axis of weeks (from the earliest
    /// event of any project to the week holding `now`). Weeks before a project's first issue
    /// read 0.
    public static func curves(_ events: [String: [ProgressEvent]], now: Date, calendar: Calendar) -> [InitiativeCurve] {
        let start = events.values.compactMap { $0.map(\.at).min() }.min()
        return events.keys.sorted().map { pid in
            let weeks = ProjectGraph.weekly(events[pid] ?? [], start: start, now: now, calendar: calendar)
            return InitiativeCurve(projectId: pid, points: weeks.map { .init(week: $0.start, completed: $0.scope > 0 ? $0.completed / $0.scope : 0) })
        }
    }

    /// Every project's value in the week holding `date` (the hover readout), biggest first.
    public static func values(_ curves: [InitiativeCurve], at date: Date) -> [(projectId: String, completed: Double)] {
        curves.compactMap { c in c.points.last(where: { $0.week <= date }).map { (c.projectId, $0.completed) } }
            .sorted { $0.completed > $1.completed }
    }
}

/// What a dragged overview row carries: the initiative and the parent its row sits under
/// (`tangent-initiative:<id>` or `tangent-initiative:<id>@<parent>`).
public enum InitiativeDrag {
    public static let prefix = "tangent-initiative:"

    public static func payload(_ child: String, from parent: String?) -> String {
        prefix + child + (parent.map { "@" + $0 } ?? "")
    }

    public static func parse(_ s: String) -> (child: String, from: String?)? {
        guard s.hasPrefix(prefix) else { return nil }
        let parts = s.dropFirst(prefix.count).split(separator: "@", maxSplits: 1).map(String.init)
        guard let child = parts.first, !child.isEmpty else { return nil }
        return (child, parts.count > 1 ? parts[1] : nil)
    }
}

/// Who sees initiatives: never guests (server: initiatives.rs).
public enum InitiativeAccess {
    /// Whether a page may open the initiatives overview for `me` (nil: not known yet).
    public static func opens(me: User?) -> Bool { me?.isGuest != true }

    /// "New initiative" and the other actions: a known non-guest, while initiatives are on (or
    /// before the switch has loaded).
    public static func showsActions(me: User?, enabled: Bool, loaded: Bool) -> Bool {
        guard let me, !me.isGuest else { return false }
        return enabled || !loaded
    }
}
