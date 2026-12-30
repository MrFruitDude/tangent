import Foundation

// Saved views as tabs (server/src/project_page.rs): issue views saved inside a project become
// that project's tabs, and saved project-list views pinned to the workspace Projects page become
// its tabs. Both are shared and ordered by `sort_order`. Project-list views keep a
// `ProjectFilter` in `views.filters` and a `ProjectViewDisplay` in `views.display`.

/// A filter over projects, stored in a project-list view's `filters`:
/// `{"match": "all", "conditions": [{"field": "projectStatus", "op": "in", "values": ["started"]}]}`.
public struct ProjectFilter: Codable, Hashable, Sendable {
    public var match: ViewFilter.Match = .all
    public var conditions: [ProjectCondition] = []

    public init(match: ViewFilter.Match = .all, conditions: [ProjectCondition] = []) {
        self.match = match
        self.conditions = conditions
    }

    enum CodingKeys: String, CodingKey { case match, conditions }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        match = try c.decodeIfPresent(ViewFilter.Match.self, forKey: .match) ?? .all
        // Conditions this client does not know are skipped, not fatal.
        conditions = (try c.decodeIfPresent([Lossy<ProjectCondition>].self, forKey: .conditions) ?? []).compactMap(\.value)
    }

    public var isEmpty: Bool { conditions.isEmpty }

    /// The values of the `in` condition on `field` (what the filter menu toggles).
    public func values(_ field: ProjectCondition.Field) -> [String?] {
        conditions.first { $0.field == field && $0.op == .in }?.values ?? []
    }

    /// Adds or removes one value of the `in` condition on `field`; drops the condition when empty.
    public mutating func toggle(_ field: ProjectCondition.Field, _ value: String?) {
        if let i = conditions.firstIndex(where: { $0.field == field && $0.op == .in }) {
            if let j = conditions[i].values.firstIndex(of: value) { conditions[i].values.remove(at: j) } else { conditions[i].values.append(value) }
            if conditions[i].values.isEmpty { conditions.remove(at: i) }
        } else {
            conditions.append(ProjectCondition(field, .in, [value]))
        }
    }

    public func matches(_ p: Project) -> Bool { matches(p, initiatives: []) }

    /// `initiatives`: the project's initiatives with their parents (`Workspace.initiativeIds(ofProject:)`);
    /// `dependencies`: its dependency facts (`Workspace.dependencyFacts`).
    public func matches(_ p: Project, initiatives: [String], dependencies: [String] = [], customers: [String] = []) -> Bool {
        guard !conditions.isEmpty else { return true }
        let one = { (c: ProjectCondition) in c.matches(p, initiatives: initiatives, dependencies: dependencies, customers: customers) }
        return match == .all ? conditions.allSatisfy(one) : conditions.contains(where: one)
    }
}

/// One condition on a project property.
public struct ProjectCondition: Codable, Hashable, Sendable {
    public enum Field: String, Codable, CaseIterable, Sendable {
        case projectStatus, priority, lead, member, team, label, health, targetDate, startDate, name, initiative
        /// `DependencyFilter` values: any, blocking, blockedBy, violated.
        case dependency
        /// Customers with a request on the project or on one of its issues (CUST-17; the server's
        /// `project_views.rs` reads the same requests).
        case customer

        public var title: String {
            switch self {
            case .projectStatus: "Status"
            case .priority: "Priority"
            case .lead: "Lead"
            case .member: "Members"
            case .team: "Teams"
            case .label: "Labels"
            case .health: "Health"
            case .targetDate: "Target date"
            case .startDate: "Start date"
            case .name: "Name"
            case .initiative: "Initiative"
            case .dependency: "Dependencies"
            case .customer: "Customers"
            }
        }

        /// Fields that need customer requests switched on (and never shown to guests).
        public var isCustomer: Bool { self == .customer }
    }

    public enum Op: String, Codable, Sendable { case `in`, notIn, empty, notEmpty, before, after, contains }

    public var field: Field
    public var op: Op
    /// `null` means "no value" (no lead, no health).
    public var values: [String?]

    public init(_ field: Field, _ op: Op, _ values: [String?] = []) {
        (self.field, self.op, self.values) = (field, op, values)
    }

    /// The project's values for this field (several for teams, members, labels and
    /// initiatives; `initiatives` are the project's, with their parents).
    func values(of p: Project, initiatives: [String] = [], dependencies: [String] = [], customers: [String] = []) -> [String?] {
        switch field {
        case .projectStatus: [p.status.rawValue]
        case .priority: [String(p.priority.rawValue)]
        case .lead: [p.leadId]
        case .member: p.memberIds.isEmpty ? [nil] : p.memberIds
        case .team: p.teamIds.isEmpty ? [nil] : p.teamIds
        case .label: p.labelIds.isEmpty ? [nil] : p.labelIds
        case .health: [p.health?.rawValue]
        case .targetDate: [p.targetDate]
        case .startDate: [p.startDate]
        case .name: [p.name]
        case .initiative: initiatives.isEmpty ? [nil] : initiatives
        case .dependency: dependencies.isEmpty ? [nil] : dependencies
        case .customer: customers.isEmpty ? [nil] : customers
        }
    }

    public func matches(_ p: Project) -> Bool { matches(p, initiatives: []) }

    /// The server's evaluator (`server/src/project_views.rs`) applies the same rules.
    public func matches(_ p: Project, initiatives: [String], dependencies: [String] = [], customers: [String] = []) -> Bool {
        let have = values(of: p, initiatives: initiatives, dependencies: dependencies, customers: customers)
        let present = have.compactMap { $0 }
        switch op {
        case .in: return have.contains { values.contains($0) }
        case .notIn: return !have.contains { values.contains($0) }
        case .empty: return present.isEmpty
        case .notEmpty: return !present.isEmpty
        case .before:
            guard let bound = values.first ?? nil, let d = present.first else { return false }
            return d.prefix(10) < bound.prefix(10)
        case .after:
            guard let bound = values.first ?? nil, let d = present.first else { return false }
            return d.prefix(10) >= bound.prefix(10)
        case .contains:
            guard let q = values.first ?? nil, !q.isEmpty else { return true }
            return present.contains { $0.localizedCaseInsensitiveContains(q) }
        }
    }
}

/// How a project or initiative view lays out its rows (`views.display`); see
/// `ProjectViewOptions.swift` for the typed values and server/src/project_views.rs for the checks.
public struct ProjectViewDisplay: Codable, Hashable, Sendable {
    public var grouping: String?
    public var layout: String?
    /// `ProjectOrdering`, with `reverse`.
    public var ordering: String?
    public var reverse: Bool?
    /// `CompletedProjects`: which finished projects the view still lists.
    public var completed: String?
    /// The timeline's `TimelineZoom`, the `TimelineProperty`s its bars show, and the team whose
    /// cycles are drawn behind it.
    public var timelineZoom: String?
    public var timelineProperties: [String]?
    public var cycleTeamId: String?
    /// The label group a `labelGroup` grouping groups by, and the label groups shown as list
    /// columns (`ProjectTaxonomy.swift`).
    public var groupLabelGroupId: String? = nil
    public var labelGroupColumns: [String]? = nil
    /// The latest-update filter (`LatestUpdateFilter.token`). Kept with the display because the
    /// server's project filter has no such condition; the server stores it as an unknown key, so
    /// it does not take part in the server's own evaluation of followed views.
    public var latestUpdate: String? = nil
    /// The `ProjectField`s rows and cards show (nil: all), and whether the board keeps columns
    /// without projects (nil: yes).
    public var properties: [String]? = nil
    public var showEmptyGroups: Bool? = nil

    enum CodingKeys: String, CodingKey, CaseIterable {
        case grouping, layout, ordering, reverse, completed, timelineZoom, timelineProperties, cycleTeamId
        case groupLabelGroupId, labelGroupColumns, latestUpdate, properties, showEmptyGroups
    }

    public init(grouping: String? = nil, layout: String? = nil, ordering: String? = nil, reverse: Bool? = nil, completed: String? = nil,
                timelineZoom: String? = nil, timelineProperties: [String]? = nil, cycleTeamId: String? = nil) {
        (self.grouping, self.layout, self.ordering, self.reverse, self.completed) = (grouping, layout, ordering, reverse, completed)
        (self.timelineZoom, self.timelineProperties, self.cycleTeamId) = (timelineZoom, timelineProperties, cycleTeamId)
    }
}

extension ProjectViewDisplay {
    /// The display a Projects page tab opens with: the view's saved options, or the defaults
    /// for "All projects" (`id` nil), never the last open view's.
    @MainActor
    public static func forTab(_ id: String?, in ws: Workspace) -> ProjectViewDisplay {
        guard let id, let v = ws.views[id], v.kind == .projects else { return ProjectViewDisplay() }
        return ViewJSON.decode(ProjectViewDisplay.self, v.displayJSON) ?? ProjectViewDisplay()
    }
}

/// Decodes an element or skips it.
struct Lossy<T: Decodable>: Decodable {
    let value: T?
    init(from decoder: Decoder) throws { value = try? T(from: decoder) }
}

extension SavedView {
    /// A tab on a project page or on the workspace Projects page. Tabs are always shared: the
    /// server refuses to make one personal, so menus offer no "Make personal" for them.
    public var isTab: Bool { projectId != nil || (kind == .projects && pinned) }

    /// Whether `userId` may switch this view between personal and shared from a menu.
    public func offersSharingToggle(for userId: String?) -> Bool {
        guard let userId, ownerId == userId else { return false }
        return !isTab
    }
}

extension Workspace {
    /// A project's view tabs, in tab order.
    public func projectTabs(_ projectId: String) -> [SavedView] {
        Self.tabOrder(views.values.filter { $0.kind == .issues && $0.projectId == projectId })
    }

    /// Project-list views pinned to the workspace Projects page, in tab order.
    public var pinnedProjectViews: [SavedView] { projectListTabs(teamId: nil) }

    /// The workspace and each team's Projects page have separate tab strips.
    public func projectListTabs(teamId: String?) -> [SavedView] {
        Self.tabOrder(views.values.filter { $0.kind == .projects && $0.pinned && $0.teamId == teamId })
    }

    /// Project-list views the person can see (pinned or not), by name. An initiative's tabs
    /// belong to that initiative (`initiativeTabs`), so they are not among them.
    public var projectListViews: [SavedView] {
        views.values.filter { $0.kind == .projects && $0.initiativeId == nil }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    static func tabOrder(_ list: [SavedView]) -> [SavedView] {
        list.sorted { ($0.sortOrder ?? .infinity, $0.createdAt, $0.id) < ($1.sortOrder ?? .infinity, $1.createdAt, $1.id) }
    }

    /// Saves an issue view as a tab of `projectId` (shared; the server puts it last).
    @discardableResult
    public func createProjectTab(projectId: String, name: String, filters: String, display: String, timeZone: TimeZone = .current) -> String {
        let id = createView(name: name, filters: filters, display: display, shared: true, timeZone: timeZone,
                            extra: ["kind": .string("issues"), "project_id": .string(projectId)])
        let max = projectTabs(projectId).filter { $0.id != id }.compactMap(\.sortOrder).max() ?? 0
        patchLocal(entity: SavedView.entity, id: id, ["sort_order": .number(max + 1)])
        return id
    }

    /// Saves a project-list view; `pinned` adds it as a tab on the Projects page.
    @discardableResult
    public func createProjectView(name: String, teamId: String? = nil, filter: ProjectFilter, display: ProjectViewDisplay = ProjectViewDisplay(), pinned: Bool = true) -> String {
        var extra: Row = ["kind": .string("projects")]
        if pinned { extra["pinned"] = .bool(true) }
        let id = createView(name: name, teamId: teamId, filters: ViewJSON.encode(filter), display: ViewJSON.encode(display), shared: pinned, extra: extra)
        if pinned {
            let max = projectListTabs(teamId: teamId).filter { $0.id != id }.compactMap(\.sortOrder).max() ?? 0
            patchLocal(entity: SavedView.entity, id: id, ["sort_order": .number(max + 1)])
        }
        return id
    }

    /// Pins a project-list view to the Projects page, or takes it off.
    public func setPinned(_ viewId: String, _ on: Bool) {
        guard let v = views[viewId], v.kind == .projects, v.initiativeId == nil, v.pinned != on, mayManageTeamView(v) else { return }
        // A tab is always shared (the server forces it). Pinning remembers how the view was
        // shared before; unpinning restores that for its owner (a view saved straight onto the
        // page was never anything else, so it becomes personal). Only the owner may change
        // sharing, so anyone else just unpins.
        var display = v.display.object ?? [:]
        var fields: Row = ["pinned": .bool(on)]
        if on {
            let max = projectListTabs(teamId: v.teamId).compactMap(\.sortOrder).max() ?? 0
            fields["sort_order"] = .number(max + 1)
            if display[Self.sharedBeforePinKey] == nil {
                display[Self.sharedBeforePinKey] = .bool(v.shared)
                fields["display"] = .object(display)
            }
        } else if v.ownerId != nil, v.ownerId == meId {
            let before = display[Self.sharedBeforePinKey]?.bool ?? false
            display[Self.sharedBeforePinKey] = nil
            fields["display"] = .object(display)
            if before != v.shared { fields["shared"] = .bool(before) }
        }
        updateView(viewId, fields: fields)
    }

    /// Kept in a pinned view's `display`: whether it was shared before it became a tab.
    static let sharedBeforePinKey = "sharedBeforePin"

    /// Moves a tab before another tab of the same page (`nil`: to the end).
    public func moveTab(_ viewId: String, before: String?) {
        guard let v = views[viewId] else { return }
        let tabs: [SavedView]
        if let project = v.projectId { tabs = projectTabs(project) }
        else if let initiative = v.initiativeId { tabs = initiativeTabs(initiative) }
        else if v.pinned && v.kind == .projects { tabs = projectListTabs(teamId: v.teamId) }
        else if v.isTeamTab, let team = v.teamId { tabs = teamTabs(team) }
        else { return }
        let page = tabs.filter { $0.id != viewId }
        if let before, !page.contains(where: { $0.id == before }) { return }
        let orders = Self.normalised(page)
        let i = before.flatMap { b in page.firstIndex { $0.id == b } } ?? page.count
        let above = i > 0 ? orders[i - 1] : nil
        let below = i < page.count ? orders[i] : nil
        let order: Double = switch (above, below) {
        case let (a?, b?): (a + b) / 2
        case let (a?, nil): a + 1
        case let (nil, b?): b - 1
        case (nil, nil): 1
        }
        // Tabs without an order (saved by an older client) get one first, in their shown order.
        for (k, t) in page.enumerated() where t.sortOrder == nil { updateView(t.id, fields: ["sort_order": .number(orders[k])]) }
        if order != v.sortOrder { updateView(viewId, fields: ["sort_order": .number(order)]) }
    }

    /// Orders of tabs as shown, filling in missing ones after the last known order.
    static func normalised(_ tabs: [SavedView]) -> [Double] {
        var last = 0.0
        return tabs.map { t in
            let o = t.sortOrder ?? (last + 1)
            last = o
            return o
        }
    }

    /// The owning team limits the result independently of the saved filter,
    /// even for an empty filter or one matching any of several conditions.
    public func projects(_ list: [Project], matching viewId: String) -> [Project] {
        guard let v = views[viewId] else { return list }
        let scoped = v.teamId.map { team in list.filter { $0.teamIds.contains(team) } } ?? list
        guard let f = ViewJSON.decode(ProjectFilter.self, v.filtersJSON), !f.isEmpty else { return scoped }
        return projects(scoped, matching: f)
    }

    /// Projects matching a project filter (initiative conditions see each project's initiatives).
    public func projects(_ list: [Project], matching f: ProjectFilter) -> [Project] {
        let needs = f.conditions.contains { $0.field == .initiative }
        let deps = f.conditions.contains { $0.field == .dependency }
        let custs = f.conditions.contains { $0.field == .customer }
        return list.filter {
            f.matches($0, initiatives: needs ? initiativeIds(ofProject: $0.id) : [], dependencies: deps ? dependencyFacts($0.id) : [],
                      customers: custs ? projectCustomerIds($0.id) : [])
        }
    }

    /// The initiatives a project belongs to and every parent of each, sorted (what an
    /// `initiative` condition looks at, as on the server).
    public func initiativeIds(ofProject id: String) -> [String] {
        var out = Set<String>()
        // Every parent of each (sub-initiatives may have several, InitiativeTree.swift).
        for link in initiativeProjects.values where link.projectId == id {
            out.insert(link.initiativeId)
            out.formUnion(ancestorIds(of: link.initiativeId))
        }
        return out.sorted()
    }
}
