import SwiftUI
import TangentKit

// Project page state, the data of the progress graph (drawn in ProjectProgressViews.swift, beside
// the page in ProjectSidebar.swift), and the Projects page's view tabs and filter menu.
// Kit side: `ProjectGraph.swift`, `ProjectViews.swift`; server: `server/src/project_page.rs`.

/// Project page state that outlives a view.
@MainActor
@Observable
final class ProjectPageUI {
    static let shared = ProjectPageUI()
    static let sidebarKey = "tangent.projectSidebar"

    /// The details sidebar beside a project's overview and issues (⌘I).
    var sidebar: Bool {
        didSet { if !AppModel.automated { UserDefaults.standard.set(sidebar, forKey: Self.sidebarKey) } }
    }
    /// The server's replay per project, and whether it came from there (else from issues alone).
    var events: [String: [ProgressEvent]] = [:]
    var fromServer: Set<String> = []
    /// The week under the pointer, per project (automation sets it too).
    var hover: [String: Date] = [:]
    var breakdown: ProgressBreakdown = .assignees
    /// The tab being renamed (project tabs and Projects page tabs).
    var renaming: String?
    var draftName = ""
    /// A section of the sidebar to scroll to ("progress"), then cleared.
    var scrollTo: String?
    /// Sidebar cards folded away, on this device.
    var folded: Set<String> {
        didSet { if !AppModel.automated { UserDefaults.standard.set(Array(folded), forKey: Self.foldedKey) } }
    }
    static let foldedKey = "tangent.projectSidebar.folded"
    /// The member picker is open (the sidebar's rows and the page's chip open the same one).
    var pickingMembers = false
    /// The new milestone row on the overview is open.
    var addingMilestone = false
    /// Agent instructions being written, so that leaving the page does not lose them.
    var instructionDrafts: [ProjectPlace: String] = [:]
    /// The last history read per project or initiative, so a page opens with it.
    var recent: [ProjectPlace: [PlaceActivity]] = [:]

    private init() {
        sidebar = AppModel.automated ? true : (UserDefaults.standard.object(forKey: Self.sidebarKey) as? Bool ?? true)
        folded = AppModel.automated ? [] : Set(UserDefaults.standard.stringArray(forKey: Self.foldedKey) ?? [])
    }

    /// Fetches a project's replay; offline it falls back to the issues' own timestamps.
    func load(_ projectId: String, _ app: AppModel) async {
        if let e = try? await app.sync.projectProgress(projectId) {
            events[projectId] = e
            fromServer.insert(projectId)
        }
    }
}

/// Everything the graph shows for one project, or for all projects of an initiative.
struct ProjectGraphData {
    /// Full weeks, which the prediction is measured on.
    let weeks: [ProjectWeek]
    /// What is drawn: a point per day while the work is young, then per week.
    let line: [ProjectWeek]
    let prediction: ProjectPrediction?
    let target: Date?
    let now: Date
    let points: Bool
    /// Whose week is under the pointer (`ProjectPageUI.hover`).
    let hoverId: String

    @MainActor
    init(_ ws: Workspace, projectId: String, now: Date = Date()) {
        let p = ws.projects[projectId]
        self.init(ws, id: projectId, projects: [projectId], start: p?.startDate, target: p?.targetDate, now: now)
    }

    @MainActor
    init(_ ws: Workspace, id: String, projects: [String], start: String?, target: String?, now: Date = Date()) {
        let issues = projects.flatMap { ws.issues(inProject: $0) }
        let events = projects.flatMap { p in ProjectPageUI.shared.events[p] ?? ProjectGraph.events(fromIssues: issues.filter { $0.projectId == p }) }
        let begin = start.flatMap { Self.day($0) }
        let weight = ws.graphWeight(issues)
        weeks = ProjectGraph.weekly(events, start: begin, now: now, calendar: Self.calendar, weight: weight)
        line = ProjectGraph.series(events, start: begin, now: now, calendar: Self.calendar, weight: weight)
        prediction = ProjectGraph.predict(weeks, now: now)
        self.target = target.flatMap { Self.day($0) }
        self.now = now
        points = ws.usesEstimates(issues)
        hoverId = id
    }

    static let calendar: Calendar = {
        var c = Calendar(identifier: .iso8601)
        c.timeZone = .current
        return c
    }()

    static func day(_ s: String) -> Date? {
        let f = DateFormatter()
        f.calendar = calendar
        f.timeZone = calendar.timeZone
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd"
        return f.date(from: String(s.prefix(10)))
    }

    func amount(_ v: Double) -> String {
        let n = v == v.rounded() ? String(Int(v)) : String(format: "%.1f", v)
        return points ? "\(n) pt\(v == 1 ? "" : "s")" : "\(n) issue\(v == 1 ? "" : "s")"
    }

    static func shortDate(_ d: Date) -> String { d.formatted(.dateTime.month(.abbreviated).day()) }
}

extension AppModel {
    /// The project's Issues tab filtered to exactly one assignee or label (the breakdown's
    /// rows): the row's condition replaces the tab's filters.
    func showProjectIssues(_ projectId: String, _ kind: ProgressBreakdown, _ value: String?) {
        go(.project(projectId))
        projectTab = .issues
        projectViewId = nil
        viewFilter = kind.filter(value)
    }
}

// MARK: Projects page tabs and filter

/// Each Projects page lists only the tabs pinned to that scope.
struct ProjectViewTabsBar: View {
    let teamId: String?
    /// The page's own controls after the filter menu (list options, layout, New project): the
    /// Projects page keeps one view bar, as the issue list does, instead of a second toolbar row.
    var trailing: AnyView? = nil
    @Environment(AppModel.self) private var app
    @State private var naming = false
    @State private var name = ""
    @State private var dragging: String?

    var body: some View {
        let ws = app.workspace
        let ui = app.projectUI
        let tabs = ws.projectListTabs(teamId: teamId)
        let page = ProjectPageUI.shared
        HStack(spacing: 5) {
            TabPill(title: "All projects", on: ui.viewTab == nil) { app.openProjectTab(nil) }
                .pointTarget("automation|project-tab|all")
            // A directory or import link can open a saved view without
            // pinning it for everyone. Keep its name visible while selected.
            if let id = ui.viewTab, let active = ws.views[id], active.kind == .projects, !active.pinned, !active.isPersonalTeamTab {
                TabPill(title: active.name, on: true) { app.openProjectTab(id) }
                    .contextMenu {
                        if ws.mayManageTeamView(active) {
                            Button(active.shared ? "Pin to Projects" : "Share and pin to Projects…") { app.requestProjectPin(active) }
                        }
                        ViewTabMenu(view: active)
                    }
            }
            if let id = ui.viewTab, let active = ws.views[id], !active.shared {
                Label("Only you", systemImage: "lock").font(.inter(12)).foregroundStyle(Color.cText3)
            }
            ForEach(tabs) { v in
                TabPill(title: v.name, on: ui.viewTab == v.id) { app.openProjectTab(v.id) }
                    .pointTarget("automation|project-tab|\(v.name)")
                    .contextMenu { ViewTabMenu(view: v) }
                    .onDrag { dragging = v.id; return NSItemProvider(object: v.id as NSString) }
                    .onDrop(of: [.text], isTargeted: nil) { _ in
                        if let d = dragging, d != v.id, ws.mayManageTeamView(v) { ws.moveTab(d, before: v.id) }
                        dragging = nil
                        return true
                    }
            }
            if let teamId {
                ForEach(ws.personalTeamTabs(teamId, kind: .projects)) { v in
                    TabPill(title: v.name, on: ui.viewTab == v.id, personal: true) { app.openProjectTab(v.id) }
                        .pointTarget("automation|project-tab|\(v.name)")
                        .contextMenu { ViewTabMenu(view: v) }
                }
            }
            Spacer()
            if let id = ui.viewTab, let view = ws.views[id], view.teamId != nil {
                Label(ws.scopeName(view), systemImage: "person.2")
                    .font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            if !ui.filter.isEmpty && app.maySaveProjectTab {
                Button { name = ""; naming = true } label: {
                    Text("Save view").font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                }
                .buttonStyle(.plain)
            }
            ProjectSummaryToggle()  // VIEW-15 (ProjectSummaryViews.swift)
            ProjectFilterMenu()
            if let trailing { trailing }
        }
        .padding(.leading, Tokens.panelInset).padding(.trailing, 10).frame(height: Tokens.headerHeight)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        .alert("Share and pin this view?", isPresented: Binding(
            get: { ui.pendingPin != nil }, set: { if !$0 { ui.pendingPin = nil } }
        ), presenting: ui.pendingPin.flatMap { ws.views[$0] }) { view in
            Button("Cancel", role: .cancel) {}
            Button("Share and pin") { app.pinProjectView(view.id) }
        } message: { view in
            if view.teamId != nil {
                Text("People with access to \(ws.scopeName(view)) will see “\(view.name)” and its filters on the Projects page. Project access stays the same.")
            } else {
                Text("Everyone in the workspace will see “\(view.name)” and its filters on the Projects page. Project access stays the same.")
            }
        }
        .alert("Save project view", isPresented: $naming) {
            TextField("View name", text: $name)
            Button("Save") { app.saveProjectView(name: name) }
            Button("Cancel", role: .cancel) {}
        } message: {
            if let team = teamId.flatMap({ ws.teams[$0] }) {
                Text("People with access to \(team.name) will see this tab and its filters on the team’s Projects page.")
            } else {
                Text("Keeps these filters as a tab on the Projects page, shared with the workspace.")
            }
        }
        .alert("Rename view", isPresented: Binding(get: { page.renaming.flatMap { ws.views[$0] }?.kind == .projects }, set: { if !$0 { page.renaming = nil } })) {
            TextField("Name", text: Binding(get: { page.draftName }, set: { page.draftName = $0 }))
            Button("Rename") { app.renameTab() }
            Button("Cancel", role: .cancel) { page.renaming = nil }
        }
        // The open tab's filter conditions, read-only.
        if let v = ui.viewTab.flatMap({ ws.views[$0] }), let f = ViewJSON.decode(ProjectFilter.self, v.filtersJSON), !f.isEmpty {
            ProjectFilterSummary(filter: f)
        }
        if !ui.filter.isEmpty {
            ProjectFilterSummary(filter: ui.filter, editable: true)
        }
    }
}

/// Copy link, favorite, rename, unpin and delete: the same menu on every view tab.
struct ViewTabMenu: View {
    @Environment(AppModel.self) private var app
    let view: SavedView

    var body: some View {
        let ws = app.workspace
        Button("Copy link") { app.copy("tangent://view/\(view.id)") }
        Button(ws.favorite(.view, view.id) == nil ? "Add to favorites" : "Remove from favorites") { ws.toggleFavorite(.view, view.id) }
        Button("Rename…") { ProjectPageUI.shared.draftName = view.name; ProjectPageUI.shared.renaming = view.id }
        if view.projectId != nil {
            Button("Edit filters") { app.go(.view(view.id)); app.filterPanelOpen = true }
        }
        // INBOX-27: follow a project view (ProjectViewsUI.swift).
        if view.kind == .projects { FollowViewButton(view: view) }
        PersonalTeamTabButton(view: view)
        if view.kind == .projects && view.pinned && ws.mayManageTeamView(view) {
            Button("Remove from Projects page") { ws.setPinned(view.id, false); if app.projectUI.viewTab == view.id { app.openProjectTab(nil) } }
        }
        if view.ownerId == ws.meId {
            Divider()
            Button("Delete view", role: .destructive) { app.deleteTab(view.id) }
        }
    }
}

extension AppModel {
    /// What "Add saved view to Projects page" offers: project-list views that are not tabs (an
    /// initiative's tabs stay on their initiative, `Workspace.projectListViews`).
    var projectViewsToPin: [SavedView] {
        workspace.projectListViews.filter { view in
            !view.pinned && workspace.mayManageTeamView(view) &&
                (projectUI.pageTeamId == nil || projectUI.pageTeamId == view.teamId)
        }
    }

    var maySaveProjectTab: Bool {
        guard let id = projectUI.pageTeamId else { return true }
        guard let team = workspace.teams[id] else { return false }
        return TeamRules.mayEdit(workspace, team: team, area: .views)
    }

    func requestProjectPin(_ view: SavedView) {
        if view.shared {
            pinProjectView(view.id)
        } else if view.ownerId == workspace.meId {
            projectUI.pendingPin = view.id
        }
    }

    func pinProjectView(_ id: String) {
        guard let view = workspace.views[id], view.kind == .projects, !view.pinned,
              view.shared || view.ownerId == workspace.meId else { return }
        workspace.setPinned(id, true)
        guard workspace.views[id]?.pinned == true else { return }
        if projectUI.pageTeamId != view.teamId { go(.projects(view.teamId)) }
        openProjectTab(id)
    }

    /// Opens a Projects page tab with the display it was saved with; "All projects" (nil)
    /// goes back to the default display, not the last view's (`ProjectViewDisplay.forTab`).
    func openProjectTab(_ id: String?) {
        if let id {
            guard let view = workspace.views[id], view.kind == .projects, view.initiativeId == nil,
                  ((view.pinned || view.isPersonalTeamTab) ? view.teamId : nil) == projectUI.pageTeamId else { return }
        }
        projectUI.viewTab = id
        let d = ProjectViewDisplay.forTab(id, in: workspace)
        projectUI.apply(d)  // grouping, ordering, completed window, timeline (ProjectViewsUI.swift)
        projectLayout = d.layout.flatMap(ProjectLayout.init(rawValue:)) ?? .list
    }

    /// Saves the Projects page filter as a pinned view tab and opens it.
    func saveProjectView(name: String) {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !n.isEmpty, maySaveProjectTab else { return }
        let display = projectUI.display(layout: projectLayout)
        let id = workspace.createProjectView(name: n, teamId: projectUI.pageTeamId, filter: projectUI.filter, display: display)
        projectUI.filter = ProjectFilter()
        projectUI.viewTab = id
    }

    func renameTab() {
        let ui = ProjectPageUI.shared
        let n = ui.draftName.trimmingCharacters(in: .whitespacesAndNewlines)
        if let id = ui.renaming, !n.isEmpty { workspace.updateView(id, name: n) }
        ui.renaming = nil
    }

    func deleteTab(_ id: String) {
        if projectViewId == id { projectViewId = nil }
        if projectUI.viewTab == id { openProjectTab(nil) }
        workspace.deleteView(id)
    }
}

/// A page tab: a capsule, filled when selected.
struct TabPill: View {
    let title: String
    let on: Bool
    var personal = false
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 4) {
                if personal { Image(systemName: "lock").font(.system(size: 10)).accessibilityLabel("Only you") }
                Text(title)
            }.font(.inter(13)).foregroundStyle(on ? Color.cText : Color.cText2).lineLimit(1)
                .padding(.horizontal, 10).frame(height: 28)
                .background(on ? Color.cSidebarSelected : (hover ? Color.cHover : Color.cPanelRaised), in: Capsule())
                .overlay(Capsule().strokeBorder(on ? Color.clear : Color.cBorder, lineWidth: 1))
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}

/// The Projects page's filter menu: status, priority, lead, team, labels and health. With
/// `target` it edits that filter instead (an initiative tab's, INIT-14).
struct ProjectFilterMenu: View {
    @Environment(AppModel.self) private var app
    var target: Binding<ProjectFilter>? = nil

    private var filter: ProjectFilter {
        get { target?.wrappedValue ?? app.projectUI.filter }
        nonmutating set { if let target { target.wrappedValue = newValue } else { app.projectUI.filter = newValue } }
    }

    var body: some View {
        let ws = app.workspace
        Menu {
            Menu("Status") { ForEach(ProjectStatus.allCases, id: \.self) { s in item(.projectStatus, s.rawValue, s.title) } }
            Menu("Dependencies") { ForEach(DependencyFilter.allCases, id: \.self) { d in item(.dependency, d.rawValue, d.title) } }  // PROJ-32
            Menu("Priority") { ForEach(Priority.menuOrder, id: \.self) { p in item(.priority, String(p.rawValue), p.title) } }
            Menu("Lead") {
                item(.lead, nil, "No lead")
                ForEach(ws.users.values.sorted { $0.name < $1.name }) { u in item(.lead, u.id, u.name) }
            }
            Menu("Teams") { ForEach(ws.sortedTeams) { t in item(.team, t.id, t.name) } }
            Menu("Labels") { ProjectLabelFilterItems(target: target) }  // PROJ-28: groups and same-named team labels as one
            Menu("Health") {
                item(.health, nil, "No update")
                ForEach(ProjectHealth.allCases, id: \.self) { h in item(.health, h.rawValue, h.title) }
            }
            // Customers with a request on the project or its issues (CUST-17), while customers are on.
            if ws.customersEnabled {
                Menu("Customers") {
                    item(.customer, nil, "No customer")
                    ForEach(ws.sortedCustomers) { c in item(.customer, c.id, c.name) }
                }
            }
            if !filter.isEmpty {
                Divider()
                Button("Clear filters") { filter = ProjectFilter() }
            }
            // Saved project views that are not tabs (taken off, or saved elsewhere): pin one back.
            let unpinned = app.projectViewsToPin
            if target == nil, !unpinned.isEmpty {
                Divider()
                Menu("Add saved view to Projects page") {
                    ForEach(unpinned) { v in
                        Button { app.requestProjectPin(v) } label: {
                            if v.shared { Text(v.name) } else { Label(v.name + "…", systemImage: "lock") }
                        }
                    }
                }
            }
        } label: {
            RoundFace(glyph: "list-filter", on: !filter.isEmpty)
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Filter projects")
    }

    private func item(_ field: ProjectCondition.Field, _ value: String?, _ title: String) -> some View {
        Button { var f = filter; f.toggle(field, value); filter = f } label: {
            if filter.values(field).contains(value) { Label(title, systemImage: "checkmark") } else { Text(title) }
        }
    }
}

/// The conditions of a project filter as chips ("Status is Started").
struct ProjectFilterSummary: View {
    @Environment(AppModel.self) private var app
    let filter: ProjectFilter
    var editable = false
    /// The filter the chips' x buttons edit (default: the Projects page's).
    var target: Binding<ProjectFilter>? = nil
    /// Inside a page section (an initiative's tabs): no page inset or separator.
    var bare = false

    var body: some View {
        let ws = app.workspace
        HStack(spacing: 6) {
            ForEach(Array(filter.conditions.enumerated()), id: \.offset) { i, c in
                HStack(spacing: 5) {
                    Text(c.field.title).foregroundStyle(Color.cText3)
                    Text(PlanningFilterText.op(c.op, count: c.values.count, plural: PlanningFilterText.plural(c.field))).foregroundStyle(Color.cText3)
                    Text(c.values.map { PlanningFilterText.label(c.field, $0, ws) }.joined(separator: ", ")).foregroundStyle(Color.cText)
                    if editable {
                        Button { if let target { target.wrappedValue.conditions.remove(at: i) } else { app.projectUI.filter.conditions.remove(at: i) } } label: { Glyph(name: "x", size: 11).foregroundStyle(Color.cText3) }
                            .buttonStyle(.plain)
                    }
                }
                .font(.inter(12, .medium))
                .padding(.horizontal, 8).frame(height: 24)
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            Spacer()
        }
        .padding(.horizontal, bare ? 0 : Tokens.panelInset).frame(height: bare ? 30 : 38)
        .overlay(alignment: .bottom) { if !bare { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) } }
    }

}

/// The same operators and names appear on chips and in the Views directory.
@MainActor
enum PlanningFilterText {
    static func plural(_ field: ProjectCondition.Field) -> Bool {
        [.team, .label, .member, .customer, .dependency].contains(field)
    }

    static func op(_ op: ProjectCondition.Op, count: Int, plural: Bool) -> String {
        switch op {
        case .in where plural: count > 1 ? "include any of" : "include"
        case .in: count > 1 ? "is any of" : "is"
        case .notIn: plural ? "exclude" : "is not"
        case .empty: plural ? "are empty" : "is empty"
        case .notEmpty: plural ? "are set" : "is set"
        case .before: "before"
        case .after: "on or after"
        case .contains: "contains"
        }
    }

    static func label(_ field: ProjectCondition.Field, _ v: String?, _ ws: Workspace) -> String {
        guard let v else { return field == .lead ? "No lead" : field == .health ? "No update" : field == .customer ? "No customer" : "None" }
        switch field {
        case .projectStatus: return ProjectStatus(rawValue: v)?.title ?? v
        case .priority: return Int(v).flatMap(Priority.init(rawValue:))?.title ?? v
        case .lead, .member: return ws.users[v]?.name ?? "Unavailable member"
        case .team: return ws.teams[v]?.name ?? "Unavailable team"
        case .initiative: return ws.initiatives[v]?.name ?? "Unavailable initiative"
        case .label: return ws.projectLabels[v]?.name ?? "Unavailable label"
        case .health: return ProjectHealth(rawValue: v)?.title ?? v
        case .dependency: return DependencyFilter(rawValue: v)?.title ?? v
        case .customer: return ws.customers[v]?.name ?? "Unavailable customer"
        default: return v
        }
    }

    private static func initiativeLabel(_ field: InitiativeCondition.Field, _ v: String?, _ ws: Workspace) -> String {
        switch field {
        case .initiativeStatus: v.flatMap(InitiativeStatus.init(rawValue:))?.title ?? "Unknown status"
        case .owner: v == nil ? "No owner" : label(.lead, v, ws)
        case .team: label(.team, v, ws)
        case .priority: label(.priority, v, ws)
        case .health: label(.health, v, ws)
        case .targetDate: label(.targetDate, v, ws)
        case .customer: label(.customer, v, ws)
        case .name: label(.name, v, ws)
        }
    }

    private static func term(_ field: String, _ operation: ProjectCondition.Op, _ values: [String], plural: Bool) -> String {
        let verb = op(operation, count: values.count, plural: plural)
        return [field, verb, values.joined(separator: ", ")].filter { !$0.isEmpty }.joined(separator: " ")
    }

    static func summary(_ view: SavedView, in ws: Workspace) -> String {
        if view.kind == .initiatives {
            guard let f = ViewJSON.decode(InitiativeFilter.self, view.filtersJSON), !f.isEmpty else { return "Initiative view" }
            return f.conditions.map { c in
                term(c.field.title, c.op, c.values.map { initiativeLabel(c.field, $0, ws) }, plural: c.field == .customer)
            }.joined(separator: f.match == .any ? " or " : " and ")
        }
        guard let f = ViewJSON.decode(ProjectFilter.self, view.filtersJSON), !f.isEmpty else { return "Projects page view" }
        return f.conditions.map { c in
            term(c.field.title, c.op, c.values.map { label(c.field, $0, ws) }, plural: plural(c.field))
        }.joined(separator: f.match == .any ? " or " : " and ")
    }
}
