import Foundation

// Saved views beyond their filters (server/src/saved_views.rs): the views directory, scopes,
// team tabs, duplicate, owners, following a view, personal display options with a workspace
// default, the summary sidebar and the links that open views and lists.

/// Following a saved view: an inbox alert when an issue enters it or is closed in it. Private
/// to its follower.
public struct ViewSubscription: Record {
    public static let entity = "view_subscriptions"
    public let id: String
    public var viewId: String
    public var userId: String

    public init?(row: Row) {
        guard let id = row["id"]?.string, let viewId = row["view_id"]?.string, let userId = row["user_id"]?.string else { return nil }
        self.id = id
        self.viewId = viewId
        self.userId = userId
    }
}

/// Display options for one view key (`AppModel.viewKey`): a person's own (`userId`), or the
/// workspace default everyone starts from (`userId == nil`).
public struct ViewPreference: Record {
    public static let entity = "view_preferences"
    public let id: String
    public var userId: String?
    public var viewKey: String
    public var display: JSON

    public init?(row: Row) {
        guard let id = row["id"]?.string, let key = row["view_key"]?.string else { return nil }
        self.id = id
        self.userId = row["user_id"]?.string
        self.viewKey = key
        self.display = row["display"] ?? .object([:])
    }

    public var options: DisplayOptions? { ViewJSON.decode(DisplayOptions.self, JSONCoding.encodeString(display)) }
}

extension SavedView {
    /// Where a view lives: the whole workspace, one team, one project (a project tab) or one
    /// initiative.
    public enum Scope: Hashable, Sendable {
        case workspace, team(String), project(String), initiative(String)
    }

    public var scope: Scope {
        if let p = projectId { return .project(p) }
        if let i = initiativeId { return .initiative(i) }
        if let t = teamId { return .team(t) }
        return .workspace
    }

    /// Stored on the owner's private view. A shared pin is always a separate action.
    public var isPersonalTeamTab: Bool {
        !shared && !pinned && teamId != nil && projectId == nil && initiativeId == nil &&
            (kind == .issues || kind == .projects) && display.object?["personalTeamTab"]?.bool == true
    }

    /// Pinned next to its team's built-in issue tabs (All issues, Active, Backlog).
    public var isTeamTab: Bool { kind == .issues && pinned && teamId != nil && projectId == nil }
}

extension Workspace {
    // MARK: Directory

    /// The views directory: every view the person can open, in one scope or all of them
    /// (`teamId == nil` on the workspace page lists workspace, team and project views, and the
    /// project-list views of the Projects page). Shared first, then by name.
    public func viewDirectory(team teamId: String?) -> [SavedView] {
        views.values
            // An initiative's project tabs are listed on the initiative, not here.
            .filter { !($0.kind == .projects && $0.initiativeId != nil) }
            .filter { teamId == nil || ($0.teamId == teamId && $0.projectId == nil) }
            .sorted { a, b in
                if a.shared != b.shared { return a.shared }
                return a.name.localizedCaseInsensitiveCompare(b.name) == .orderedAscending
            }
    }

    /// "Workspace", the team's name, or the project's name: where a view is shared.
    public func scopeName(_ v: SavedView) -> String {
        switch v.scope {
        case .workspace: "Workspace"
        case .team(let t): teams[t]?.name ?? "Team"
        case .project(let p): projects[p]?.name ?? "Project"
        case .initiative(let i): initiatives[i]?.name ?? "Initiative"
        }
    }

    /// Views for a quick picker: matches by name or scope, team tabs and followed ones first.
    public func viewPicker(_ query: String) -> [SavedView] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        let all = viewDirectory(team: nil)
        guard !q.isEmpty else { return all }
        return all.filter { $0.name.lowercased().contains(q) || scopeName($0).lowercased().contains(q) }
            .sorted { a, b in
                let ap = a.name.lowercased().hasPrefix(q), bp = b.name.lowercased().hasPrefix(q)
                if ap != bp { return ap }
                return a.name.localizedCaseInsensitiveCompare(b.name) == .orderedAscending
            }
    }

    // MARK: Team tabs

    /// A team's views pinned next to its issue tabs, in tab order.
    public func teamTabs(_ teamId: String) -> [SavedView] {
        Self.tabOrder(views.values.filter { $0.teamId == teamId && $0.isTeamTab })
    }

    /// Personal tabs follow shared tabs. They never participate in team-wide ordering.
    public func personalTeamTabs(_ teamId: String, kind: SavedView.Kind) -> [SavedView] {
        guard let meId else { return [] }
        return views.values.filter {
            $0.ownerId == meId && $0.teamId == teamId && $0.kind == kind && $0.isPersonalTeamTab
        }.sorted {
            let result = $0.name.localizedCaseInsensitiveCompare($1.name)
            return result == .orderedSame ? $0.id < $1.id : result == .orderedAscending
        }
    }

    public func canSetPersonalTeamTab(_ v: SavedView) -> Bool {
        meId != nil && v.ownerId == meId && !v.shared && !v.pinned && v.teamId != nil &&
            v.projectId == nil && v.initiativeId == nil && (v.kind == .issues || v.kind == .projects)
    }

    public func setPersonalTeamTab(_ id: String, _ on: Bool) {
        guard let v = views[id], canSetPersonalTeamTab(v), v.isPersonalTeamTab != on else { return }
        var display = v.display.object ?? [:]
        display["personalTeamTab"] = on ? .bool(true) : nil
        updateView(id, fields: ["display": .object(display)])
    }

    /// Whether I may pin `view` to its team's tabs or share it with the team (MEM-11): a team
    /// that keeps pinned views with owners (`view_management: owners`) leaves that to its owners
    /// and workspace admins, as labels and templates. Workspace views are not a team's.
    public func mayManageTeamView(_ view: SavedView) -> Bool {
        guard let teamId = view.teamId, view.projectId == nil else { return true }
        guard let team = teams[teamId] else { return false }
        return TeamRules.mayEdit(self, team: team, area: .views)
    }

    /// Why pinning or sharing `view` with its team is locked, or nil.
    public func teamViewLock(_ view: SavedView) -> String? {
        guard !mayManageTeamView(view), let team = view.teamId.flatMap({ teams[$0] }) else { return nil }
        return "Only \(team.name)'s owners and workspace admins can pin views to the team."
    }

    /// Shows a team view next to the team's issue tabs, or takes it off. Pinning shares it
    /// (the server forces that) and puts it last.
    public func setTeamTab(_ viewId: String, _ on: Bool) {
        guard let v = views[viewId], v.kind == .issues, v.teamId != nil, v.projectId == nil, v.pinned != on, mayManageTeamView(v) else { return }
        var fields: Row = ["pinned": .bool(on)]
        if on {
            let max = teamTabs(v.teamId!).compactMap(\.sortOrder).max() ?? 0
            fields["sort_order"] = .number(max + 1)
            if !v.shared { fields["shared"] = .bool(true) }
        }
        updateView(viewId, fields: fields)
    }

    // MARK: Duplicate, owner, scope

    /// A copy of a view as a starting point: same scope, filters and display, owned by me and
    /// personal until shared. A project tab's copy is another tab of that project.
    @discardableResult
    public func duplicateView(_ viewId: String, name: String? = nil) -> String? {
        guard let v = views[viewId] else { return nil }
        var extra: Row = ["kind": .string(v.kind.rawValue)]
        if let p = v.projectId { extra["project_id"] = .string(p) }
        if let d = v.description { extra["description"] = .string(d) }
        var display = v.display.object ?? [:]
        display.removeValue(forKey: "personalTeamTab")
        let id = createView(name: name ?? "\(v.name) copy", teamId: v.teamId, filters: v.filtersJSON, display: JSONCoding.encodeString(JSON.object(display)),
                            shared: v.projectId != nil, icon: v.icon, color: v.color,
                            timeZone: v.filters.object?["timeZone"]?.string.flatMap(TimeZone.init(identifier:)) ?? .current, extra: extra)
        return id
    }

    /// Hands a shared view to another member (the owner or an admin may).
    public func setViewOwner(_ viewId: String, _ userId: String) {
        guard let v = views[viewId], v.shared, v.ownerId != userId else { return }
        updateView(viewId, fields: ["owner_id": .string(userId)])
    }

    /// Moves a view to the workspace (`nil`) or into a team. A team tab moved to another team
    /// goes last on that team's tabs; moved to the workspace it stops being a tab. A view in
    /// an initiative leaves it.
    public func moveView(_ viewId: String, toTeam teamId: String?) {
        guard let v = views[viewId], v.projectId == nil, v.teamId != teamId || v.initiativeId != nil else { return }
        var fields: Row = ["team_id": .from(teamId)]
        if v.initiativeId != nil { fields["initiative_id"] = .null }
        if v.pinned, v.kind == .issues {
            if let teamId {
                let last = teamTabs(teamId).filter { $0.id != viewId }.compactMap(\.sortOrder).max() ?? 0
                fields["sort_order"] = .number(last + 1)
            } else {
                fields["pinned"] = .bool(false)
            }
        }
        updateView(viewId, fields: fields)
    }

    /// Moves an issue view into a project, as that project's last tab (shared, as every tab).
    public func moveView(_ viewId: String, toProject projectId: String) {
        guard let v = views[viewId], v.kind == .issues, v.projectId != projectId,
              let p = projects[projectId], p.deletedAt == nil else { return }
        var fields: Row = ["project_id": .string(projectId), "team_id": .null]
        if v.initiativeId != nil { fields["initiative_id"] = .null }
        if v.pinned { fields["pinned"] = .bool(false) }
        if !v.shared { fields["shared"] = .bool(true) }
        let last = projectTabs(projectId).filter { $0.id != viewId }.compactMap(\.sortOrder).max() ?? 0
        fields["sort_order"] = .number(last + 1)
        updateView(viewId, fields: fields)
    }

    /// Moves an issue view into an initiative (`views.initiative_id`), out of its team or project.
    public func moveView(_ viewId: String, toInitiative initiativeId: String) {
        guard let v = views[viewId], v.kind == .issues, v.initiativeId != initiativeId, initiatives[initiativeId] != nil else { return }
        var fields: Row = ["initiative_id": .string(initiativeId), "team_id": .null, "project_id": .null]
        if v.pinned { fields["pinned"] = .bool(false) }
        updateView(viewId, fields: fields)
    }

    // MARK: Following

    public func viewSubscription(_ viewId: String) -> ViewSubscription? {
        guard let me = meId else { return nil }
        return viewSubscriptions.values.first { $0.viewId == viewId && $0.userId == me }
    }

    public func isFollowingView(_ viewId: String) -> Bool { viewSubscription(viewId) != nil }

    /// Follow a view (inbox alerts when issues enter it or close in it), or stop.
    public func followView(_ viewId: String, _ on: Bool) {
        if on {
            guard viewSubscription(viewId) == nil, let me = meId, views[viewId] != nil else { return }
            let id = svId()
            submit([Mutation(entity: ViewSubscription.entity, id: id, kind: "create", data: ["view_id": .string(viewId)])])
            patchLocal(entity: ViewSubscription.entity, id: id, ["user_id": .string(me)])
        } else if let s = viewSubscription(viewId) {
            submit([Mutation(entity: ViewSubscription.entity, id: s.id, kind: "delete")])
        }
    }

    // MARK: Display options: mine, the workspace default, the built-in default

    /// The saved view a view key belongs to (`view/<id>`, `project/<p>/view/<id>`).
    public func savedView(forKey key: String) -> SavedView? {
        let parts = key.split(separator: "/").map(String.init)
        if parts.count == 2, parts[0] == "view" { return views[parts[1]] }
        if parts.count == 4, parts[0] == "project", parts[2] == "view" { return views[parts[3]] }
        return nil
    }

    func viewPreferenceRow(_ key: String, personal: Bool) -> ViewPreference? {
        let owner = personal ? meId : nil
        if personal && owner == nil { return nil }
        return viewPreferences.values.first { $0.viewKey == key && $0.userId == owner }
    }

    /// Decoded display options by view key: mine, and the workspace defaults (saved views' own
    /// displays included). Rebuilt when the replica changes; lists read them on every render.
    private var displayIndex: (mine: [String: DisplayOptions], shared: [String: DisplayOptions]) {
        indexed("view-displays") {
            var mine: [String: DisplayOptions] = [:], shared: [String: DisplayOptions] = [:]
            for p in viewPreferences.values {
                guard let o = p.options else { continue }
                if p.userId == nil { shared[p.viewKey] = o } else if p.userId == meId, meId != nil { mine[p.viewKey] = o }
            }
            for v in views.values {
                guard let o = ViewJSON.decode(DisplayOptions.self, v.displayJSON) else { continue }
                shared["view/\(v.id)"] = o
                if let p = v.projectId { shared["project/\(p)/view/\(v.id)"] = o }
            }
            return (mine, shared)
        }
    }

    /// My own display options for a view, if I changed them.
    public func personalDisplay(_ key: String) -> DisplayOptions? { displayIndex.mine[key] }

    /// What everyone starts from: a saved view's own display, else the workspace default set for
    /// this page.
    public func workspaceDisplay(_ key: String) -> DisplayOptions? { displayIndex.shared[key] }

    /// The display options a page shows: mine, else the workspace default, else `builtIn`.
    public func display(for key: String, builtIn: DisplayOptions) -> DisplayOptions {
        personalDisplay(key) ?? workspaceDisplay(key) ?? builtIn
    }

    /// Keeps my display options for a view (synced to my devices, private to me); `nil`
    /// resets them to the workspace default.
    public func setPersonalDisplay(_ key: String, _ options: DisplayOptions?) {
        let row = viewPreferenceRow(key, personal: true)
        guard let options else {
            if let row { submit([Mutation(entity: ViewPreference.entity, id: row.id, kind: "delete")]) }
            return
        }
        let json = Self.parseObject(ViewJSON.encode(options))
        if let row {
            guard row.display != json else { return }
            submit([Mutation(entity: ViewPreference.entity, id: row.id, kind: "update", data: ["display": json])])
        } else if let me = meId {
            let id = svId()
            // The owner goes in the mutation: a row without one is the workspace default.
            submit([Mutation(entity: ViewPreference.entity, id: id, kind: "create", data: ["view_key": .string(key), "user_id": .string(me), "display": json])])
        }
    }

    /// Makes `options` everyone's default for this view (a saved view's own display, or the
    /// page's workspace default) and drops my own copy, which now matches it.
    public func saveDisplayAsDefault(_ key: String, _ options: DisplayOptions) {
        let json = Self.parseObject(ViewJSON.encode(options))
        if let v = savedView(forKey: key) {
            updateView(v.id, display: ViewJSON.encode(options))
        } else if let row = viewPreferenceRow(key, personal: false) {
            if row.display != json { submit([Mutation(entity: ViewPreference.entity, id: row.id, kind: "update", data: ["display": json])]) }
        } else {
            submit([Mutation(entity: ViewPreference.entity, id: svId(), kind: "create", data: ["view_key": .string(key), "user_id": .null, "display": json])])
        }
        setPersonalDisplay(key, nil)
    }

    // MARK: Summary sidebar

    /// One line of the summary sidebar: a value (nil: none) and how many of the issues have it.
    public struct SummaryRow: Hashable, Sendable {
        public var value: String?
        public var title: String
        public var count: Int
    }

    public enum SummaryKind: String, CaseIterable, Sendable {
        case assignee, label, project
        public var title: String {
            switch self {
            case .assignee: "Assignees"
            case .label: "Labels"
            case .project: "Projects"
            }
        }
        public var field: FilterCondition.Field {
            switch self {
            case .assignee: .assignee
            case .label: .label
            case .project: .project
            }
        }
    }

    /// The issues broken down by assignee, label or project, most first ("No …" last). Labels
    /// count once per label an issue carries.
    public func summary(_ issues: [Issue], by kind: SummaryKind) -> [SummaryRow] {
        var counts: [String?: Int] = [:]
        for i in issues {
            switch kind {
            case .assignee: counts[i.assigneeId, default: 0] += 1
            case .project: counts[i.projectId, default: 0] += 1
            case .label:
                if i.labelIds.isEmpty { counts[nil, default: 0] += 1 }
                for l in Set(i.labelIds) { counts[l, default: 0] += 1 }
            }
        }
        let rows = counts.map { value, n -> SummaryRow in
            let title: String = switch kind {
            case .assignee: value.flatMap { users[$0]?.name } ?? "No assignee"
            case .project: value.flatMap { projects[$0]?.name } ?? "No project"
            case .label: value.flatMap { labels[$0] }.map(labelPath) ?? "No label"
            }
            return SummaryRow(value: value, title: title, count: n)
        }
        return rows.sorted { a, b in
            if (a.value == nil) != (b.value == nil) { return b.value == nil }
            if a.count != b.count { return a.count > b.count }
            return a.title.localizedCaseInsensitiveCompare(b.title) == .orderedAscending
        }
    }

    // MARK: One-off issue lists

    /// Issue ids for identifiers such as "TNG-1", in the given order, skipping unknown ones.
    public func issueIds(forKeys keys: [String]) -> [String] {
        var seen = Set<String>()
        return keys.compactMap { issue(forKey: $0)?.id }.filter { seen.insert($0).inserted }
    }
}

extension ViewFilter {
    /// The filter with one field narrowed to a single value (nil: "has none"), replacing any
    /// condition on that field: what a summary sidebar row does when clicked.
    public func narrowed(_ field: FilterCondition.Field, to value: String?) -> ViewFilter {
        var f = self
        f.conditions.removeAll { $0.field == field }
        f.conditions.append(value.map { FilterCondition(field, .in, [$0]) } ?? FilterCondition(field, .empty))
        return f
    }
}

/// Addresses that open a view, a filtered list or a one-off list of issues (docs/links.md).
/// The app owns `tangent://`; the server redirects the same paths from https (`links.rs`).
public enum ViewLink {
    /// A link to a saved view. It carries only the id: it opens only for people the view is
    /// shared with.
    public static func view(_ id: String, base: URL? = nil) -> String { address("view/\(id)", base: base) }

    /// A list path (`team/TNG/active`, `my-issues/assigned`, `view/<id>`, `issues`) with the
    /// filter in the address, so pasting it reopens the list with the same filter applied.
    public static func list(_ path: String, filter: ViewFilter, base: URL? = nil) -> String {
        let link = address(path, base: base)
        guard !filter.isEmpty else { return link }
        return "\(link)?filter=\(encode(filter))"
    }

    /// A temporary list of exactly these issues: `issues?ids=TNG-1,TNG-4`.
    public static func issues(_ keys: [String], base: URL? = nil) -> String {
        "\(address("issues", base: base))?ids=\(keys.map { $0.addingPercentEncoding(withAllowedCharacters: .alphanumerics.union(CharacterSet(charactersIn: "-"))) ?? $0 }.joined(separator: ","))"
    }

    /// The filter a link carries, if any.
    public static func filter(in url: URL) -> ViewFilter? {
        guard let raw = query(url, "filter") else { return nil }
        return ViewJSON.decode(ViewFilter.self, raw)
    }

    /// The issue keys of a one-off list link.
    public static func issueKeys(in url: URL) -> [String] {
        (query(url, "ids") ?? "").split(separator: ",").map { String($0).trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    }

    /// The path after the scheme and host (`team/TNG/active`), for `tangent://` and https links.
    public static func path(of url: URL) -> [String] {
        var parts = url.pathComponents.filter { $0 != "/" }
        if url.scheme == "tangent", let host = url.host { parts.insert(host, at: 0) }
        return parts
    }

    static func query(_ url: URL, _ name: String) -> String? {
        URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems?.first { $0.name == name }?.value
    }

    /// Compact JSON, every reserved character percent-encoded.
    static func encode(_ filter: ViewFilter) -> String {
        ViewJSON.encode(filter).addingPercentEncoding(withAllowedCharacters: .alphanumerics.union(CharacterSet(charactersIn: "-._~"))) ?? ""
    }

    static func address(_ path: String, base: URL?) -> String {
        guard let base else { return "tangent://\(path)" }
        var s = base.absoluteString
        while s.hasSuffix("/") { s.removeLast() }
        return "\(s)/\(path)"
    }
}

extension Workspace {
    fileprivate func svId() -> String { UUID().uuidString.lowercased() }
}
