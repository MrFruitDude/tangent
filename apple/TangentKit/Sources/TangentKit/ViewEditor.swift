import Foundation

// Creating and editing a saved view on its own page: what is being written before it is saved, who
// will see it, and the lists of the Views page. The page is `apple/Shared/ViewEditor.swift`.

/// A view while it is being made, or the name, icon and place of one being edited.
public struct ViewDraft: Equatable, Sendable {
    /// "Save to": only me, one team, or everyone in the workspace.
    public enum Place: Hashable, Sendable {
        case personal, team(String), workspace
    }

    /// The view being edited; nil for a new one.
    public var viewId: String?
    public var kind: SavedView.Kind
    /// The team whose Views page this was opened from. A personal view lists that team's work.
    public var pageTeamId: String?
    public var place: Place
    public var name = ""
    public var description = ""
    public var icon: String?
    public var color: String?
    public var issueFilter = ViewFilter()
    public var issueDisplay = DisplayOptions()
    public var projectFilter = ProjectFilter()
    public var projectDisplay = ProjectViewDisplay()

    public init(kind: SavedView.Kind = .issues, team: String? = nil, place: Place? = nil) {
        self.kind = kind
        pageTeamId = team
        self.place = place ?? team.map(Place.team) ?? .personal
    }

    /// The name, icon and place of a saved view. Its filters and display stay on its page.
    public init(editing v: SavedView) {
        self.init(kind: v.kind, team: v.teamId, place: !v.shared ? .personal : v.teamId.map(Place.team) ?? .workspace)
        viewId = v.id
        name = v.name
        description = v.description ?? ""
        icon = v.icon
        color = v.color
    }

    /// The name in use while none is typed, and what the page's breadcrumb then says.
    public var placeholder: String { kind == .projects ? "All projects" : "All issues" }

    public var savedName: String {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        return n.isEmpty ? placeholder : n
    }

    /// The team whose issues or projects the view lists; nil for every team. The preview uses it
    /// too, so it changes along with "Save to".
    public var scopeTeamId: String? {
        switch place {
        case .personal: pageTeamId
        case .team(let id): id
        case .workspace: nil
        }
    }

    public var shared: Bool { place != .personal }
}

extension Workspace {
    /// Teams a view can be saved to: those whose shared views I may change (MEM-11).
    public var viewTeams: [Team] { sortedTeams.filter { TeamRules.mayEdit(self, team: $0, area: .views) } }

    /// A new draft for the Views page of `team`, or of the workspace: saved to that team when I may.
    public func newViewDraft(kind: SavedView.Kind = .issues, team: String?) -> ViewDraft {
        let mayShare = team.map { t in viewTeams.contains { $0.id == t } } ?? false
        return ViewDraft(kind: kind, team: team, place: mayShare ? nil : .personal)
    }

    /// Saves a new view and returns its id.
    @discardableResult
    public func createView(from d: ViewDraft) -> String {
        let text = d.description.trimmingCharacters(in: .whitespacesAndNewlines)
        let projects = d.kind == .projects
        return createView(name: d.savedName, teamId: d.scopeTeamId,
                          filters: projects ? ViewJSON.encode(d.projectFilter) : ViewJSON.encode(d.issueFilter),
                          display: projects ? ViewJSON.encode(d.projectDisplay) : ViewJSON.encode(d.issueDisplay),
                          shared: d.shared, description: text.isEmpty ? nil : text, icon: d.icon, color: d.color,
                          extra: ["kind": .string(d.kind.rawValue)])
    }

    /// Whether I may change where a view is saved. Tabs of a project or initiative stay there.
    public func mayMoveView(_ v: SavedView) -> Bool {
        v.ownerId != nil && v.ownerId == meId && v.projectId == nil && v.initiativeId == nil
    }

    /// Whether I may write to a view: my own, or a shared one its team lets me change.
    public func mayEditView(_ v: SavedView) -> Bool {
        (v.shared || v.ownerId == meId) && (!v.shared || mayManageTeamView(v))
    }

    /// Writes the name, description, icon and place of an edited view: only what changed.
    public func saveDetails(_ d: ViewDraft) {
        guard let id = d.viewId, let v = views[id], mayEditView(v) else { return }
        var fields: Row = [:]
        if d.savedName != v.name, !d.name.trimmingCharacters(in: .whitespaces).isEmpty { fields["name"] = .string(d.savedName) }
        let text = d.description.trimmingCharacters(in: .whitespacesAndNewlines)
        if text != (v.description ?? "") { fields["description"] = text.isEmpty ? .null : .string(text) }
        if d.icon != v.icon { fields["icon"] = .from(d.icon) }
        if d.color != v.color { fields["color"] = .from(d.color) }
        if mayMoveView(v) {
            if d.shared != v.shared { fields["shared"] = .bool(d.shared) }
            if d.scopeTeamId != v.teamId { fields["team_id"] = .from(d.scopeTeamId) }
            // A tab is shared and belongs to its page, so a view that leaves either stops being one.
            if v.pinned, fields["team_id"] != nil || !d.shared { fields["pinned"] = .bool(false) }
        }
        if !fields.isEmpty { updateView(id, fields: fields) }
    }

    /// Writes a project view's filters and display. Options the page went back on are removed;
    /// keys this app does not know stay.
    public func saveProjectView(_ id: String, filter: ProjectFilter, display: ProjectViewDisplay) {
        guard let v = views[id], v.kind == .projects else { return }
        var merged = v.display.object ?? [:]
        for k in ProjectViewDisplay.CodingKeys.allCases { merged[k.rawValue] = nil }
        for (k, value) in ViewJSON.decode(JSON.self, ViewJSON.encode(display))?.object ?? [:] where value != .null { merged[k] = value }
        updateView(id, filters: ViewJSON.encode(filter), fields: ["display": .object(merged)])
    }

    /// The Views page's list of one kind, narrowed by what is typed: a view's name, description,
    /// place or owner. Initiative views are on the Initiatives page.
    public func viewDirectory(team: String?, kind: SavedView.Kind, matching query: String = "") -> [SavedView] {
        let q = query.trimmingCharacters(in: .whitespaces)
        return viewDirectory(team: team).filter { v in
            guard v.kind == kind else { return false }
            guard !q.isEmpty else { return true }
            return [v.name, v.description, v.shared ? scopeName(v) : "Only you", v.ownerId.flatMap { users[$0]?.name }]
                .contains { $0?.localizedCaseInsensitiveContains(q) == true }
        }
    }
}

/// What a project's list row or board card shows besides its name (`display.properties`).
public enum ProjectField: String, CaseIterable, Codable, Sendable {
    case priority, identifier, lead, targetDate, status, progress, health

    public var title: String {
        switch self {
        case .priority: "Priority"
        case .identifier: "ID"
        case .lead: "Lead"
        case .targetDate: "Target date"
        case .status: "Status"
        case .progress: "Progress"
        case .health: "Health"
        }
    }
}
