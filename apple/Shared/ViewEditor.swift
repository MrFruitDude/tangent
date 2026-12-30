import SwiftUI
import TangentKit

// Making a saved view: a page of its own with the view's icon, name, description and place, a
// switch between issues and projects, and the results under it, which follow every filter and
// display option. Editing a saved view opens the same header over the view. What a draft holds
// and how it is saved: TangentKit `ViewEditor.swift`.

@MainActor @Observable
final class ViewEditorUI {
    static let shared = ViewEditorUI()

    /// The view being made. It survives opening an issue from the preview and coming back.
    var draft = ViewDraft()
    /// The saved view whose details are being edited, over its own page.
    var editing: ViewDraft?
    /// What the Views page lists.
    var listKind: SavedView.Kind = .issues
    var listQuery = ""

    func reset() {
        draft = ViewDraft()
        editing = nil
        listKind = .issues
        listQuery = ""
    }
}

extension AppModel {
    // MARK: Which view is on screen

    /// The saved view this page shows, when it lists projects.
    var openProjectView: SavedView? {
        guard case .view(let id) = destination, let v = workspace.views[id], v.kind == .projects else { return nil }
        return v
    }

    /// The page lists a view's projects, saved or being made, instead of issues.
    var showsProjectView: Bool {
        if case .newView = destination { return ViewEditorUI.shared.draft.kind == .projects }
        return openProjectView != nil
    }

    /// The editor's header is open: a new view, or this view's details.
    var viewEditorOpen: Bool {
        switch destination {
        case .newView: true
        case .view(let id): ViewEditorUI.shared.editing?.viewId == id && workspace.views[id] != nil
        default: false
        }
    }

    /// The last breadcrumb: a view being made goes by the name it will get.
    var crumbTitle: String {
        if case .newView = destination { return ViewEditorUI.shared.draft.savedName }
        return title
    }

    // MARK: Making a view

    /// Opens the editor. `filter` and `display` start it from the list on screen.
    func newView(team: String?, kind: SavedView.Kind = .issues, filter: ViewFilter? = nil, display: DisplayOptions? = nil) {
        let ui = ViewEditorUI.shared
        var d = workspace.newViewDraft(kind: kind, team: team)
        if let filter { d.issueFilter = filter }
        if let display { d.issueDisplay = display }
        ui.draft = d
        ui.editing = nil
        ui.listKind = kind
        DashboardsUI.shared.tab = .views
        projectUI.pageTeamId = nil
        go(.newView(team))
        loadProjectView()
    }

    /// The page can open without `newView`: a restored tab, or the way back. It needs a draft
    /// for its team.
    func prepareViewDraft(team: String?) {
        guard ViewEditorUI.shared.draft.pageTeamId != team else { return }
        ViewEditorUI.shared.draft = workspace.newViewDraft(team: team)
    }

    func createDraftView() {
        guard case .newView = destination else { return }
        let ui = ViewEditorUI.shared
        if ui.draft.kind == .projects { keepProjectDraft() }
        let id = workspace.createView(from: ui.draft)
        ui.listKind = ui.draft.kind
        ui.draft = workspace.newViewDraft(team: ui.draft.pageTeamId)
        leaveViewEditor(to: .view(id))
    }

    func cancelViewEditor() {
        let ui = ViewEditorUI.shared
        switch destination {
        case .newView(let team):
            ui.draft = workspace.newViewDraft(team: team)
            leaveViewEditor(to: .views(team))
        default:
            ui.editing = nil
            resetOpenView()
        }
    }

    /// The editor is not a place to come back to, so it is replaced in the history.
    private func leaveViewEditor(to d: Destination) {
        filterPanelOpen = false
        filterBuilderOpen = false
        displayPanelOpen = false
        destination = d
        selection = []
        focusedIssueId = nil
        boardUI.reset()
    }

    // MARK: Editing a view

    func editView(_ id: String) {
        guard let v = workspace.views[id] else { return }
        go(.view(id))
        guard destination == .view(id) else { return }
        ViewEditorUI.shared.editing = ViewDraft(editing: v)
    }

    func saveEditedView() {
        guard let d = ViewEditorUI.shared.editing else { return }
        workspace.saveDetails(d)
        ViewEditorUI.shared.editing = nil
        if openViewHasChanges { saveOpenView() }
    }

    // MARK: Changes to the open view, of either kind

    var openViewHasChanges: Bool { openProjectView.map(projectViewChanged) ?? viewHasChanges }

    func saveOpenView() {
        guard let v = openProjectView else { saveViewChanges(); return }
        workspace.saveProjectView(v.id, filter: projectUI.filter, display: projectUI.display(layout: projectLayout))
    }

    func resetOpenView() {
        guard openProjectView != nil else { discardViewChanges(); return }
        projectUI.pageTeamId = nil
        loadProjectView()
    }

    /// The open view with its unsaved changes, as a view of my own.
    func saveOpenViewAsNew() {
        guard case .view(let id) = destination, let v = workspace.views[id] else { return }
        let (filter, display) = (viewFilter, self.display)
        let (projects, projectDisplay) = (projectUI.filter, projectUI.display(layout: projectLayout))
        if v.kind == .projects { resetOpenView() } else { discardViewChanges() }
        newView(team: v.teamId, kind: v.kind, filter: v.kind == .issues ? filter : nil, display: v.kind == .issues ? display : nil)
        ViewEditorUI.shared.draft.place = .personal
        guard v.kind == .projects else { return }
        ViewEditorUI.shared.draft.projectFilter = projects
        ViewEditorUI.shared.draft.projectDisplay = projectDisplay
        projectUI.pageTeamId = nil
        loadProjectView()
    }

    // MARK: Project views

    /// Project lists share one state (`ProjectUIState`), which belongs to the page named here. A
    /// Projects page that opens later finds another name and starts over.
    private var projectViewKey: String? {
        guard showsProjectView else { return nil }
        if let v = openProjectView { return "view/\(v.id)" }
        return "view/new"
    }

    /// Puts the open view's filter and display into the project list, once per visit.
    func loadProjectView() {
        guard let key = projectViewKey, projectUI.pageTeamId != key else { return }
        let saved = openProjectView.map(savedProjectOptions) ?? (ViewEditorUI.shared.draft.projectFilter, ViewEditorUI.shared.draft.projectDisplay)
        projectUI.pageTeamId = key
        projectUI.viewTab = nil
        projectUI.selection = []
        projectUI.period = nil
        projectUI.showDeleted = false
        projectUI.filter = saved.0
        projectUI.apply(saved.1)
        projectLayout = saved.1.layout.flatMap(ProjectLayout.init(rawValue:)) ?? .list
    }

    /// The draft follows the preview, so it is still there after a visit to a project.
    func keepProjectDraft() {
        guard case .newView = destination, projectUI.pageTeamId == projectViewKey else { return }
        ViewEditorUI.shared.draft.projectFilter = projectUI.filter
        ViewEditorUI.shared.draft.projectDisplay = projectUI.display(layout: projectLayout)
    }

    func savedProjectOptions(_ v: SavedView) -> (ProjectFilter, ProjectViewDisplay) {
        (ViewJSON.decode(ProjectFilter.self, v.filtersJSON) ?? ProjectFilter(), ViewJSON.decode(ProjectViewDisplay.self, v.displayJSON) ?? ProjectViewDisplay())
    }

    private func projectViewChanged(_ v: SavedView) -> Bool {
        guard projectUI.pageTeamId == projectViewKey else { return false }
        return !projectListMatches(savedProjectOptions(v))
    }

    /// Compared the way the page reads them, so an option left out equals its default.
    func projectListMatches(_ saved: (ProjectFilter, ProjectViewDisplay)) -> Bool {
        projectUI.filter == saved.0
            && projectUI.display(layout: projectLayout) == ProjectUIState.normalized(saved.1)
    }
}

// MARK: - Header

/// The editor's card: icon, name, description and "Save to" over the page's own bar.
struct ViewEditorHeader<Bar: View>: View {
    @Environment(AppModel.self) private var app
    @ViewBuilder var bar: Bar
    @State private var pickingIcon = false
    @FocusState private var naming: Bool

    /// The new view, or the details of the one being edited.
    private var draft: Binding<ViewDraft> {
        let ui = ViewEditorUI.shared
        if case .newView = app.destination { return Binding(get: { ui.draft }, set: { ui.draft = $0 }) }
        return Binding(get: { ui.editing ?? ViewDraft() }, set: { if ui.editing != nil { ui.editing = $0 } })
    }

    var body: some View {
        let d = draft.wrappedValue
        VStack(spacing: 0) {
            HStack(alignment: .top, spacing: 8) {
                Button { pickingIcon = true } label: {
                    ViewIcon(icon: d.icon, color: d.color, size: 16)
                        .frame(width: 28, height: 28)
                        .background(Color.cSelected, in: RoundedRectangle(cornerRadius: 6))
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain).help("Change icon").accessibilityLabel("View icon")
                .panelPopover(isPresented: $pickingIcon) {
                    IconPicker(icon: d.icon, color: d.color ?? ViewIcon.plain) { draft.wrappedValue.icon = $0 } setColor: { draft.wrappedValue.color = $0 }
                }
                VStack(alignment: .leading, spacing: 2) {
                    TextField(d.placeholder, text: draft.name)
                        .textFieldStyle(.plain).font(.inter(15, .medium)).foregroundStyle(Color.cText)
                        .focused($naming).frame(height: 28)
                        .accessibilityLabel("View name")
                    TextField("Description (optional)", text: draft.description, axis: .vertical)
                        .textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText2).lineLimit(1...3)
                        .accessibilityLabel("Description")
                }
                Spacer(minLength: 12)
                if mayMove {
                    Text("Save to").font(.inter(13)).foregroundStyle(Color.cText3).frame(height: 28)
                    ViewPlaceMenu(place: draft.place)
                }
                BarButton(title: "Cancel") { app.cancelViewEditor() }
                    .pointTarget("automation|view-editor|cancel")
                BarButton(title: d.viewId == nil ? "Create view" : "Save", prominent: true) {
                    if d.viewId == nil { app.createDraftView() } else { app.saveEditedView() }
                }
                .keyboardShortcut(.return, modifiers: .command)
                .help(d.viewId == nil ? "Create view (⌘↩)" : "Save (⌘↩)")
                .pointTarget("automation|view-editor|save")
            }
            .padding(.leading, 14).padding(.trailing, 10).padding(.top, 10).padding(.bottom, 8)
            bar
        }
        .background(Color.cPanelRaised)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        .onAppear { naming = !AppModel.automated }
    }

    private var mayMove: Bool {
        guard let id = draft.wrappedValue.viewId else { return true }
        return app.workspace.views[id].map(app.workspace.mayMoveView) ?? false
    }
}

/// "Save to": only me, a team, or the workspace.
struct ViewPlaceMenu: View {
    @Environment(AppModel.self) private var app
    @Binding var place: ViewDraft.Place

    var body: some View {
        let ws = app.workspace
        Menu {
            Picker("Save to", selection: $place) {
                Label("Personal", systemImage: "lock").tag(ViewDraft.Place.personal)
                // A guest works in single teams and could not open a workspace view again.
                if ws.me?.isGuest != true { Label("Workspace", systemImage: "globe").tag(ViewDraft.Place.workspace) }
            }
            .pickerStyle(.inline).labelsHidden()
            if !teams.isEmpty {
                Divider()
                Picker("Teams", selection: $place) {
                    ForEach(teams) { Text($0.name).tag(ViewDraft.Place.team($0.id)) }
                }
                .pickerStyle(.inline).labelsHidden()
            }
        } label: {
            HStack(spacing: 6) {
                switch place {
                case .personal: Image(systemName: "lock").font(.system(size: 11, weight: .medium))
                case .workspace: Image(systemName: "globe").font(.system(size: 11, weight: .medium))
                case .team(let id): if let t = ws.teams[id] { TeamIcon(team: t, size: 14) }
                }
                Text(title).font(.inter(13, .medium)).lineLimit(1)
                Glyph(name: "chevron-down", size: 11).foregroundStyle(Color.cText3)
            }
            .foregroundStyle(Color.cText)
            .padding(.horizontal, 8).frame(height: 28)
            .contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Who sees this view")
        .accessibilityLabel("Save to \(title)")
    }

    /// The team it is in stays offered, even when I could not pick it again.
    private var teams: [Team] {
        let ws = app.workspace
        guard case .team(let id) = place, let current = ws.teams[id], !ws.viewTeams.contains(where: { $0.id == id }) else { return ws.viewTeams }
        return [current] + ws.viewTeams
    }

    private var title: String {
        switch place {
        case .personal: "Personal"
        case .workspace: "Workspace"
        case .team(let id): app.workspace.teams[id]?.name ?? "Team"
        }
    }
}

/// Issues or Projects: what a new view lists. A saved view keeps its kind.
struct ViewKindPills: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = ViewEditorUI.shared
        ForEach([SavedView.Kind.issues, .projects], id: \.self) { k in
            TabPill(title: k == .issues ? "Issues" : "Projects", on: ui.draft.kind == k) {
                guard ui.draft.kind != k else { return }
                app.keepProjectDraft()
                app.filterPanelOpen = false
                app.displayPanelOpen = false
                app.selection = []
                ui.draft.kind = k
                app.loadProjectView()
            }
            .pointTarget("automation|view-kind|\(k.rawValue)")
        }
    }
}

/// A view's icon in its color: one of the app's own, or the stack every view starts with.
struct ViewIcon: View {
    static let plain = "#8A8F98"
    let icon: String?
    let color: String?
    var size: CGFloat = 15

    var body: some View {
        // Imported views can carry another app's icon names.
        Glyph(name: icon.flatMap { TeamIcon.icons.contains($0) ? $0 : nil } ?? "layers", size: size)
            .foregroundStyle(Color(hexString: color ?? Self.plain))
    }
}

// MARK: - A project view's page

/// The projects of a saved view, or of one being made, in the view's layout.
struct ProjectViewPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = app.projectUI
        let view = app.openProjectView
        let team = view.map(\.teamId) ?? ViewEditorUI.shared.draft.scopeTeamId
        let list = ui.arranged(ui.filtered(team.map { ws.projects(team: $0) } ?? ws.sortedProjects, in: ws), in: ws)
        VStack(spacing: 0) {
            if app.viewEditorOpen { ViewEditorHeader { bar(view) } } else { bar(view) }
            if !ui.filter.isEmpty { ProjectFilterSummary(filter: ui.filter, editable: true) }
            if !list.isEmpty {
                ProjectResults(projects: list)
            } else if !ui.filter.isEmpty {
                PageEmpty(glyph: "list-filter", title: "No projects match these filters",
                          detail: "Nothing matches every filter. Clear them to see all projects again.",
                          art: .filtered, actionTitle: "Clear filters") { ui.filter = ProjectFilter() }
            } else {
                PageEmpty(glyph: "box", title: "No projects yet", detail: "Projects show up here as soon as there are some.", art: .projects)
            }
        }
        .onAppear { app.loadProjectView() }
        .onChange(of: app.destination) { app.loadProjectView() }
        // Someone else saved the view: show it, unless I am in the middle of changing it.
        .onChange(of: view.map { [$0.filtersJSON, $0.displayJSON] }) { old, _ in
            guard let old, let view, old.count == 2 else { return }
            let before = (ViewJSON.decode(ProjectFilter.self, old[0]) ?? ProjectFilter(), ViewJSON.decode(ProjectViewDisplay.self, old[1]) ?? ProjectViewDisplay())
            if view.id == app.openProjectView?.id, app.projectListMatches(before) { app.resetOpenView() }
        }
        .onChange(of: ui.filter) { app.keepProjectDraft() }
        .onChange(of: ui.display(layout: app.projectLayout)) { app.keepProjectDraft() }
        // F opens the issue filter elsewhere; here it would wait and open on the next list.
        .onChange(of: app.filterPanelOpen) { _, open in if open { app.filterPanelOpen = false } }
    }

    private func bar(_ view: SavedView?) -> some View {
        @Bindable var app = app
        return HStack(spacing: 6) {
            if view == nil { ViewKindPills() }
            Spacer(minLength: 8)
            if let view { SavedViewControls(viewId: view.id) }
            ProjectFilterMenu()
            Button { app.displayPanelOpen.toggle() } label: {
                RoundFace(glyph: "sliders-horizontal", on: app.projectUI.display(layout: app.projectLayout) != ProjectUIState.normalized(ProjectViewDisplay()))
            }
            .buttonStyle(.plain).help("Display options (⇧V)").accessibilityLabel("Display options")
            .panelPopover(isPresented: $app.displayPanelOpen) { ProjectDisplayPanel().environment(app) }
        }
        .padding(.leading, Tokens.panelInset).padding(.trailing, 8)
        .frame(height: Tokens.headerHeight)
        .overlay(alignment: .bottom) { if !app.viewEditorOpen { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) } }
    }
}
