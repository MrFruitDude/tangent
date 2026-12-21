import SwiftUI
import UIKit
import UserNotifications
import TangentKit

@main
struct TangentIOSApp: App {
    @State private var app: AppModel
    @UIApplicationDelegateAdaptor(PushRegistration.self) private var push

    init() {
        Typeface.register()
        _app = State(initialValue: AppModel())
    }

    var body: some Scene {
        WindowGroup {
            RootView().accountPreferences().handlesConnectLinks().modifier(ShakeToUndo()).modifier(ExportHost()).environment(app).font(.inter(15))
                // Again on each account switch: the phone registers for the account now open.
                .task(id: app.needsConnection ? nil : app.accounts.activeId) { if !app.needsConnection { await PushRegistration.start(app) } }
        }
    }
}

enum Route: Hashable {
    case list(Destination)
    case issue(String)
    case settings(SettingsPage)
    /// A team's cycles page.
    case cycles(String)
    /// Projects or Views, workspace-wide or one team's (`PlanningScreen`).
    case page(Destination)
    /// A project's updates: health, status reports, discussion and history (`ProjectUpdatesPage`).
    case projectUpdates(String)
}

struct RootView: View {
    @Environment(AppModel.self) private var app
    @State private var path: [Route] = []

    var body: some View {
        @Bindable var app = app
        if app.needsConnection {
            ScrollView { ConnectView() }.background(Color.cPanel)
        } else {
            NavigationStack(path: $path) {
                HomeView(path: $path)
                    .navigationDestination(for: Route.self) { route in
                        switch route {
                        case .list(let d): IssueListScreen(destination: d, path: $path)
                        case .page(let d): PlanningScreen(destination: d, path: $path)
                        case .projectUpdates(let id): ProjectUpdatesPage(projectId: id, compact: true).background(Color.cPanel)
                                .navigationTitle("\(app.workspace.projects[id]?.name ?? "Project") updates")
                                .navigationBarTitleDisplayMode(.inline)
                        case .issue(let id): IssueDetailView(issueId: id, compact: true).background(Color.cPanel)
                                .navigationTitle(app.workspace.issues[id].map(app.workspace.identifier) ?? "")
                                .navigationBarTitleDisplayMode(.inline)
                                .toolbar { IssueActionsMenu(issueId: id, path: $path) }
                        case .cycles(let team): CyclesPage(teamId: team, compact: true)
                                .environment(\.openDestination) { path.append(.list($0)) }
                                .environment(\.openSettings) { path.append(.settings($0)) }
                                .background(Color.cPanel)
                                .navigationTitle("\(app.workspace.teams[team]?.name ?? "") cycles")
                                .navigationBarTitleDisplayMode(.inline)
                        case .settings(let page): SettingsPageView(page: page, compact: true)
                                .environment(\.openSettings) { path.append(.settings($0)) }
                                .environment(\.openDestination) { path.append(.list($0)) }
                                .background(Color.cPanel)
                                .navigationTitle(app.title(for: .settings(page)))
                                .navigationBarTitleDisplayMode(.inline)
                        }
                    }
            }
            .tint(Color.cAccent)
            .opensIssuesAndPickers(path: $path)
            .sheet(isPresented: Binding(get: { app.newIssue != nil }, set: { if !$0 { app.newIssue = nil } })) {
                NewIssueView(compact: true).padding(.top, 6).presentationDetents([.large]).presentationBackground(Color.cPanelRaised)
            }
            .sheet(item: Binding(get: { TriageUI.shared.dialog }, set: { TriageUI.shared.dialog = $0 })) { d in
                TriageCommentDialog(dialog: d).padding().presentationDetents([.medium])
            }
        }
    }
}

struct HomeView: View {
    @Environment(AppModel.self) private var app
    @Binding var path: [Route]

    var body: some View {
        let ws = app.workspace
        List {
            Section {
                NavigationLink(value: Route.list(.myIssues)) { row("My issues", icon: "person.crop.circle") }
                NavigationLink(value: Route.page(.drafts)) { row(ws.myDrafts.isEmpty ? "Drafts" : "Drafts (\(ws.myDrafts.count))", icon: "square.and.pencil") }
            }
            Section("Workspace") { PlanningLinks(teamId: nil) }
            Section("Your teams") {
                ForEach(TeamRules.sidebarTeams(ws)) { team in
                    NavigationLink(value: Route.list(.team(team.id))) {
                        HStack(spacing: 12) {
                            RoundedRectangle(cornerRadius: 5).fill(Color(hexString: team.color)).frame(width: 22, height: 22)
                                .overlay(Text(String(team.name.prefix(1))).font(.inter(12, .bold)).foregroundStyle(.white))
                            Text(team.name).font(.inter(15, .medium))
                            Spacer()
                            Text("\(ws.issues.values.filter { $0.teamId == team.id && ws.states[$0.stateId]?.type.isClosed == false }.count)")
                                .font(.inter(13)).foregroundStyle(Color.cText3)
                        }
                    }
                    PlanningLinks(teamId: team.id).padding(.leading, 34)
                }
            }
            Section("Cycles") {
                ForEach(TeamRules.sidebarTeams(ws)) { team in
                    NavigationLink(value: Route.cycles(team.id)) {
                        HStack(spacing: 12) {
                            Image("lucide.rotate-ccw").resizable().renderingMode(.template).frame(width: 18, height: 18)
                                .foregroundStyle(team.cyclesEnabled ? Color.cAccent : Color.cText3).frame(width: 22)
                            Text(team.name).font(.inter(15, .medium))
                            Spacer()
                            if let c = ws.cycles(team: team.id).first(where: { $0.isActive() }) {
                                Text(c.displayName).font(.inter(13)).foregroundStyle(Color.cText3)
                            } else if !team.cyclesEnabled {
                                Text("Off").font(.inter(13)).foregroundStyle(Color.cText3)
                            }
                        }
                    }
                }
            }
            Section("Settings") {
                NavigationLink(value: Route.settings(.notifications)) { row("Notifications", icon: "bell") }
                NavigationLink(value: Route.settings(.security)) { row("Security & access", icon: "lock.shield") }
                if ws.me?.isAdmin == true { NavigationLink(value: Route.settings(.workspaceSecurity)) { row("Workspace security", icon: "network.badge.shield.half.filled") } }
                NavigationLink(value: Route.settings(.members)) { row("Members", icon: "person.crop.circle") }
                NavigationLink(value: Route.settings(.teams)) { row("Teams", icon: "person.2") }
                NavigationLink(value: Route.settings(.labels)) { row("Labels", icon: "tag") }
                NavigationLink(value: Route.settings(.templates)) { row("Templates", icon: "doc.on.doc") }
                if MemberRules.seesWorkspaceWide(ws.me) { NavigationLink(value: Route.settings(.asks)) { row("Asks", icon: "bubble.left.and.text.bubble.right") } }
                NavigationLink(value: Route.settings(.emoji)) { row("Emoji", icon: "face.smiling") }
                NavigationLink(value: Route.settings(.imports)) { row("Import / Export", icon: "square.and.arrow.down") }
                if MemberRules.seesWorkspaceWide(ws.me) { NavigationLink(value: Route.settings(.integrations)) { row("Integrations", icon: "link") } }
                if MemberRules.seesWorkspaceWide(ws.me) { NavigationLink(value: Route.settings(.api)) { row("API", icon: "key") } }
                if app.workspace.me?.isOwner == true { NavigationLink(value: Route.settings(.auditLog)) { row("Audit log", icon: "list.bullet.rectangle") } }
                if app.workspace.me?.isAdmin == true { NavigationLink(value: Route.settings(.ai)) { row("AI", icon: "cpu") } }
                if MemberRules.holdsBilling(app.workspace.me) { NavigationLink(value: Route.settings(.usage)) { row("Usage", icon: "chart.bar") } }
                NavigationLink(value: Route.settings(.agent)) { row("Agent", icon: "sparkle") }
                NavigationLink(value: Route.settings(.agentPersonal)) { row("Agent personalization", icon: "slider.horizontal.3") }
            }
            Section {
                SyncStatusLine()
                Button("Disconnect from server", role: .destructive) { app.signOut() }.font(.inter(14))
            }
        }
        .navigationTitle("Tangent")
        .toolbar {
            // The command menu, with its "i ", "p ", "u " … scopes (KeyboardNav.swift).
            ToolbarItem(placement: .topBarLeading) {
                Button { app.palette = .commands } label: { Image(systemName: "command") }.accessibilityLabel("Command menu")
            }
            ComposeButton { app.startNewIssue() }
        }
    }

    private func row(_ title: String, icon: String) -> some View {
        HStack(spacing: 12) {
            Image(systemName: icon).frame(width: 22).foregroundStyle(Color.cText2)
            Text(title).font(.inter(15, .medium))
        }
    }
}

struct SyncStatusLine: View {
    @Environment(AppModel.self) private var app
    var body: some View {
        let (color, text): (Color, String) = switch app.sync.status {
        case .live: (Color(hexString: "#30A46C"), "Synced")
        case .connecting: (Color(hexString: "#F0BF00"), "Connecting…")
        case .offline: (Color.cText3, "Offline")
        case .failed(let m): (Color(hexString: "#E5484D"), m)
        }
        HStack(spacing: 8) {
            Circle().fill(color).frame(width: 8, height: 8)
            Text(text).font(.inter(14)).foregroundStyle(Color.cText2)
        }
    }
}

struct IssueListScreen: View {
    @Environment(AppModel.self) private var app
    let destination: Destination
    @Binding var path: [Route]

    var body: some View {
        @Bindable var app = app
        let sections = app.sections
        Group {
            if app.display.layout == .board {
                BoardView(sections: sections, compact: true)
            } else {
                IssueCollectionView(sections: sections, fields: RowFields(app.display)) { id in path.append(.issue(id)) }
            }
        }
            .background(Color.cPanel)
            .navigationTitle(app.title)
            .navigationBarTitleDisplayMode(.inline)
            .onAppear { if app.destination != destination { app.go(destination) } }
            .safeAreaInset(edge: .top) {
                VStack(spacing: 0) {
                    if case .myIssues = destination {
                        Picker("Tab", selection: Binding(get: { app.myTab }, set: { app.setMyTab($0) })) {
                            ForEach(MyIssuesTab.visible(app.workspace), id: \.self) { Text($0.title).tag($0) }
                        }
                        .pickerStyle(.segmented)
                        .padding(.horizontal, 16).padding(.vertical, 8)
                    } else if case .team = destination {
                        Picker("Scope", selection: $app.scope) {
                            Text("All").tag(IssueFilter.Scope.all)
                            Text("Active").tag(IssueFilter.Scope.active)
                            Text("Backlog").tag(IssueFilter.Scope.backlog)
                        }
                        .pickerStyle(.segmented)
                        .padding(.horizontal, 16).padding(.vertical, 8)
                    } else if case .label(let id) = destination {
                        LabelPageHeader(labelId: id)
                    } else if case .cycle(let id) = destination {
                        CycleSummary(cycleId: id, compact: true)
                    }
                    if !app.viewFilter.isEmpty { FilterChips() }
                }
                .background(.bar)
            }
            .toolbar {
                ToolbarItemGroup(placement: .secondaryAction) {
                    Button { app.filterPanelOpen = true } label: { Label("Filter", systemImage: "line.3.horizontal.decrease.circle") }
                    Button { app.filterBuilderOpen = true } label: { Label("Advanced filter", systemImage: "square.stack.3d.up") }
                    Button { app.displayPanelOpen = true } label: { Label("Display options", systemImage: "slider.horizontal.3") }
                }
                if case .project(let id) = destination {
                    ToolbarItem(placement: .primaryAction) {
                        Button { path.append(.projectUpdates(id)) } label: { Label("Updates", systemImage: "waveform.path.ecg") }
                    }
                }
                if case .cycle = destination {
                    ToolbarItem(placement: .primaryAction) {
                        Button { CycleUI.shared.detailsOpen = true } label: { Label("Cycle details", systemImage: "chart.line.uptrend.xyaxis") }
                            .keyboardShortcut("i", modifiers: .command)
                    }
                }
                ComposeButton { app.startNewIssue() }
            }
            .sheet(isPresented: Binding(get: { CycleUI.shared.detailsOpen }, set: { CycleUI.shared.detailsOpen = $0 })) {
                if case .cycle(let id) = destination {
                    NavigationStack {
                        CycleSidebar(cycleId: id, compact: true)
                            .background(Color.cPanel)
                            .navigationTitle("Cycle details").navigationBarTitleDisplayMode(.inline)
                            .toolbar { Button("Done") { CycleUI.shared.detailsOpen = false } }
                    }
                    .presentationDetents([.medium, .large])
                }
            }
            .sheet(isPresented: $app.filterPanelOpen) { FilterPanel().frame(maxWidth: .infinity).presentationDetents([.medium, .large]) }
            .sheet(isPresented: $app.filterBuilderOpen) { FilterBuilder().frame(maxWidth: .infinity).presentationDetents([.large]) }
            .sheet(isPresented: $app.displayPanelOpen) { ScrollView { DisplayPanel().frame(maxWidth: .infinity) }.presentationDetents([.medium, .large]) }
    }
}

/// UIKit list: diffable data source, cell reuse and custom-drawn rows.
struct IssueCollectionView: UIViewRepresentable {
    @Environment(AppModel.self) private var app
    let sections: [IssueSection]
    let fields: RowFields
    let onOpen: (String) -> Void

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> UICollectionView {
        let c = context.coordinator
        var config = UICollectionLayoutListConfiguration(appearance: .plain)
        config.headerMode = .supplementary
        config.showsSeparators = false
        config.headerTopPadding = 0
        config.backgroundColor = Tokens.panel
        config.trailingSwipeActionsConfigurationProvider = { [weak c] indexPath in c?.swipeActions(indexPath) }
        config.leadingSwipeActionsConfigurationProvider = { [weak c] indexPath in c?.leadingActions(indexPath) }
        let layout = UICollectionViewCompositionalLayout { _, env in
            let section = NSCollectionLayoutSection.list(using: config, layoutEnvironment: env)
            section.boundarySupplementaryItems.forEach { $0.pinToVisibleBounds = true }
            section.contentInsets = .zero
            return section
        }
        let view = UICollectionView(frame: .zero, collectionViewLayout: layout)
        view.backgroundColor = Tokens.panel
        view.delegate = c

        let cellReg = UICollectionView.CellRegistration<DrawnCell, String> { [weak c] cell, _, id in
            cell.model = c?.models[id]
        }
        let headerReg = UICollectionView.SupplementaryRegistration<DrawnHeader>(elementKind: UICollectionView.elementKindSectionHeader) { [weak c] header, _, indexPath in
            guard let c, let section = c.dataSource?.sectionIdentifier(for: indexPath.section) else { return }
            header.model = c.groupModels[section]
        }
        let ds = UICollectionViewDiffableDataSource<String, String>(collectionView: view) { cv, indexPath, id in
            cv.dequeueConfiguredReusableCell(using: cellReg, for: indexPath, item: id)
        }
        ds.supplementaryViewProvider = { cv, _, indexPath in cv.dequeueConfiguredReusableSupplementary(using: headerReg, for: indexPath) }
        c.dataSource = ds
        return view
    }

    func updateUIView(_ view: UICollectionView, context: Context) {
        let c = context.coordinator
        c.app = app
        c.onOpen = onOpen
        let ws = app.workspace
        var snapshot = NSDiffableDataSourceSnapshot<String, String>()
        var models: [String: IssueRowModel] = [:]
        var groupModels: [String: GroupRowModel] = [:]
        var seen = Set<String>()
        // A sub-grouping shows each lane as its own section titled "Group › Lane".
        let flat = sections.flatMap { g -> [IssueSection] in
            guard !g.lanes.isEmpty else { return [g] }
            return g.lanes.filter { !$0.issues.isEmpty }.map { l in
                IssueSection(id: g.id + "|" + l.id, title: g.title + " › " + l.title, value: l.value, issues: l.issues, state: l.state ?? g.state, color: l.color)
            }
        }
        for g in flat {
            // Diffable items must be unique: an issue under several labels shows in its first group only.
            let ids = g.issues.map(\.id).filter { seen.insert($0).inserted }
            snapshot.appendSections([g.id])
            snapshot.appendItems(ids, toSection: g.id)
            groupModels[g.id] = GroupRowModel(section: g, in: ws, showPoints: app.display.groupShowsEstimate)
            for issue in g.issues {
                var m = IssueRowModel(issue: issue, in: ws)
                m.depth = g.depth[issue.id] ?? 0
                models[issue.id] = m
            }
        }
        let changed = Set(models.compactMap { id, m in c.models[id].map { $0 == m ? nil : id } ?? nil })
        c.models = models
        c.groupModels = groupModels
        snapshot.reconfigureItems(Array(changed.intersection(snapshot.itemIdentifiers)))
        snapshot.reloadSections(snapshot.sectionIdentifiers.filter { c.lastGroupCounts[$0] != groupModels[$0]?.count })
        c.lastGroupCounts = groupModels.mapValues(\.count)
        c.dataSource?.apply(snapshot, animatingDifferences: c.hasApplied)
        c.hasApplied = true
    }

    @MainActor
    final class Coordinator: NSObject, UICollectionViewDelegate {
        var app: AppModel?
        var onOpen: ((String) -> Void)?
        var dataSource: UICollectionViewDiffableDataSource<String, String>?
        var models: [String: IssueRowModel] = [:]
        var groupModels: [String: GroupRowModel] = [:]
        var lastGroupCounts: [String: Int] = [:]
        var hasApplied = false

        func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
            collectionView.deselectItem(at: indexPath, animated: true)
            if let id = dataSource?.itemIdentifier(for: indexPath) { onOpen?(id) }
        }

        func swipeActions(_ indexPath: IndexPath) -> UISwipeActionsConfiguration? {
            guard let app, let id = dataSource?.itemIdentifier(for: indexPath), let issue = app.workspace.issues[id] else { return nil }
            let ws = app.workspace
            let states = ws.teamStates(issue.teamId)
            var actions: [UIContextualAction] = []
            if let done = states.first(where: { $0.type == .completed }), done.id != issue.stateId {
                let a = UIContextualAction(style: .normal, title: "Done") { _, _, finish in ws.setState([id], done.id); finish(true) }
                a.backgroundColor = UIColor(hexString: done.color)
                a.image = UIImage(systemName: "checkmark.circle.fill")
                actions.append(a)
            }
            let me = UIContextualAction(style: .normal, title: "Assign to me") { _, _, finish in ws.setAssignee([id], ws.meId); finish(true) }
            me.backgroundColor = Tokens.accent
            me.image = UIImage(systemName: "person.fill")
            actions.append(me)
            return UISwipeActionsConfiguration(actions: actions)
        }

        func leadingActions(_ indexPath: IndexPath) -> UISwipeActionsConfiguration? {
            guard let app, let id = dataSource?.itemIdentifier(for: indexPath), let issue = app.workspace.issues[id] else { return nil }
            let ws = app.workspace
            guard let started = ws.teamStates(issue.teamId).first(where: { $0.type == .started }), started.id != issue.stateId else { return nil }
            let a = UIContextualAction(style: .normal, title: "Start") { _, _, finish in ws.setState([id], started.id); finish(true) }
            a.backgroundColor = UIColor(hexString: started.color)
            a.image = UIImage(systemName: "play.circle.fill")
            return UISwipeActionsConfiguration(actions: [a])
        }

        func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemsAt indexPaths: [IndexPath], point: CGPoint) -> UIContextMenuConfiguration? {
            guard let app, let indexPath = indexPaths.first, let id = dataSource?.itemIdentifier(for: indexPath), let issue = app.workspace.issues[id] else { return nil }
            let ws = app.workspace
            return UIContextMenuConfiguration(actionProvider: { _ in
                let status = UIMenu(title: "Status", image: UIImage(systemName: "circle.dashed"), children: ws.teamStates(issue.teamId).map { s in
                    UIAction(title: s.name, state: s.id == issue.stateId ? .on : .off) { _ in ws.setState([id], s.id) }
                })
                let priority = UIMenu(title: "Priority", image: UIImage(systemName: "chart.bar.fill"), children: Priority.menuOrder.map { p in
                    UIAction(title: p.title, state: p == issue.priority ? .on : .off) { _ in ws.setPriority([id], p) }
                })
                // Agents after people: picking one delegates the issue, the assignee stays.
                let agents = ws.assignableAgents(issues: [id]).map { a in
                    UIAction(title: a.name, subtitle: "Agent · delegate", state: a.id == issue.delegateId ? .on : .off) { _ in ws.pickAssignee([id], a.id) }
                }
                let assignee = UIMenu(title: "Assignee", image: UIImage(systemName: "person"), children: ws.assignablePeople(teams: [issue.teamId]).map { u in
                    UIAction(title: u.name, state: u.id == issue.assigneeId ? .on : .off) { _ in ws.setAssignee([id], u.id) }
                } + (agents.isEmpty ? [] : [UIMenu(title: "Agents", options: .displayInline, children: agents)]))
                let delete = UIAction(title: "Delete", image: UIImage(systemName: "trash"), attributes: .destructive) { _ in ws.deleteIssues([id]) }
                return UIMenu(children: [status, priority, assignee, delete])
            })
        }
    }
}

final class DrawnRowView: UIView {
    var model: IssueRowModel? { didSet { if model != oldValue { setNeedsDisplay() } } }
    var group: GroupRowModel? { didSet { setNeedsDisplay() } }

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = false
        contentMode = .redraw
    }
    required init?(coder: NSCoder) { fatalError() }

    override func traitCollectionDidChange(_ previousTraitCollection: UITraitCollection?) {
        super.traitCollectionDidChange(previousTraitCollection)
        setNeedsDisplay()
    }

    override func draw(_ rect: CGRect) {
        guard let ctx = UIGraphicsGetCurrentContext() else { return }
        let t = traitCollection
        func c(_ color: UIColor) -> CGColor { color.resolvedColor(with: t).cgColor }
        let palette = RowPalette(text: c(Tokens.text), text2: c(Tokens.text2), text3: c(Tokens.text3), faint: c(Tokens.text3).copy(alpha: 0.45)!,
                                 border: c(Tokens.border), panel: c(Tokens.panel), hover: c(Tokens.hover), selected: c(Tokens.selected),
                                 groupHeader: c(Tokens.groupHeader), accent: c(Tokens.accent))
        if let group {
            RowRenderer.drawGroup(ctx, bounds: bounds, model: group, palette: palette, compact: true)
        } else if let model {
            RowRenderer.drawIssue(ctx, bounds: bounds, model: model, palette: palette, highlight: .none, identifierWidth: 0, compact: true)
        }
    }
}

final class DrawnCell: UICollectionViewListCell {
    private let row = DrawnRowView()
    var model: IssueRowModel? { didSet { row.model = model; accessibilityLabel = model.map { "\($0.identifier), \($0.title)" } } }

    override init(frame: CGRect) {
        super.init(frame: frame)
        row.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(row)
        NSLayoutConstraint.activate([
            row.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            row.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            row.topAnchor.constraint(equalTo: contentView.topAnchor),
            row.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
            row.heightAnchor.constraint(equalToConstant: 48),
        ])
        isAccessibilityElement = true
    }
    required init?(coder: NSCoder) { fatalError() }

    override func updateConfiguration(using state: UICellConfigurationState) {
        var bg = UIBackgroundConfiguration.listPlainCell()
        bg.backgroundColor = state.isHighlighted || state.isSelected ? Tokens.hover : Tokens.panel
        backgroundConfiguration = bg
    }
}

final class DrawnHeader: UICollectionViewListCell {
    private let row = DrawnRowView()
    var model: GroupRowModel? { didSet { row.group = model; accessibilityLabel = model.map { "\($0.name), \($0.count) issues" } } }

    override init(frame: CGRect) {
        super.init(frame: frame)
        row.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(row)
        NSLayoutConstraint.activate([
            row.leadingAnchor.constraint(equalTo: contentView.leadingAnchor),
            row.trailingAnchor.constraint(equalTo: contentView.trailingAnchor),
            row.topAnchor.constraint(equalTo: contentView.topAnchor),
            row.bottomAnchor.constraint(equalTo: contentView.bottomAnchor),
            row.heightAnchor.constraint(equalToConstant: 40),
        ])
        isAccessibilityElement = true
        accessibilityTraits = .header
    }
    required init?(coder: NSCoder) { fatalError() }
}

/// Phone push (INBOX-18): ask to alert, register with Apple, and hand the device token to the
/// server, which pushes within my reachable hours (server/src/notify_delivery.rs). Needs the
/// push entitlement on a signed build; without it registration fails quietly.
///
/// The phone gets alerts only for the account open on it (TangentKit `PushDevices`): signing out
/// or switching removes the registration (retried on launch when offline, before registering),
/// and when another account still holds the phone the server sends a silent push whose code
/// this delegate echoes back.
@MainActor
final class PushRegistration: NSObject, UIApplicationDelegate {
    static weak var app: AppModel?

    static func start(_ app: AppModel) async {
        self.app = app
        guard !AppModel.automated else { return }
        await app.pushDevices.retryRemovals()
        let granted = (try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge])) ?? false
        if granted { UIApplication.shared.registerForRemoteNotifications() }
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        let hex = deviceToken.map { String(format: "%02x", $0) }.joined()
        #if DEBUG
        let sandbox = true
        #else
        let sandbox = false
        #endif
        let name = UIDevice.current.name
        Task {
            guard let app = Self.app, let config = app.sync.config else { return }
            _ = try? await app.pushDevices.register(config, device: hex, sandbox: sandbox, topic: Bundle.main.bundleIdentifier, name: name)
        }
    }

    /// The device check: a silent push with a code, echoed for the account open now.
    func application(_ application: UIApplication, didReceiveRemoteNotification userInfo: [AnyHashable: Any]) async -> UIBackgroundFetchResult {
        guard PushDevices.checkCode(in: userInfo) != nil, let app = Self.app else { return .noData }
        return await app.pushDevices.answerCheck(userInfo, config: app.sync.config) ? .newData : .noData
    }
}
