import SwiftUI
import TangentKit

// Project views' display options (grouping, ordering, completed window, timeline zoom,
// properties and cycles: VIEW-52..54, VIEW-29..31), following a project view (INBOX-27), and
// initiative views on the Initiatives page (VIEW-03). The rules are in the kit
// (ProjectViewOptions.swift) and on the server (server/src/project_views.rs).

/// Which properties project rows and cards show, and whether the board keeps empty columns. Part of
/// the project list's display, beside `ProjectUIState`.
@MainActor @Observable
final class ProjectFieldsUI {
    static let shared = ProjectFieldsUI()
    var fields = ProjectField.allCases
    var showEmptyColumns = true

    func toggle(_ f: ProjectField) {
        // Kept in one order, so switching one off and on again is no change.
        fields = ProjectField.allCases.filter { $0 == f ? !fields.contains(f) : fields.contains($0) }
    }
}

extension EnvironmentValues {
    /// The properties a project list shows. Search results and other lists show all of them.
    @Entry var projectFields = Set(ProjectField.allCases)
}

extension ProjectUIState {
    /// Stored options as the page writes them, with every default filled in.
    static func normalized(_ d: ProjectViewDisplay) -> ProjectViewDisplay {
        let probe = ProjectUIState()
        probe.apply(d, fields: nil)
        var out = probe.display(layout: d.layout.flatMap(ProjectLayout.init(rawValue:)) ?? .list)
        out.properties = Self.fields(d).map(\.rawValue)
        out.showEmptyGroups = d.showEmptyGroups ?? true
        return out
    }

    private static func fields(_ d: ProjectViewDisplay) -> [ProjectField] {
        guard let p = d.properties else { return ProjectField.allCases }
        return ProjectField.allCases.filter { p.contains($0.rawValue) }
    }

    /// `list` inside the completed window, in the chosen order.
    func arranged(_ list: [Project], in ws: Workspace, now: Date = Date()) -> [Project] {
        ws.orderProjects(ws.projects(list, completed: completed, now: now), by: ordering, reverse: reverse)
    }

    /// The display options as a view stores them.
    func display(layout: ProjectLayout) -> ProjectViewDisplay {
        var d = ProjectViewDisplay(grouping: grouping.rawValue, layout: layout.rawValue, ordering: ordering.rawValue, reverse: reverse,
                                   completed: completed.rawValue, timelineZoom: zoom.rawValue,
                                   timelineProperties: timelineProperties.map(\.rawValue), cycleTeamId: cycleTeamId)
        if grouping == .labelGroup { d.groupLabelGroupId = labelGroupId }
        if !labelGroupColumns.isEmpty { d.labelGroupColumns = labelGroupColumns }
        d.latestUpdate = latestUpdate?.token
        d.properties = ProjectFieldsUI.shared.fields.map(\.rawValue)
        d.showEmptyGroups = ProjectFieldsUI.shared.showEmptyColumns
        return d
    }

    /// Takes on a saved view's display options (missing ones fall back to the defaults).
    func apply(_ d: ProjectViewDisplay) { apply(d, fields: .shared) }

    /// `fields`: where the shown properties go (nil: nowhere, to compare options only).
    private func apply(_ d: ProjectViewDisplay, fields: ProjectFieldsUI?) {
        fields?.fields = Self.fields(d)
        fields?.showEmptyColumns = d.showEmptyGroups ?? true
        grouping = d.grouping.flatMap(ProjectGrouping.init(rawValue:)) ?? .none
        ordering = d.ordering.flatMap(ProjectOrdering.init(rawValue:)) ?? .manual
        reverse = d.reverse ?? false
        completed = d.completed.flatMap(CompletedProjects.init(rawValue:)) ?? .all
        zoom = d.timelineZoom.flatMap(TimelineZoom.init(rawValue:)) ?? .month
        timelineProperties = d.timelineProperties?.compactMap(TimelineProperty.init(rawValue:)) ?? TimelineProperty.defaults
        cycleTeamId = d.cycleTeamId
        labelGroupId = d.groupLabelGroupId
        labelGroupColumns = d.labelGroupColumns ?? []
        latestUpdate = d.latestUpdate.flatMap(LatestUpdateFilter.init(token:))
    }

    func toggle(_ p: TimelineProperty) {
        timelineProperties = TimelineProperty.allCases.filter { $0 == p ? !timelineProperties.contains(p) : timelineProperties.contains($0) }
    }
}

extension AppModel {
    /// Writes the page's display options into the open Projects page tab (keeping keys this
    /// client does not set, like how the view was shared before it was pinned).
    func saveProjectTabDisplay() {
        guard let id = projectUI.viewTab, let v = workspace.views[id], v.kind == .projects else { return }
        workspace.saveViewDisplay(id, projectUI.display(layout: projectLayout))
    }

    /// Whether the page's display differs from the open tab's saved one.
    var projectTabDisplayChanged: Bool {
        guard let id = projectUI.viewTab, let v = workspace.views[id], let d = ViewJSON.decode(ProjectViewDisplay.self, v.displayJSON) else { return false }
        var saved = d
        if saved.layout.flatMap(ProjectLayout.init(rawValue:)) == nil { saved.layout = projectLayout.rawValue }
        return ProjectUIState.normalized(saved) != projectUI.display(layout: projectLayout)
    }
}

// MARK: Display options menu

/// The display options of a project list: grouping, ordering, completed projects, and the
/// timeline's zoom, bar properties and cycles. Sits in `ProjectListOptions`.
struct ProjectDisplayMenuItems: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = app.projectUI
        let ws = app.workspace
        Picker("Grouping", selection: Binding(get: { ui.grouping }, set: { ui.grouping = $0 })) {
            ForEach(ProjectGrouping.allCases.filter { ($0 != .labelGroup || ui.grouping == .labelGroup) && ($0 != .customer || ws.customersEnabled) }, id: \.self) { g in
                Text(g == .labelGroup ? ws.projectLabels[ui.labelGroupId ?? ""]?.name ?? g.title : g.title).tag(g)
            }
        }
        ProjectLabelDisplayItems()  // PROJ-28
        Picker("Ordering", selection: Binding(get: { ui.ordering }, set: { ui.ordering = $0 })) {
            ForEach(ProjectOrdering.allCases, id: \.self) { Text($0.title).tag($0) }
        }
        Toggle("Reverse order", isOn: Binding(get: { ui.reverse }, set: { ui.reverse = $0 })).disabled(ui.ordering == .manual)
        Picker("Completed projects", selection: Binding(get: { ui.completed }, set: { ui.completed = $0 })) {
            ForEach(CompletedProjects.allCases, id: \.self) { Text($0.title).tag($0) }
        }
        Menu("Timeline") {
            Picker("Zoom", selection: Binding(get: { ui.zoom }, set: { ui.zoom = $0 })) {
                ForEach(TimelineZoom.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            Menu("Properties") {
                ForEach(TimelineProperty.allCases, id: \.self) { p in
                    Toggle(p.title, isOn: Binding(get: { ui.timelineProperties.contains(p) }, set: { _ in ui.toggle(p) }))
                }
            }
            Picker("Cycles", selection: Binding(get: { ui.cycleTeamId }, set: { ui.cycleTeamId = $0 })) {
                Text("None").tag(String?.none)
                ForEach(ws.sortedTeams.filter { !ws.cycles(team: $0.id).isEmpty }) { t in Text(t.name).tag(Optional(t.id)) }
            }
        }
        if let id = ui.viewTab, let v = ws.views[id], app.projectTabDisplayChanged {
            Divider()
            Button("Save display to “\(v.name)”") { app.saveProjectTabDisplay() }
        }
    }
}

/// A project view's display options: layout, grouping, order, finished projects and what rows,
/// cards or timeline bars show.
struct ProjectDisplayPanel: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var ui = app.projectUI
        @Bindable var shown = ProjectFieldsUI.shared
        let ws = app.workspace
        let layout = app.projectLayout
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 6) {
                ForEach(ProjectLayout.allCases, id: \.self) { l in
                    DisplayLayoutButton(title: l.title, glyph: l == .list ? "list" : l == .board ? "ribbon.board" : "chart-gantt", on: layout == l) { app.projectLayout = l }
                }
            }
            VStack(spacing: 8) {
                // The board's columns are the statuses.
                if layout != .board {
                    DisplayOption(title: "Grouping", selection: $ui.grouping, cases: groupings) { g in
                        g == .labelGroup ? ws.projectLabels[ui.labelGroupId ?? ""]?.name ?? g.title : g == .none ? "No grouping" : g.title
                    }
                }
                DisplayOption(title: "Ordering", selection: $ui.ordering, cases: ProjectOrdering.allCases) { $0.title }
                DisplayToggle(title: "Reverse order", on: $ui.reverse)
                    .disabled(ui.ordering == .manual).opacity(ui.ordering == .manual ? 0.5 : 1)
                DisplayOption(title: "Completed projects", selection: $ui.completed, cases: CompletedProjects.allCases) { $0.title }
                if layout == .board { DisplayToggle(title: "Show empty columns", on: $shown.showEmptyColumns) }
                if layout == .timeline {
                    DisplayOption(title: "Zoom", selection: $ui.zoom, cases: TimelineZoom.allCases) { $0.title }
                    DisplayOption(title: "Show cycles", selection: $ui.cycleTeamId, cases: [nil] + cycleTeams.map(\.id)) { id in
                        id.flatMap { ws.teams[$0]?.name } ?? "None"
                    }
                }
            }
            Divider()
            VStack(alignment: .leading, spacing: 8) {
                Text("Display properties").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                FlowLayout(spacing: 6) {
                    if layout == .timeline {
                        ForEach(TimelineProperty.allCases, id: \.self) { p in DisplayChip(title: p.title, on: ui.timelineProperties.contains(p)) { ui.toggle(p) } }
                    } else {
                        ForEach(ProjectField.allCases, id: \.self) { f in DisplayChip(title: f.title, on: shown.fields.contains(f)) { shown.toggle(f) } }
                    }
                }
            }
        }
        .padding(14)
        .frame(width: 300)
        .background(Color.cPanelRaised)
    }

    private var groupings: [ProjectGrouping] {
        ProjectGrouping.allCases.filter { ($0 != .labelGroup || app.projectUI.grouping == .labelGroup) && ($0 != .customer || app.workspace.customersEnabled) }
    }

    private var cycleTeams: [Team] { app.workspace.sortedTeams.filter { !app.workspace.cycles(team: $0.id).isEmpty } }
}

/// A group header's leading icon: the person, health, status, priority or initiative.
struct ProjectGroupIcon: View {
    @Environment(AppModel.self) private var app
    let group: ProjectGroup
    let grouping: ProjectGrouping

    var body: some View {
        let ws = app.workspace
        switch grouping {
        case .lead, .member: Avatar(user: group.value.flatMap { ws.users[$0] }, size: 16)
        case .health:
            HealthIcon(state: ProjectHealthState(health: group.value.flatMap(ProjectHealth.init(rawValue:))))
        case .status:
            if let s = group.projects.first?.status { ProjectStatusIcon(status: s, size: 13) }
        case .priority:
            if let pr = group.priority { PriorityIcon(priority: pr, size: 14) }
        case .initiative:
            if let i = group.value.flatMap({ ws.initiatives[$0] }) { InitiativeStatusIcon(status: i.status, size: 13) } else { Glyph(name: "target", size: 13).foregroundStyle(Color.cText3) }
        case .team:
            if let t = group.value.flatMap({ ws.teams[$0] }) { TeamIconView(team: t) } else { EmptyView() }
        case .start, .target: Glyph(name: "calendar", size: 13).foregroundStyle(Color.cText3)
        case .label, .labelGroup:
            Circle().fill(Color(hexString: ProjectLabelGroupColor.of(group, grouping, ws))).frame(width: 9, height: 9)
                .opacity(group.value == nil ? 0.3 : 1)
        case .customer: CustomerLogo(customer: group.value.flatMap { ws.customers[$0] }, size: 16).opacity(group.value == nil ? 0.3 : 1)
        case .none: EmptyView()
        }
    }
}

extension ProjectHealthState {
    init(health: ProjectHealth?) {
        self.health = health
        self.staleness = nil
    }
}

/// A team's colour chip for headers.
struct TeamIconView: View {
    let team: Team
    var body: some View {
        if team.icon == nil {
            RoundedRectangle(cornerRadius: 3).fill(Color(hexString: team.color)).frame(width: 12, height: 12)
        } else {
            TeamIcon(team: team, size: 13)
        }
    }
}

// MARK: Following

/// "Follow view" on a project view tab's menu: inbox alerts when projects enter it or change in it.
struct FollowViewButton: View {
    @Environment(AppModel.self) private var app
    let view: SavedView

    var body: some View {
        let ws = app.workspace
        if view.kind != .initiatives {
            let on = ws.isFollowingView(view.id)
            Button(on ? "Unfollow view" : "Follow view") { ws.followView(view.id, !on) }
            if view.kind == .projects { SlackViewMenu(viewId: view.id) }
        }
    }
}

// MARK: Initiative views (VIEW-03)

/// Initiatives page state for its saved views: the open view, the unsaved filter and display.
@MainActor @Observable
final class InitiativeViewUI {
    static let shared = InitiativeViewUI()
    /// The open initiative view (`nil`: the overview's Active, Planned and Completed lists).
    var viewId: String?
    var filter = InitiativeFilter()
    var grouping: InitiativeGrouping = .none
    var ordering: ProjectOrdering = .manual
    var reverse = false
    var naming = false
    var draftName = ""

    func open(_ id: String?, in ws: Workspace) {
        viewId = id
        InitiativeUI.shared.selection = []
        filter = InitiativeFilter()
        (grouping, ordering, reverse) = (.none, .manual, false)
        guard let id, let v = ws.views[id], let d = ViewJSON.decode(ProjectViewDisplay.self, v.displayJSON) else { return }
        grouping = d.grouping.flatMap(InitiativeGrouping.init(rawValue:)) ?? .none
        ordering = d.ordering.flatMap(ProjectOrdering.init(rawValue:)) ?? .manual
        reverse = d.reverse ?? false
    }

    /// The page shows a view's (or arranged) list instead of the overview's three lists.
    var isArranging: Bool { viewId != nil || !filter.isEmpty || grouping != .none || ordering != .manual }

    var display: ProjectViewDisplay { ProjectViewDisplay(grouping: grouping.rawValue, layout: "list", ordering: ordering.rawValue, reverse: reverse) }

    /// What the open view (or the unsaved filter over every initiative) lists, ordered.
    func listed(in ws: Workspace) -> [Initiative] {
        ws.initiativesListed(viewId: viewId, filter: filter, ordering: ordering, reverse: reverse)
    }

    /// The open view's grouping or ordering differ from what it saved.
    func displayChanged(in ws: Workspace) -> Bool {
        guard let id = viewId else { return false }
        return ws.initiativeViewDisplayChanged(id, display)
    }

    /// Writes the display options into the open initiative view.
    func saveDisplay(in ws: Workspace) {
        guard let id = viewId, let v = ws.views[id], v.kind == .initiatives else { return }
        ws.saveViewDisplay(id, display)
    }

    /// A copy of a personal view must keep its filters private.
    func save(name: String, in ws: Workspace) {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !n.isEmpty else { return }
        var f = filter
        var shared = true
        if let id = viewId {
            guard let source = ws.views[id], let base = ViewJSON.decode(InitiativeFilter.self, source.filtersJSON) else { return }
            f.conditions = base.conditions + f.conditions
            shared = source.shared
        }
        let id = ws.createInitiativeView(name: n, filter: f, display: display, shared: shared)
        viewId = id
        filter = InitiativeFilter()
    }
}

/// The Initiatives page's saved views as pills after the overview's lists, with a filter menu,
/// display options and Save view.
struct InitiativeViewPills: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let vui = InitiativeViewUI.shared
        @Bindable var b = vui
        let ui = InitiativeUI.shared
        let selected = vui.viewId.flatMap { ws.views[$0] }
        ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach(InitiativeSection.allCases, id: \.self) { s in
                        InitiativePill(label: "\(s.title) \(ws.initiatives(in: s).count)", on: ui.section == s && !vui.isArranging) {
                            ui.section = s
                            vui.open(nil, in: ws)
                        }.id(s.rawValue)
                    }
                    ForEach(ws.initiativeViews) { v in
                        InitiativePill(label: v.name, on: vui.viewId == v.id, personal: !v.shared) { vui.open(v.id, in: ws) }
                            .help(v.shared ? v.name : "\(v.name) · Only you")
                            .contextMenu {
                                Button("Copy link") { app.copy("tangent://view/\(v.id)") }
                                if v.ownerId == ws.meId {
                                    Button("Delete view", role: .destructive) {
                                        if vui.viewId == v.id { vui.open(nil, in: ws) }
                                        ws.deleteView(v.id)
                                    }
                                }
                            }
                            .id(v.id)
                    }
                }
            }
            .frame(height: 30)
            .onChange(of: selected?.id, initial: true) { _, id in
                if id == nil, vui.viewId != nil { vui.open(nil, in: ws) }
                proxy.scrollTo(id ?? ui.section.rawValue)
            }
        }
        InitiativeFilterMenu()
        if !vui.filter.isEmpty || (vui.viewId == nil && (vui.grouping != .none || vui.ordering != .manual)) {
            Button { vui.draftName = ""; vui.naming = true } label: {
                Text("Save view").font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
            }
            .buttonStyle(.plain)
            .alert("Save initiative view", isPresented: $b.naming) {
                TextField("View name", text: $b.draftName)
                Button("Save") { vui.save(name: vui.draftName, in: ws) }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text(selected?.shared == false
                     ? "Only you can see this copy and its filters."
                     : "Keeps these filters and display options as a view, shared with the workspace.")
            }
        }
    }
}

/// Filters for initiatives: status, priority, owner, team and health.
struct InitiativeFilterMenu: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let vui = InitiativeViewUI.shared
        Menu {
            Menu("Status") { ForEach(InitiativeStatus.allCases, id: \.self) { s in item(.initiativeStatus, s.rawValue, s.title) } }
            Menu("Priority") { ForEach(Priority.menuOrder, id: \.self) { p in item(.priority, String(p.rawValue), p.title) } }
            Menu("Owner") {
                item(.owner, nil, "No owner")
                ForEach(ws.initiativeOwnerCandidates) { u in item(.owner, u.id, u.name) }
            }
            Menu("Team") { ForEach(ws.sortedTeams) { t in item(.team, t.id, t.name) } }
            Menu("Health") {
                item(.health, nil, "No update")
                ForEach(ProjectHealth.allCases, id: \.self) { h in item(.health, h.rawValue, h.title) }
            }
            // The customers of its projects (CUST-17), while customers are on.
            if ws.customersEnabled {
                Menu("Customers") {
                    item(.customer, nil, "No customer")
                    ForEach(ws.sortedCustomers) { c in item(.customer, c.id, c.name) }
                }
            }
            Divider()
            Picker("Grouping", selection: Binding(get: { vui.grouping }, set: { vui.grouping = $0 })) {
                ForEach(InitiativeGrouping.allCases.filter { $0 != .customer || ws.customersEnabled }, id: \.self) { Text($0.title).tag($0) }
            }
            Picker("Ordering", selection: Binding(get: { vui.ordering }, set: { vui.ordering = $0 })) {
                ForEach(ProjectOrdering.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            Toggle("Reverse order", isOn: Binding(get: { vui.reverse }, set: { vui.reverse = $0 })).disabled(vui.ordering == .manual)
            if !vui.filter.isEmpty {
                Divider()
                Button("Clear filters") { vui.filter = InitiativeFilter() }
            }
            if let id = vui.viewId, let v = ws.views[id], vui.displayChanged(in: ws) {
                Divider()
                Button("Save display to “\(v.name)”") { vui.saveDisplay(in: ws) }
            }
        } label: {
            RoundFace(glyph: "list-filter", on: !vui.filter.isEmpty)
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Filter and arrange initiatives")
    }

    private func item(_ field: InitiativeCondition.Field, _ value: String?, _ title: String) -> some View {
        let vui = InitiativeViewUI.shared
        return Button { vui.filter.toggle(field, value) } label: {
            if vui.filter.values(field).contains(value) { Label(title, systemImage: "checkmark") } else { Text(title) }
        }
    }
}

/// An initiative view's list: grouped and ordered by its display options.
struct InitiativeViewList: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let vui = InitiativeViewUI.shared
        let list = vui.listed(in: ws)
        if list.isEmpty && !vui.filter.isEmpty {
            PageEmpty(glyph: "list-filter", title: "No initiatives match your filters",
                      detail: "Clear the filters to see the other initiatives in this view.",
                      art: .filtered, actionTitle: "Clear filters") { vui.filter = InitiativeFilter() }
        } else if list.isEmpty, let id = vui.viewId, let view = ws.views[id] {
            PageEmpty(glyph: "target", title: "No initiatives match this view",
                      detail: "Initiatives will appear here when they match the filters in “\(view.name)”.",
                      art: .filtered, actionTitle: "Back to overview") { vui.open(nil, in: ws) }
        } else if list.isEmpty {
            PageEmpty(glyph: "target", title: "No initiatives yet",
                      detail: "Create an initiative from the overview to group projects under a goal.",
                      art: .initiatives, actionTitle: "Back to overview") { vui.open(nil, in: ws) }
        } else {
            ScrollView {
                LazyVStack(spacing: 0) {
                    InitiativeListHeader()
                    ForEach(ws.initiativeGroups(list, by: vui.grouping)) { g in
                        if vui.grouping != .none {
                            HStack(spacing: 8) {
                                Text(g.title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                                Text("\(g.initiatives.count)").font(.inter(12.5)).foregroundStyle(Color.cText3)
                                Spacer()
                            }
                            .padding(.horizontal, Tokens.pageEdge).frame(height: 34)
                            .background(Color.cGroupHeader)
                        }
                        ForEach(g.initiatives) { InitiativeListRow(initiative: $0) }
                    }
                }
            }
        }
    }
}
