import SwiftUI
import TangentKit

// Initiatives: the workspace overview (active, planned and completed lists with a health column),
// creating one, and an initiative's page with its properties, projects and updates. Shared by the
// Mac and iOS apps; the rules are in server/src/initiatives.rs and Workspace+Initiatives.swift.

/// Initiative page state that is not synced: the workspace switch as last read from the server,
/// the overview's list, the page's tab, and the create sheet.
@MainActor @Observable
final class InitiativeUI {
    static let shared = InitiativeUI()

    var settings = InitiativeSettings()
    var loaded = false
    var section: InitiativeSection = .active
    var tab: InitiativeTab = .overview
    var creating = false
    /// The parent a new initiative starts with (the create sheet's parent picker can change it).
    var createParentId: String?
    /// The initiative whose latest update the health column shows in a popover.
    var healthPeekId: String?
    /// An update to scroll to and outline on the Updates tab.
    var focusedUpdateId: String?
    var lastError: String?
    /// Initiatives picked with ⌘-click in the list (exports take these; IMP-03).
    var selection: Set<String> = []

    /// The sidebar offers Initiatives while the workspace has them on (never to guests).
    static func showsInSidebar(_ ws: Workspace) -> Bool {
        ws.me?.isGuest != true && shared.settings.enabled
    }

    func refresh(_ app: AppModel) async {
        guard app.workspace.meId != nil else { return }
        if let s = try? await app.sync.initiativeSettings() { settings = s; loaded = true; app.workspace.initiativesEnabled = s.enabled }
    }

    /// Admins turn initiatives on or off, or let everyone post updates.
    func save(_ s: InitiativeSettings, _ app: AppModel) async {
        do { settings = try await app.sync.setInitiativeSettings(s); lastError = nil; app.workspace.initiativesEnabled = settings.enabled } catch { lastError = "\(error)" }
    }
}

enum InitiativeTab: String, CaseIterable, Hashable {
    case overview, updates
    var title: String { rawValue.capitalized }
}

extension InitiativeStatus {
    var color: Color {
        switch self {
        case .proposed: Color(hexString: "#8A8F98")
        case .planned: Color(hexString: "#A1A7B3")
        case .active: Color(hexString: "#F2C94C")
        case .done: Color(hexString: "#6E79D6")
        case .canceled: Color(hexString: "#8A8F98")
        }
    }
}

extension ProjectHealthState {
    /// An initiative's health: its latest update's (no staleness flag).
    init(initiative i: Initiative) {
        health = i.health
        staleness = nil
    }
}

/// The status ring: dashed for proposed, empty for planned, half full while active, a check when
/// completed, a cross when canceled.
struct InitiativeStatusIcon: View {
    let status: InitiativeStatus
    var size: CGFloat = 14

    var body: some View {
        let c = status.color
        ZStack {
            switch status {
            case .proposed: Circle().strokeBorder(c, style: StrokeStyle(lineWidth: 1.5, dash: [2, 2]))
            case .planned: Circle().strokeBorder(c, lineWidth: 1.5)
            case .active: Circle().strokeBorder(c, lineWidth: 1.5); Circle().trim(from: 0, to: 0.5).fill(c).padding(3).rotationEffect(.degrees(-90))
            case .done: Circle().fill(c); Image(systemName: "checkmark").font(.system(size: size * 0.5, weight: .bold)).foregroundStyle(.white)
            case .canceled: Circle().fill(c); Image(systemName: "xmark").font(.system(size: size * 0.45, weight: .bold)).foregroundStyle(.white)
            }
        }
        .frame(width: size, height: size)
        .accessibilityLabel(status.title)
    }
}

struct InitiativeStatusMenu: View {
    let status: InitiativeStatus
    let onPick: (InitiativeStatus) -> Void

    var body: some View {
        Menu {
            ForEach(InitiativeStatus.allCases, id: \.self) { s in
                Button { onPick(s) } label: { if s == status { Label(s.title, systemImage: "checkmark") } else { Text(s.title) } }
            }
        } label: {
            Chip { InitiativeStatusIcon(status: status, size: 13); Text(status.title) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Initiative status")
    }
}

/// The owner: one member, accountable, and the one reminded to post updates.
struct InitiativeOwnerMenu: View {
    @Environment(AppModel.self) private var app
    let userId: String?
    let onPick: (String?) -> Void

    var body: some View {
        let ws = app.workspace
        let user = userId.flatMap { ws.users[$0] }
        Menu {
            Button("No owner") { onPick(nil) }
            Divider()
            ForEach(ws.initiativeOwnerCandidates) { u in
                Button { onPick(u.id) } label: { if u.id == userId { Label(u.name, systemImage: "checkmark") } else { Text(u.name) } }
            }
        } label: {
            Chip { Avatar(user: user, size: 16); Text(user?.name ?? "No owner") }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Owner")
    }
}

struct InitiativeTeamMenu: View {
    @Environment(AppModel.self) private var app
    let teamId: String?
    let onPick: (String?) -> Void

    var body: some View {
        let ws = app.workspace
        Menu {
            Button("No lead team") { onPick(nil) }
            Divider()
            ForEach(ws.sortedTeams) { t in
                Button { onPick(t.id) } label: { if t.id == teamId { Label(t.name, systemImage: "checkmark") } else { Text(t.name) } }
            }
        } label: {
            Chip { Glyph(name: "users", size: 13); Text(teamId.flatMap { ws.teams[$0]?.name } ?? "Lead team") }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Lead team")
    }
}

struct InitiativeParentMenu: View {
    @Environment(AppModel.self) private var app
    /// The initiative being edited (nil while creating one).
    let initiativeId: String?
    let parentId: String?
    let onPick: (String?) -> Void

    var body: some View {
        let ws = app.workspace
        Menu {
            Button("No parent") { onPick(nil) }
            Divider()
            ForEach(ws.parentCandidates(forInitiative: initiativeId)) { i in
                Button { onPick(i.id) } label: { if i.id == parentId { Label(i.name, systemImage: "checkmark") } else { Text(i.name) } }
            }
        } label: {
            Chip { Glyph(name: "target", size: 13); Text(parentId.flatMap { ws.initiatives[$0]?.name }.map { "Parent: \($0)" } ?? "Parent initiative").foregroundStyle(parentId == nil ? Color.cText3 : Color.cText) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Parent initiative")
    }
}

/// A tab pill (Overview / Updates, Active / Planned / Completed).
struct InitiativePill: View {
    let label: String
    let on: Bool
    var personal = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 4) {
                if personal { Image(systemName: "lock.fill").font(.system(size: 10)).accessibilityHidden(true) }
                Text(label).font(.inter(13))
            }
                .foregroundStyle(on ? Color.cText : Color.cText2)
                .padding(.horizontal, 10).frame(height: 28)
                .background(on ? Color.cSidebarSelected : Color.cPanelRaised, in: Capsule())
                .overlay(Capsule().strokeBorder(on ? Color.clear : Color.cBorder, lineWidth: 1))
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(personal ? label + ", Only you" : label)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

// MARK: Overview page

/// A guest who lands on an initiatives page (the page they were on last, a link) goes to My
/// issues instead; the page never shows its actions meanwhile (`InitiativeAccess`).
struct InitiativesGuestGuard: ViewModifier {
    @Environment(AppModel.self) private var app

    func body(content: Content) -> some View {
        let ws = app.workspace
        Group {
            if InitiativeAccess.opens(me: ws.me) { content } else { Color.clear }
        }
        .task(id: ws.me?.role) {
            if !InitiativeAccess.opens(me: ws.me) { app.leaveInitiativesAsGuest() }
        }
    }
}

extension AppModel {
    /// Replaces the shown page with My issues, without a history entry to come back to.
    func leaveInitiativesAsGuest() {
        switch destination {
        case .initiatives, .initiative: break
        default: return
        }
        apply(Location(destination: .myIssues, openIssueId: nil, scope: .all, myTab: .assigned))
    }
}

/// Reserve room for a readable name before adding secondary columns.
/// Both the tree and saved lists use the width of the content pane.
private struct InitiativeColumns: Equatable, Sendable {
    let identifier, owner, status, target, projects: Bool

    init(width: CGFloat) {
        identifier = width >= 410
        owner = width >= 520
        status = width >= 630
        target = width >= 720
        projects = width >= 830
    }
}

private extension EnvironmentValues {
    @Entry var initiativeColumns = InitiativeColumns(width: 830)
}

struct InitiativesPage: View {
    @Environment(AppModel.self) private var app

    @State private var columns = InitiativeColumns(width: 830)

    var body: some View {
        let ws = app.workspace
        let ui = InitiativeUI.shared
        @Bindable var bui = ui
        let list = ws.initiatives(in: ui.section)
        VStack(spacing: 0) {
            PageBar(tabs: true) {
                InitiativeViewPills()
            } trailing: {
                if app.workspace.me?.isAdmin == true { InitiativeSettingsMenu() }
                if InitiativeAccess.showsActions(me: ws.me, enabled: ui.settings.enabled, loaded: ui.loaded) {
                    BarButton(title: "New initiative", glyph: "plus") { ui.createParentId = nil; ui.creating = true }
                }
            }
            if ui.loaded, !ui.settings.enabled {
                PageEmpty(glyph: "target", title: "Initiatives are off",
                          detail: (ws.me?.isAdmin == true
                              ? "Initiatives group projects under company goals for long-range planning. Turn them on for the workspace."
                              : "Initiatives group projects under company goals. An admin can turn them on.")
                              + (ws.initiatives.isEmpty ? "" : " The \(ws.initiatives.count) that exist are kept."),
                          art: .initiatives, actionTitle: ws.me?.isAdmin == true ? "Turn on initiatives" : nil) {
                    Task { await ui.save(InitiativeSettings(enabled: true, updatesByAnyone: ui.settings.updatesByAnyone), app) }
                }
            } else if InitiativeViewUI.shared.isArranging {
                InitiativeViewList()
            } else if list.isEmpty && InitiativeTreeUI.shared.teamFilter == nil {
                PageEmpty(glyph: "target", title: "No \(ui.section.title.lowercased()) initiatives",
                          detail: "Initiatives bundle projects under a goal, with an owner, a target date and their own updates.",
                          art: .initiatives, actionTitle: InitiativeAccess.showsActions(me: ws.me, enabled: ui.settings.enabled, loaded: true) ? "New initiative" : nil) { ui.creating = true }
            } else {
                // Nested: sub-initiatives under their parents (InitiativeTreeViews.swift).
                InitiativeTreeList(section: ui.section)
            }
        }
        .environment(\.initiativeColumns, columns)
        .onGeometryChange(for: InitiativeColumns.self) { InitiativeColumns(width: $0.size.width) } action: { columns = $0 }
        .task { await ui.refresh(app) }
        .sheet(isPresented: $bui.creating) { NewInitiativeSheet(parentId: ui.createParentId) { ui.creating = false }.environment(app) }
    }
}

/// Admins: turn initiatives on or off, and choose who posts updates.
struct InitiativeSettingsMenu: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = InitiativeUI.shared
        let s = ui.settings
        Menu {
            Button { Task { await ui.save(InitiativeSettings(enabled: !s.enabled, updatesByAnyone: s.updatesByAnyone), app) } } label: {
                if s.enabled { Label("Initiatives on", systemImage: "checkmark") } else { Text("Turn on initiatives") }
            }
            Button { Task { await ui.save(InitiativeSettings(enabled: s.enabled, updatesByAnyone: !s.updatesByAnyone), app) } } label: {
                if s.updatesByAnyone { Label("Anyone can post updates", systemImage: "checkmark") } else { Text("Anyone can post updates") }
            }
        } label: {
            RoundFaceGlyph(glyph: "settings")
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Initiative settings")
    }
}

/// A round icon button face for page bars: the view bar's 28 pt circle (`RoundFace`), so the
/// Initiatives, Customers and Pulse bars match the filter and display circles beside them
/// instead of pairing a circle with a rounded square.
struct RoundFaceGlyph: View {
    let glyph: String
    var body: some View { RoundFace(glyph: glyph) }
}

struct InitiativeListHeader: View {
    @Environment(\.initiativeColumns) private var columns
    /// The rows' fold gutter (the nested overview's disclosure column), so "Name" starts over
    /// the rows' first glyph instead of over the empty gutter (round 3).
    var gutter: CGFloat = 0
    var body: some View {
        HStack(spacing: 12) {
            Text("Name").padding(.leading, gutter).frame(maxWidth: .infinity, alignment: .leading)
            Text("Health").frame(width: 92, alignment: .leading)
            if columns.projects { Text("Projects").frame(width: 92, alignment: .leading) }
            if columns.owner { Text("Owner").frame(width: 130, alignment: .leading) }
            if columns.target { Text("Target").frame(width: 80, alignment: .leading) }
            if columns.status { Text("Status").frame(width: 104, alignment: .leading) }
        }
        .font(.inter(12)).foregroundStyle(Color.cText3)
        .padding(.horizontal, PageRow<EmptyView>.contentLeading).frame(height: 32)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

/// One initiative in the overview: priority, status, name and identifier, the latest update's
/// health (click to read it), its projects by health, owner, target date and status.
struct InitiativeListRow: View {
    @Environment(\.initiativeColumns) private var columns
    @Environment(AppModel.self) private var app
    let initiative: Initiative
    /// Nesting in the overview's tree (InitiativeTreeViews.swift): the indent, the fold chevron,
    /// and the projects counted through sub-initiatives.
    var indent: CGFloat = 0
    var disclosure: AnyView? = nil
    var projectCount: Int? = nil
    var health: [ProjectHealth?: Int]? = nil

    var body: some View {
        let i = initiative
        let ws = app.workspace
        let ui = InitiativeUI.shared
        let selected = ui.selection.contains(i.id)
        PageRow(selected: selected, height: Tokens.rowHeight, action: { open(i) }) {
            HStack(spacing: 10) {
                if let disclosure { disclosure.padding(.leading, indent) }
                PriorityIcon(priority: i.priority, size: 14)
                InitiativeStatusIcon(status: i.status, size: 14)
                Text(i.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1).help(i.name)
                if columns.identifier, let ident = i.identifier { Text(ident).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1) }
                if !i.labelIds.isEmpty { InitiativeLabelDots(ids: i.labelIds) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            InitiativeHealthCell(initiative: i).frame(width: 92, alignment: .leading)
            if columns.projects {
                Group {
                    if let projectCount, let health { InitiativeRollupTally(count: projectCount, health: health) }
                    else { ProjectHealthTally(initiativeId: i.id) }
                }
                .frame(width: 92, alignment: .leading)
            }
            if columns.owner {
                HStack(spacing: 6) {
                    Avatar(user: i.ownerId.flatMap { ws.users[$0] }, size: 16)
                    Text(i.ownerId.flatMap { ws.users[$0]?.name } ?? "No owner").font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
                }
                .frame(width: 130, alignment: .leading)
            }
            if columns.target {
                Text(FuzzyDateChip.text(i.targetDate, i.targetResolution) ?? "—")
                    .font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1).frame(width: 80, alignment: .leading)
            }
            if columns.status {
                HStack(spacing: 6) {
                    InitiativeStatusIcon(status: i.status, size: 13)
                    Text(i.status.title).font(.inter(12.5)).foregroundStyle(Color.cText2)
                }
                .frame(width: 104, alignment: .leading)
            }
        }
        .contextMenu {
            Menu("Status") { ForEach(InitiativeStatus.allCases, id: \.self) { s in Button(s.title) { ws.setInitiativeStatus(i.id, s) } } }
            Menu("Priority") { ForEach(Priority.menuOrder, id: \.self) { p in Button(p.title) { ws.setInitiativePriority(i.id, p) } } }
            Button(selected ? "Deselect" : "Select") { ui.selection.formSymmetricDifference([i.id]) }
            if ws.me?.isGuest != true {
                // The selection when this row is in it, else this initiative alone.
                let picked = selected ? ExportUI.shared.initiativesToExport(app) : [i]
                Button(picked.count > 1 ? "Export \(picked.count) initiatives as CSV…" : "Export initiative as CSV…") { ExportUI.shared.exportInitiatives(picked, app) }
            }
            Divider()
            InitiativeArchiveActions(initiative: i)
        }
    }

    /// A click opens the initiative; ⌘- or ⇧-click adds it to the selection (or takes it out),
    /// and while some are selected a click does too.
    private func open(_ i: Initiative) {
        let ui = InitiativeUI.shared
        #if os(macOS)
        if !NSEvent.modifierFlags.intersection([.command, .shift]).isEmpty { ui.selection.formSymmetricDifference([i.id]); return }
        #endif
        if !ui.selection.isEmpty { ui.selection.formSymmetricDifference([i.id]); return }
        app.go(.initiative(i.id))
    }
}

/// The health column: the latest update's health; a click shows that update.
struct InitiativeHealthCell: View {
    @Environment(AppModel.self) private var app
    let initiative: Initiative

    var body: some View {
        let ui = InitiativeUI.shared
        let state = ProjectHealthState(initiative: initiative)
        Button { ui.healthPeekId = initiative.id } label: {
            HStack(spacing: 6) {
                HealthIcon(state: state)
                Text(state.short).font(.inter(12.5)).foregroundStyle(state.health == nil ? Color.cText3 : Color.cText2).lineLimit(1)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(initiative.health == nil)
        .help(initiative.health == nil ? "No updates yet" : "Read the latest update")
        .panelPopover(isPresented: Binding(get: { ui.healthPeekId == initiative.id }, set: { if !$0, ui.healthPeekId == initiative.id { ui.healthPeekId = nil } })) {
            LatestInitiativeUpdatePeek(initiativeId: initiative.id).environment(app)
        }
    }
}

/// The latest update of an initiative, read from the health column.
struct LatestInitiativeUpdatePeek: View {
    @Environment(AppModel.self) private var app
    let initiativeId: String

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 10) {
            if let u = ws.latestInitiativeUpdate(initiativeId) {
                HStack(spacing: 8) {
                    if let i = ws.initiatives[initiativeId] { HealthIcon(state: ProjectHealthState(initiative: i), size: 14) }
                    Text(u.health.title).font(.inter(13, .semibold)).foregroundStyle(u.health.color)
                    Spacer()
                    AuthorAvatar(userId: u.userId, agentId: u.agentId, size: 16)
                    AuthorName(userId: u.userId, agentId: u.agentId, size: 12.5, color: .cText2)
                    Text(DateText.relative(u.createdAt)).font(.inter(12)).foregroundStyle(Color.cText3)
                }
                MarkdownEditor(text: .constant(u.body), placeholder: "", size: 13.5, editable: false)
                    .frame(minHeight: 40, maxHeight: 220)
                Button("Open updates") {
                    InitiativeUI.shared.healthPeekId = nil
                    InitiativeUI.shared.focusedUpdateId = u.id
                    InitiativeUI.shared.tab = .updates
                    app.go(.initiative(initiativeId))
                }
                .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
            } else {
                Text("No updates yet").font(.inter(13)).foregroundStyle(Color.cText3)
            }
        }
        .padding(14)
        .frame(width: 360, alignment: .leading)
    }
}

/// An initiative's active projects as colored counts by their latest health.
struct ProjectHealthTally: View {
    @Environment(AppModel.self) private var app
    let initiativeId: String

    var body: some View {
        let ws = app.workspace
        let all = ws.projects(inInitiative: initiativeId)
        let counts = ws.projectHealthCounts(inInitiative: initiativeId)
        HStack(spacing: 6) {
            Glyph(name: "box", size: 13).foregroundStyle(Color.cText3)
            Text("\(all.count)").font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit()
            ForEach(ProjectHealth.allCases, id: \.self) { h in
                if let n = counts[h], n > 0 {
                    HStack(spacing: 2) {
                        Circle().fill(h.color).frame(width: 6, height: 6)
                        Text("\(n)").font(.inter(11.5)).foregroundStyle(Color.cText3).monospacedDigit()
                    }
                }
            }
        }
        .help(all.map(\.name).joined(separator: ", "))
    }
}

// MARK: Create

struct NewInitiativeSheet: View {
    @Environment(AppModel.self) private var app
    @State var parentId: String?
    let done: () -> Void
    @State private var name = ""
    @State private var summary = ""
    @State private var status: InitiativeStatus = .planned
    @State private var priority: Priority = .none
    /// Left out (`.none`): me. "No owner" sets `.some(nil)`.
    @State private var ownerId: String?? = .none
    @State private var leadTeamId: String?
    @State private var targetDate: String?
    @State private var targetResolution: DateResolution = .day

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Glyph(name: "target", size: 13).foregroundStyle(Color.cText3)
                Text("New initiative").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                Spacer()
                Button(action: done) { Image(systemName: "xmark").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText3) }
                    .buttonStyle(.plain).keyboardShortcut(.cancelAction)
            }
            TextField("Initiative name", text: $name)
                .textFieldStyle(.plain).font(.inter(19, .semibold)).foregroundStyle(Color.cText)
                .padding(.top, 16)
                .onSubmit(create)
            MarkdownEditor(text: $summary, placeholder: "What is this initiative for, and how will you know it worked?", size: 14, onSubmit: create, name: "initiative-description")
                .frame(minHeight: 50, maxHeight: 200, alignment: .top)
                .padding(.top, 10)
            FlowLayout(spacing: 6) {
                InitiativeStatusMenu(status: status) { status = $0 }
                ProjectPriorityMenu(priority: priority) { priority = $0 }
                InitiativeOwnerMenu(userId: ownerId ?? app.workspace.meId) { ownerId = .some($0) }
                InitiativeTeamMenu(teamId: leadTeamId) { leadTeamId = $0 }
                FuzzyDateChip(placeholder: "Target date", day: targetDate, resolution: targetResolution) { d, r in
                    targetDate = d.map { FuzzyDate.snap($0, r, end: true) }; targetResolution = r
                }
                InitiativeParentMenu(initiativeId: nil, parentId: parentId) { parentId = $0 }
            }
            .padding(.top, 18)
            HStack {
                Spacer()
                BarButton(title: "Create initiative", prominent: true, action: create)
                    .keyboardShortcut(.return, modifiers: .command)
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
                    .opacity(name.trimmingCharacters(in: .whitespaces).isEmpty ? 0.55 : 1)
            }
            .padding(.top, 18)
        }
        .padding(18)
        .frame(minWidth: 560)
        .background(Color.cPanelRaised)
        .onAppear { NewInitiativeSheet.current = Binder(set: { n, s, p in name = n; summary = s; parentId = p }, setOwner: { ownerId = .some($0) }, submit: create) }
        .onDisappear { NewInitiativeSheet.current = nil }
    }

    /// Lets automation type into the open sheet and press Create (the same `create`).
    struct Binder {
        let set: (String, String, String?) -> Void
        /// What the owner chip's menu does (nil: "No owner").
        let setOwner: (String?) -> Void
        let submit: () -> Void
    }
    @MainActor static var current: Binder?

    private func create() {
        let n = name.trimmingCharacters(in: .whitespaces)
        guard !n.isEmpty else { return }
        guard let id = app.workspace.createInitiative(name: n, description: summary, status: status, priority: priority, ownerId: ownerId,
                                                     leadTeamId: leadTeamId, targetDate: targetDate, targetResolution: targetResolution,
                                                     parentId: parentId) else { return }
        done()
        InitiativeUI.shared.tab = .overview
        app.go(.initiative(id))
    }
}

// MARK: Initiative page

private struct InitiativeArchiveActions: View {
    @Environment(AppModel.self) private var app
    let initiative: Initiative

    var body: some View {
        Button("Archive initiative") { move(delete: false) }
        Button("Delete initiative", role: .destructive) { move(delete: true) }
    }

    private func move(delete: Bool) {
        if delete { app.workspace.deleteInitiative(initiative.id) }
        else { app.workspace.archiveInitiative(initiative.id) }
        InitiativeUI.shared.selection.remove(initiative.id)
        if app.destination == .initiative(initiative.id) { app.go(.initiatives) }
        LifecycleUI.shared.show(delete ? "Moved to Recently deleted for 30 days" : "Initiative archived")
    }
}

struct InitiativePage: View {
    @Environment(AppModel.self) private var app
    let initiativeId: String
    var compact = false

    var body: some View {
        let ws = app.workspace
        let ui = InitiativeUI.shared
        if let i = ws.initiatives[initiativeId] {
            VStack(spacing: 0) {
                HStack(spacing: 5) {
                    ForEach(InitiativeTab.allCases, id: \.self) { t in
                        InitiativePill(label: t == .updates ? "Updates \(ws.initiativeUpdates(for: i.id).count)" : t.title, on: ui.tab == t) { ui.tab = t }
                    }
                    Spacer()
                    if let ident = i.identifier { Text(ident).font(.inter(12.5, .medium)).foregroundStyle(Color.cText3).textSelection(.enabled) }
                    if ws.me?.isGuest != true {
                        // Export this initiative, or its projects, as CSV (IMP-03).
                        Menu {
                            Button("Export initiative as CSV…") { ExportUI.shared.exportInitiatives([i], app) }
                            Button("Export projects as CSV…") { ExportUI.shared.exportInitiativeProjects(i.id, app) }
                                .disabled(ws.projects(inInitiative: i.id).isEmpty)
                            Divider()
                            InitiativeNestingMenuItems(initiative: i)
                            Divider()
                            InitiativeArchiveActions(initiative: i)
                        } label: {
                            Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3).frame(width: 24, height: 24).contentShape(Rectangle())
                        }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                        .help("Initiative actions")
                    }
                    if !compact, ui.tab == .overview { ProjectSidebarToggle() }
                }
                .padding(.leading, compact ? 16 : Tokens.panelInset).padding(.trailing, 12)
                .frame(height: Tokens.headerHeight)
                .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                switch ui.tab {
                case .overview:
                    HStack(spacing: 0) {
                        InitiativeOverview(initiative: i, compact: compact)
                        if !compact, ProjectPageUI.shared.sidebar { InitiativeDetailsSidebar(initiativeId: i.id) }
                    }
                case .updates: InitiativeUpdatesView(initiative: i, compact: compact)
                }
            }
            .task { await ui.refresh(app) }
        } else if let i = ws.inactiveInitiatives[initiativeId] {
            VStack(spacing: 12) {
                Glyph(name: "archive", size: 24).foregroundStyle(Color.cText3)
                Text(i.name).font(.inter(15, .medium)).foregroundStyle(Color.cText)
                Text(i.deletedAt == nil ? "This initiative is archived." : "This initiative is in Recently deleted.")
                    .font(.inter(13)).foregroundStyle(Color.cText2)
                if ws.daysUntilPurge(i) > 0 {
                    BarButton(title: "Restore", prominent: true) { ws.restoreInitiative(i.id) }
                }
            }.frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            PageEmpty(glyph: "target", title: "This initiative was deleted", detail: "Someone removed it, or it never synced.")
        }
    }
}

struct InitiativeOverview: View {
    @Environment(AppModel.self) private var app
    let initiative: Initiative
    var compact = false
    @State private var description = ""
    @State private var editingDescription = false

    var body: some View {
        let ws = app.workspace
        let i = initiative
        ScrollViewReader { proxy in
        ScrollView {
            PlaceColumn(compact: compact) {
                ReminderBanner(target: .initiative(i.id))  // INBOX-10
                HStack(spacing: 10) {
                    Glyph(name: "target", size: 20).foregroundStyle(i.status.color)
                        .frame(width: 30, height: 30)
                        .background(i.status.color.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
                    // Every parent (an initiative may sit under several).
                    ForEach(ws.parentIds(of: i.id).compactMap { ws.initiatives[$0] }) { parent in
                        Button { app.go(.initiative(parent.id)) } label: {
                            Text("in \(parent.name)").font(.inter(12.5)).foregroundStyle(Color.cText3)
                        }.buttonStyle(.plain)
                    }
                }
                PlaceTitle(place: .initiative(i.id), name: i.name, summary: i.summary) { ws.updateInitiative(i.id, ["name": .string($0)]) }
                    .id(i.id)
                    .padding(.top, 14)
                FlowLayout(spacing: 6) {
                    InitiativeStatusMenu(status: i.status) { ws.setInitiativeStatus(i.id, $0) }
                    ProjectPriorityMenu(priority: i.priority) { ws.setInitiativePriority(i.id, $0) }
                    InitiativeOwnerMenu(userId: i.ownerId) { ws.setInitiativeOwner(i.id, $0) }
                    FuzzyDateChip(placeholder: "Target date", day: i.targetDate, resolution: i.targetResolution) { d, r in
                        ws.setInitiativeTarget(i.id, day: d.map { FuzzyDate.snap($0, r, end: true) }, resolution: r)
                    }
                    // In the sidebar while that shows.
                    if compact || !ProjectPageUI.shared.sidebar {
                        InitiativeTeamMenu(teamId: i.leadTeamId) { ws.setInitiativeLeadTeam(i.id, $0) }
                        InitiativeParentMenu(initiativeId: i.id, parentId: i.parentId) { ws.updateInitiative(i.id, ["parent_id": .from($0)]) }
                        InitiativeLabelPicker(initiative: i)
                    }
                    NotificationBellMenu(kind: .initiative, targetId: i.id)  // the bell: Slack channels (SlackViews.swift)
                    if ws.reminder(on: .initiative(i.id)) == nil { Chip { RemindMeMenu(target: .initiative(i.id)) } }  // INBOX-10, a chip as on a project
                }
                .padding(.top, 14)
                latest(i).padding(.top, 18)
                MarkdownEditor(text: $description, placeholder: "Describe the goal, why it matters and how you will measure it", size: 14.5,
                               onBeginEditing: { editingDescription = true },
                               onEndEditing: { editingDescription = false; saveDescription(i.id) }, name: "initiative-overview-description")
                    .frame(minHeight: 40, alignment: .top)
                    .padding(.top, 22)
                InitiativeProjectsSection(initiative: i).id("init-projects")
                SubInitiativesSection(initiative: i).id("init-sub")
                // Resources: links and pages (INIT-11, DocumentViews.swift).
                DocumentsSection(place: .initiative(i.id)).padding(.top, 28)
                ProjectResources(projectId: "", initiativeId: i.id).padding(.top, 22)
                AgentInstructionsSection(place: .initiative(i.id)).padding(.top, 26)
            }
        }
        .onChange(of: InitiativeTreeUI.shared.scrollTarget, initial: true) { _, t in
            guard let t else { return }
            proxy.scrollTo(t, anchor: .top)
        }
        }
        .onChange(of: i.id, initial: true) { old, _ in
            if old != i.id { saveDescription(old) }
            description = app.workspace.initiatives[i.id]?.description ?? ""
        }
        .onChange(of: i.description) { _, d in if !editingDescription { description = d } }
        .onDisappear { saveDescription(i.id) }
    }

    /// "Latest update: At risk · Maya Chen, 2 days ago" (opens the Updates tab).
    @ViewBuilder private func latest(_ i: Initiative) -> some View {
        let ws = app.workspace
        Button { InitiativeUI.shared.tab = .updates } label: {
            HStack(spacing: 8) {
                HealthIcon(state: ProjectHealthState(initiative: i), size: 14)
                if let u = ws.latestInitiativeUpdate(i.id) {
                    Text(u.health.title).font(.inter(13, .semibold)).foregroundStyle(u.health.color)
                    Text("· \(ws.author(u.userId, agent: u.agentId)?.signature ?? "Someone"), \(DateText.relative(u.createdAt))")
                        .font(.inter(12.5)).foregroundStyle(Color.cText3)
                    Text(Workspace.plainText(u.body)).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
                } else {
                    Text("No updates yet").font(.inter(13)).foregroundStyle(Color.cText3)
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 12).frame(height: 36)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private func saveDescription(_ id: String) {
        guard let now = app.workspace.initiatives[id], description != now.description else { return }
        app.workspace.updateInitiative(id, ["description": .string(description)])
    }
}

/// A project inside an initiative: status, name, lead, target, progress and health.
struct InitiativeProjectRow: View {
    @Environment(AppModel.self) private var app
    let project: Project
    let initiativeId: String
    /// The sub-initiative it comes through (greyed "via …"); nil when the initiative holds it.
    var via: String? = nil
    /// Its next (or matching completed) milestones, under the milestone filter.
    var milestone: String? = nil

    var body: some View {
        let p = project
        let ws = app.workspace
        let fraction = ws.progress(of: p.id)
        let health = ProjectHealthState(p)
        PageRow(height: Tokens.rowHeight, action: { app.go(.project(p.id)) }) {
            HStack(spacing: 10) {
                ProjectStatusIcon(status: p.status, size: 14)
                ProjectIcon(project: p, size: 14)
                Text(p.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                if let via { Text("via \(via)").font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1) }
                if let milestone { Text(milestone).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 6) {
                HealthIcon(state: health)
                Text(health.short).font(.inter(12.5)).foregroundStyle(health.health == nil ? Color.cText3 : Color.cText2).lineLimit(1)
            }
            .frame(width: 92, alignment: .leading)
            HStack(spacing: 6) {
                Avatar(user: p.leadId.flatMap { ws.users[$0] }, size: 16)
                Text(p.leadId.flatMap { ws.users[$0]?.name } ?? "No lead").font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
            }
            .frame(width: 120, alignment: .leading)
            Text(FuzzyDateChip.text(p.targetDate, p.targetResolution) ?? "—")
                .font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1).frame(width: 70, alignment: .leading)
            HStack(spacing: 6) {
                ProgressRing(fraction: fraction, color: Color(hexString: p.color))
                Text("\(Int((fraction * 100).rounded()))%").font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit()
            }
            .frame(width: 60, alignment: .leading)
        }
        .contextMenu {
            Button("Open project") { app.go(.project(p.id)) }
            Divider()
            if via == nil { Button("Remove from initiative", role: .destructive) { ws.removeProject(p.id, fromInitiative: initiativeId) } }
        }
    }
}

// MARK: Updates tab

/// Post an update (the owner, or anyone when the workspace allows), read past updates with their
/// comments and reactions, discuss in threads, and see the initiative's history between them.
struct InitiativeUpdatesView: View {
    @Environment(AppModel.self) private var app
    let initiative: Initiative
    var compact = false
    @State private var activity: [InitiativeActivity] = []

    enum Item: Identifiable {
        case update(InitiativeUpdate)
        case thread(Comment)
        case change(InitiativeActivity, String)
        /// A sub-initiative's or project's report, when the feed pulls them in (INIT-25).
        case other(InitiativeFeedUpdate)
        var id: String {
            switch self {
            case .update(let u): "u:" + u.id
            case .thread(let c): CommentThreadCard.anchor(c.id)
            case .change(let a, _): "a:" + a.id
            case .other(let f): "o:" + f.id
            }
        }
        var date: Date {
            switch self {
            case .update(let u): u.createdAt
            case .thread(let c): c.createdAt
            case .change(let a, _): a.date
            case .other(let f): f.createdAt
            }
        }
    }

    var body: some View {
        let ws = app.workspace
        let i = initiative
        let ui = InitiativeUI.shared
        let updates = ws.initiativeUpdates(for: i.id)
        let items = feed(updates)
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    HStack(spacing: 10) {
                        HealthIcon(state: ProjectHealthState(initiative: i), size: 16)
                        Text(i.health?.title ?? "No updates").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                        Spacer()
                        InitiativeFeedDisplayMenu()  // INIT-25 (InitiativeTreeViews.swift)
                    }
                    Text(i.lastUpdateAt.map { "Last update \(DateText.relative($0))." } ?? "Owner: \(i.ownerId.flatMap { ws.users[$0]?.name } ?? "nobody yet").")
                        .font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, 8)
                    if ws.canPostUpdate(on: i.id, settings: ui.settings) {
                        // INIT-24: what the next update will carry.
                        InitiativeChangeLines(changes: ws.pendingChanges(i.id, activity: activity), title: "Your update will include").padding(.top, 18)
                        InitiativeUpdateComposer(initiativeId: i.id).padding(.top, 10)
                    } else {
                        Text(i.ownerId == nil
                             ? "Only an initiative's owner posts updates. Give this one an owner on the Overview tab."
                             : "Only \(i.ownerId.flatMap { ws.users[$0]?.name } ?? "the owner"), the owner, posts updates here. An admin can let everyone post.")
                            .font(.inter(12.5)).foregroundStyle(Color.cText3)
                            .padding(12).frame(maxWidth: .infinity, alignment: .leading)
                            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
                            .padding(.top, 18)
                    }
                    DiscussionComposer(target: .initiative(i.id)).padding(.top, 12)
                    if items.isEmpty {
                        Text("No updates yet. The owner posts how the initiative is going; anyone can start a discussion.")
                            .font(.inter(13)).foregroundStyle(Color.cText3).padding(.top, 26)
                    }
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(items) { item in
                            switch item {
                            case .update(let u): InitiativeUpdateCard(update: u).padding(.top, 22).id(item.id)
                            case .thread(let c): DiscussionThreadCard(root: c).padding(.top, 22).id(item.id)
                            case .change(let a, let text): InitiativeActivityLine(entry: a, text: text).id(item.id)
                            case .other(let f):
                                VStack(alignment: .leading, spacing: 0) {
                                    InitiativeFeedSourceLabel(update: f)
                                    switch f {
                                    case .initiative(let u): InitiativeUpdateCard(update: u)
                                    case .project(let u): UpdateCard(update: u)
                                    }
                                }
                                .padding(.top, 22).id(item.id)
                            }
                        }
                    }
                    .padding(.top, 8)
                }
                .padding(.horizontal, compact ? 16 : 56).padding(.vertical, compact ? 16 : 32)
                .frame(maxWidth: 820, alignment: .leading)
                .frame(maxWidth: .infinity)
            }
            .onChange(of: ui.focusedUpdateId, initial: true) { _, id in
                guard let id else { return }
                withAnimation(.easeOut(duration: 0.2)) { proxy.scrollTo("u:" + id, anchor: .top) }
            }
        }
        .task(id: "\(i.id)|\(updates.count)|\(i.status.rawValue)|\(i.ownerId ?? "")|\(i.targetDate ?? "")|\(ws.initiativeProjects.count)") {
            if let a = try? await app.sync.initiativeActivity(i.id) { activity = a }
        }
    }

    private func feed(_ updates: [InitiativeUpdate]) -> [Item] {
        let ws = app.workspace
        let changes = activity.filter { $0.kind != "update" }.compactMap { a in ws.describe(a).map { Item.change(a, $0) } }
        let threads = ws.threads(on: .initiative(initiative.id)).map(Item.thread)
        let others = ws.initiativeTreeOptions.includeSubUpdates
            ? ws.initiativeFeed(initiative.id, includeChildren: true).filter { if case .initiative(let u) = $0 { u.initiativeId != initiative.id } else { true } }.map(Item.other)
            : []
        return (updates.map(Item.update) + threads + changes + others).sorted { $0.date > $1.date }
    }
}

struct InitiativeActivityLine: View {
    @Environment(AppModel.self) private var app
    let entry: InitiativeActivity
    let text: String

    var body: some View {
        let ws = app.workspace
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Glyph(name: entry.kind == "project" ? "box" : "history", size: 12).foregroundStyle(Color.cText3)
                .alignmentGuide(.firstTextBaseline) { $0[.bottom] - 2 }
            (Text(ws.author(entry.actorId, agent: entry.agentId)?.signature ?? "Someone").foregroundStyle(Color.cText2).fontWeight(.medium)
                + Text(" " + text).foregroundStyle(Color.cText3))
                .font(.inter(12.5))
            Spacer(minLength: 8)
            Text(DateText.relative(entry.date)).font(.inter(12)).foregroundStyle(Color.cText3)
        }
        .padding(.leading, 14).padding(.top, 14)
    }
}

struct InitiativeUpdateComposer: View {
    @Environment(AppModel.self) private var app
    let initiativeId: String
    @State private var health: ProjectHealth?
    @State private var text = ""

    var body: some View {
        let current = health ?? app.workspace.initiatives[initiativeId]?.health ?? .onTrack
        VStack(alignment: .leading, spacing: 10) {
            HealthPicker(selection: current) { health = $0 }
            MarkdownEditor(text: $text, placeholder: "How is the initiative going: progress across its projects, risks, what's next…",
                           size: 14, onSubmit: post, name: "initiative-update")
                .frame(minHeight: 60, maxHeight: 280)
            HStack {
                Text("Followers of the initiative hear about it.").font(.inter(12)).foregroundStyle(Color.cText3)
                Spacer()
                Button(action: post) { Text("Post update").font(.inter(13, .medium)) }
                .buttonStyle(BarButtonStyle(prominent: true))
                .disabled(text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(14)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func post() {
        let body = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty else { return }
        let h = health ?? app.workspace.initiatives[initiativeId]?.health ?? .onTrack
        app.workspace.postInitiativeUpdate(initiativeId, health: h, body: body)
        text = ""
        health = nil
    }
}

/// One initiative update: a health rail, author and time, body, reactions and comments.
struct InitiativeUpdateCard: View {
    @Environment(AppModel.self) private var app
    let update: InitiativeUpdate
    @State private var editing = false
    @State private var draft = ""
    @State private var draftHealth: ProjectHealth = .onTrack
    @State private var commenting = false
    @State private var comment = ""

    var body: some View {
        let ws = app.workspace
        let u = update
        let focused = InitiativeUI.shared.focusedUpdateId == u.id
        HStack(alignment: .top, spacing: 0) {
            Rectangle().fill(u.health.color).frame(width: 3)
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 8) {
                    AuthorAvatar(userId: u.userId, agentId: u.agentId, size: 20)
                    AuthorName(userId: u.userId, agentId: u.agentId, size: 13.5, weight: .semibold)
                    Text(DateText.relative(u.createdAt)).font(.inter(12)).foregroundStyle(Color.cText3)
                    if u.editedAt != nil { Text("(edited)").font(.inter(12)).foregroundStyle(Color.cText3) }
                    Spacer()
                    Text(u.health.title).font(.inter(12.5, .semibold)).foregroundStyle(u.health.color)
                    Menu { menuItems(u) } label: {
                        Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3).frame(width: 22, height: 22).contentShape(Rectangle())
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                    .help("Update options")
                }
                if editing {
                    HealthPicker(selection: draftHealth) { draftHealth = $0 }
                    MarkdownEditor(text: $draft, placeholder: "Update…", size: 14, onSubmit: { save(u) }, name: "initiative-update-edit")
                        .frame(maxHeight: 280).padding(8)
                        .background(Color.cWindow, in: RoundedRectangle(cornerRadius: 7))
                        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                    HStack(spacing: 8) {
                        Spacer()
                        Button("Cancel") { editing = false }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        Button { save(u) } label: {
                            Text("Save").font(.inter(12.5, .medium)).foregroundStyle(.white).padding(.horizontal, 12).frame(height: 26)
                                .background(Color.cAccentFill, in: RoundedRectangle(cornerRadius: 6))
                        }
                        .buttonStyle(.plain)
                    }
                } else if !u.body.isEmpty {
                    MarkdownEditor(text: .constant(u.body), placeholder: "", size: 14, editable: false)
                }
                InitiativeChangeLines(changes: u.changes)  // INIT-24
                ReactionsRow(target: .initiativeUpdate(u.id))
                discussion(u)
            }
            .padding(.horizontal, 16).padding(.vertical, 14)
        }
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 10))
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(focused ? Color.cAccent.opacity(0.7) : Color.cBorder, lineWidth: 1))
        .contextMenu { menuItems(u) }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Update by \(ws.author(u.userId, agent: u.agentId)?.signature ?? "someone"), \(u.health.title)")
    }

    @ViewBuilder private func menuItems(_ u: InitiativeUpdate) -> some View {
        let ws = app.workspace
        if ws.canEdit(u) { Button("Edit update") { draft = u.body; draftHealth = u.health; editing = true } }
        UpdateShareItems(ref: .initiative(u.id))  // PROJ-54
        if ws.canDelete(u) {
            Divider()
            Button("Delete update", role: .destructive) { ws.deleteInitiativeUpdate(u.id) }
        }
    }

    private func save(_ u: InitiativeUpdate) {
        app.workspace.editInitiativeUpdate(u.id, health: draftHealth, body: draft.trimmingCharacters(in: .whitespacesAndNewlines))
        editing = false
    }

    @ViewBuilder private func discussion(_ u: InitiativeUpdate) -> some View {
        let roots = app.workspace.initiativeUpdateComments(u.id)
        VStack(alignment: .leading, spacing: 10) {
            ForEach(roots) { CommentThreadCard(root: $0) }
            if commenting || !roots.isEmpty {
                HStack(alignment: .bottom, spacing: 8) {
                    MarkdownEditor(text: $comment, placeholder: roots.isEmpty ? "Comment on this update…" : "Start another thread…",
                                   size: 13.5, onSubmit: { send(u) }, name: "initiative-update-comment")
                        .frame(maxHeight: 180)
                    Button { send(u) } label: {
                        Image(systemName: "arrow.up").font(.system(size: 11, weight: .bold)).foregroundStyle(.white)
                            .frame(width: 22, height: 22).background(Color.cAccent.opacity(comment.isEmpty ? 0.4 : 1), in: Circle())
                    }
                    .buttonStyle(.plain).accessibilityLabel("Send comment")
                }
            } else {
                Button { commenting = true } label: {
                    HStack(spacing: 8) { Glyph(name: "message-square", size: 13); Text("Comment").font(.inter(12.5, .medium)) }
                        .foregroundStyle(Color.cText3).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
    }

    private func send(_ u: InitiativeUpdate) {
        guard app.workspace.commentOnInitiativeUpdate(u.id, body: comment.trimmingCharacters(in: .whitespacesAndNewlines)) != nil else { return }
        comment = ""
        commenting = false
    }
}
