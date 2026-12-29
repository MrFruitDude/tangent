import SwiftUI
import AppKit
import TangentKit

// Window chrome, measured against the reference app's desktop client at 1pt = 1px:
// a 42pt top strip (traffic lights, sidebar toggle, history, tabs), the sidebar on the
// window ground, the content panel inset 8pt on the right and bottom.

/// A navigation icon from the asset catalog, tinted like text.
extension Destination {
    /// The icon the sidebar and tabs show for this place.
    var glyph: String {
        switch self {
        case .inbox: "ribbon.inbox"
        case .myIssues: "focus"
        case .team: "ribbon.issues"
        case .triage: "circle-dot-dashed"
        case .cycles: "ribbon.cycles"
        case .projects: "ribbon.projects"
        case .views, .view: "layers"
        case .search: "ribbon.search"
        case .cycle: "rotate-ccw"
        case .project: "box"
        case .label: "tag"
        case .settings: "ribbon.settings"
        case .drafts: "square-pen"
        case .initiatives, .initiative: "target"
        case .archive: "archive"
        case .issueList: "list"
        case .user: "user-round"
        case .documents, .document: "file-text"
        case .automations, .automation: "zap"
        case .customers, .customer: "building-2"
        case .releases, .pipeline, .release: "git-branch"
        case .teamHome, .home: "house"
        case .linearFeed: "link"
        case .agentWork: "ribbon.agents"
        case .activity: "history"
        case .reviews: "git-pull-request"
        case .pulse: "activity"
        case .dashboard: "chart-no-axes-column"
        }
    }
}

// MARK: - Top strip

struct TopStrip: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        HStack(spacing: 0) {
            HStack(spacing: 4) {
                // Traffic lights sit here (centred at x 24, 47, 70; see TrafficLights).
                Color.clear.frame(width: 84, height: 1)
                StripButton(glyph: "panel-left", help: app.sidebarVisible ? "Hide sidebar" : "Show sidebar") {
                    withAnimation(.easeOut(duration: 0.15)) { app.sidebarVisible.toggle() }
                }
                Spacer(minLength: 0)
                HistoryMenu()
                StripButton(glyph: "chevron-left", help: "Back (⌘[)", enabled: !app.back.isEmpty) { app.goBack() }
                StripButton(glyph: "chevron-right", help: "Forward (⌘])", enabled: !app.forward.isEmpty) { app.goForward() }
            }
            .padding(.trailing, 12)
            .frame(width: app.sidebarVisible ? app.panes.navigation : DesktopPanes.navigationRange.lowerBound, alignment: .leading)
            TabStrip()
        }
        .frame(height: Tokens.topStripHeight)
        .background(WindowGrip())
    }
}

struct StripButton: View {
    let glyph: String
    var help: String = ""
    var enabled = true
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            Glyph(name: glyph, size: 15)
                .foregroundStyle(enabled ? Color.cText2 : Color.cText3.opacity(0.7))
                .frame(width: 28, height: 28)
                .background(hover && enabled ? Color.cSidebarSelected : .clear, in: RoundedRectangle(cornerRadius: 6))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain).disabled(!enabled).help(help)
        .onHover { hover = $0 }
    }
}

/// The clock button: recent places in this tab, newest first.
struct HistoryMenu: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        Menu {
            if app.back.isEmpty {
                Text("No history yet")
            } else {
                ForEach(Array(app.back.reversed().prefix(15).enumerated()), id: \.offset) { i, l in
                    Button(app.tabTitle(l)) { for _ in 0...i { app.goBack() } }
                }
            }
        } label: {
            Glyph(name: "history", size: 15).foregroundStyle(Color.cText2)
                .frame(width: 28, height: 28).contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("History")
    }
}

struct TabStrip: View {
    @Environment(AppModel.self) private var app

    @State private var dragging: UUID?
    @State private var displacement: CGFloat = 0

    var body: some View {
        GeometryReader { geo in
            // Pinned tabs are compact and come first (MOB-25, DesktopShell.swift).
            let pinned = app.tabs.filter(\.pinned).count
            let n = CGFloat(max(app.tabs.count - pinned, 1))
            let width = max(72, min(220, (geo.size.width - 48 - CGFloat(pinned) * 38) / n - 4))
            HStack(spacing: 4) {
                ForEach(Array(app.tabs.enumerated()), id: \.element.id) { i, tab in
                    Group {
                        if tab.pinned { PinnedTabButton(tab: tab, active: i == app.activeTab) }
                        else { TabButton(tab: tab, index: i, width: width) }
                    }
                    .overlay {
                        TabGrip {
                            if let index = app.tabs.firstIndex(where: { $0.id == tab.id }) { app.selectTab(index) }
                        } onMove: { dx, finished in
                            let stride = tab.pinned ? 38 : width + 4
                            let first = tab.pinned ? 0 : pinned
                            let last = tab.pinned ? pinned - 1 : app.tabs.count - 1
                            let travel = min(CGFloat(last - i) * stride, max(CGFloat(first - i) * stride, dx))
                            dragging = finished ? nil : tab.id
                            displacement = finished ? 0 : travel
                            if finished, app.tabs.indices.contains(i), app.tabs[i].id == tab.id {
                                app.tabSet.move(i, to: i + Int((travel / stride).rounded()), current: app.location)
                                if tab.pinned { app.savePinnedTabs() }
                            }
                        }
                        .padding(.trailing, tab.pinned || app.tabs.count == 1 ? 0 : 24)
                    }
                    .offset(x: dragging == tab.id ? displacement : 0)
                    .zIndex(dragging == tab.id ? 1 : 0)
                }
                StripButton(glyph: "plus", help: "New tab (⌘T)") { app.newTab() }
                Spacer(minLength: 0)
            }
            .frame(height: geo.size.height)
        }
        .padding(.trailing, Tokens.panelInset)
    }
}

struct TabButton: View {
    @Environment(AppModel.self) private var app
    let tab: BrowserTab
    let index: Int
    let width: CGFloat
    @State private var hover = false

    var body: some View {
        let active = index == app.activeTab
        // The model parks only inactive tabs; the active one lives in the model's own fields.
        let location = active ? app.location : tab.location
        HStack(spacing: 7) {
            Glyph(name: location.openIssueId == nil ? location.destination.glyph : "copy", size: 14)
                .foregroundStyle(active ? Color.cText2 : Color.cText3)
            Text(location.destination == .myIssues && location.openIssueId == nil ? "Issues" : app.tabTitle(location)).font(.inter(13)).lineLimit(1)
                .foregroundStyle(active ? Color.cText : Color.cText3)
            Spacer(minLength: 0)
            if hover && app.tabs.count > 1 {
                Button { if let i = app.tabs.firstIndex(where: { $0.id == tab.id }) { app.closeTab(i) } } label: {
                    Glyph(name: "x", size: 12).foregroundStyle(Color.cText3).frame(width: 18, height: 18).contentShape(Rectangle())
                }
                .buttonStyle(.plain).help("Close tab (⌘W)")
            }
        }
        .padding(.leading, 10).padding(.trailing, 5)
        .frame(width: width, height: 26)
        .background {
            RoundedRectangle(cornerRadius: 6)
                .fill(active ? Color.cPanelRaised : (hover ? Color.cSidebarSelected : Color.cHover))
                .shadow(color: .black.opacity(active ? 0.06 : 0), radius: 0.5, y: 0.5)
        }
        .contentShape(Rectangle())
        .onTapGesture { if let i = app.tabs.firstIndex(where: { $0.id == tab.id }) { app.selectTab(i) } }
        .onHover { hover = $0 }
        .contextMenu { TabMenuItems(tab: tab) }
    }
}

/// Moves the window buttons down into the 42pt strip, where the reference app keeps them.
struct TrafficLights: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView { Probe() }
    func updateNSView(_ nsView: NSView, context: Context) { (nsView as? Probe)?.place() }

    final class Probe: NSView {
        private var observers: [NSObjectProtocol] = []

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            observers.forEach(NotificationCenter.default.removeObserver)
            observers = []
            guard let window else { return }
            let names: [Notification.Name] = [NSWindow.didResizeNotification, NSWindow.didExitFullScreenNotification,
                                              NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification]
            observers = names.map {
                NotificationCenter.default.addObserver(forName: $0, object: window, queue: .main) { [weak self] _ in
                    MainActor.assumeIsolated { self?.place() }
                }
            }
            DispatchQueue.main.async { self.place() }
        }

        func place() {
            guard let window, !window.styleMask.contains(.fullScreen),
                  let close = window.standardWindowButton(.closeButton),
                  let titlebar = close.superview, let container = titlebar.superview else { return }
            let h = Tokens.topStripHeight
            container.frame = NSRect(x: 0, y: window.frame.height - h, width: window.frame.width, height: h)
            titlebar.frame = container.bounds
            for (i, kind) in [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton].enumerated() {
                guard let b = window.standardWindowButton(kind) else { continue }
                b.setFrameOrigin(NSPoint(x: 24 - b.frame.width / 2 + CGFloat(i) * 23, y: (h - b.frame.height) / 2))
            }
        }
    }
}

// MARK: - Sidebar

/// The window's left column: the app sidebar, or while Settings is open the settings section
/// list in its place, with "Back to workspace" leading to the page Settings was opened from (round 2).
struct AppSidebar: View {
    @Environment(AppModel.self) private var app
    /// The last place outside Settings, where "Back to workspace" returns.
    @State private var returnTo: Destination?

    var body: some View {
        Group {
            if case .settings(let page) = app.destination {
                VStack(alignment: .leading, spacing: 0) {
                    Color.clear.frame(height: 4)
                    SettingsSectionList(page: page, back: { app.go(returnTo ?? .myIssues) })
                }
            } else {
                Sidebar(account: app.pinnedTabsKey).id(app.pinnedTabsKey)
            }
        }
        .onChange(of: app.destination, initial: true) { _, d in
            if case .settings = d { return }
            returnTo = d
        }
    }
}

struct Sidebar: View {
    @Environment(AppModel.self) private var app
    @State private var options: SidebarOptions

    init(account: String) {
        _options = State(initialValue: SidebarOptions(account: account))
    }

    @State private var collapsedTeams: Set<String> = []
    @State private var workspaceOpen = true
    @State private var teamsOpen = true

    var body: some View {
        let ws = app.workspace
        // Scrolls once favorites and teams outgrow the window, instead of pushing the window's
        // top strip out of view.
        ScrollView(.vertical) {
        VStack(alignment: .leading, spacing: 1) {
            workspaceRow
                .padding(.bottom, 8)
                .task(id: "\(app.workspace.meId ?? "")|\(app.workspace.me?.role ?? "")") { app.recheckPlaceAccess(); await app.memberAdmin.refresh(app); await InitiativeUI.shared.refresh(app); await AutomationsUI.shared.load(app); await PulseUI.shared.refresh(app) }

            SidebarRows(rows: app.personalSidebar, options: options)
            sectionHeader("Workspace", open: workspaceOpen) { workspaceOpen.toggle() }
                .contextMenu {
                    ForEach(options.ordered(app.workspaceSidebar).filter { options.visibility($0, ws) == .more }) { row in
                        Button(row.title) { app.go(row.destination) }
                    }
                    Divider()
                    Button("Customize sidebar…") { options.customize() }
                }
            if workspaceOpen { SidebarRows(rows: app.workspaceSidebar, options: options) }

            FavoritesSidebarSection()
            sectionHeader("Your teams", open: teamsOpen) { teamsOpen.toggle() }
                .contextMenu {
                    Button("Expand all teams") { teamsOpen = true; collapsedTeams.removeAll() }
                    Button("Collapse all teams") { collapsedTeams = Set(SubTeams.sidebarRows(ws).map { $0.team.id }) }
                    if MemberRules.seesWorkspaceWide(ws.me) { Button("Explore teams") { app.go(.settings(.teams)) } }
                    Button("Customize sidebar…") { options.customize() }
                }
            if teamsOpen {
                // Sub-teams sit under their parent, one step in per level (SubTeams.swift, TEAM-18).
                ForEach(SubTeams.sidebarRows(ws), id: \.team.id) { row in
                    teamItems(row.team, depth: row.depth)
                }
                if MemberRules.seesWorkspaceWide(ws.me) {
                    let explore = SidebarEntry(key: "teams", title: "Explore teams", destination: .settings(.teams))
                    SidebarItem(title: explore.title, glyph: explore.icon, selected: false) { app.go(explore.destination) }
                        .contextMenu { SidebarLinks(row: explore) }
                }
            }
            // A team I am not in, while I look at it (TEAM-12). Gone once I navigate away.
            if let browsing = TeamRules.browsing(ws, teamId: app.destination.teamId) {
                sectionHeader("Browsing", open: true) {}
                teamItems(browsing)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 12)
        }
        .scrollIndicators(.never)
        .sheet(isPresented: $options.customizing) { SidebarEditor(options: options).environment(app) }
        .alert("Discard all drafts?", isPresented: Binding(
            get: { !options.draftsToDiscard.isEmpty },
            set: { if !$0 { options.draftsToDiscard = [:] } }
        ), presenting: options.draftsToDiscard) { snapshot in
            Button("Cancel", role: .cancel) {}
            Button("Discard all", role: .destructive) {
                // Keep drafts created or changed while the confirmation was open.
                for draft in ws.myDrafts where snapshot[draft.id] == draft.updatedAt {
                    ws.deleteDraft(draft.id)
                }
            }
        } message: { _ in
            Text("This removes your issue drafts and unsent comments from all your devices.")
        }
        // Automation's `sidebar-fold` (Automation+SubTeams.swift): fold teams and the Workspace section.
        .onChange(of: SubTeamsUI.shared.sidebarFold) { _, fold in
            guard let fold else { return }
            collapsedTeams = fold.teams
            workspaceOpen = !fold.workspace
            SubTeamsUI.shared.sidebarFold = nil
        }
    }

    private var workspaceRow: some View {
        HStack(spacing: 4) {
            Menu {
                Button("Customize sidebar…") { options.customize() }
                Button("Settings") { app.go(.settings(SettingsPage.home(app.workspace.me))) }  // guests: Preferences (MEM-13)
                if app.workspace.me?.isAdmin == true { Button("Workspace settings") { app.go(.settings(.workspace)) } }
                if MemberRules.seesWorkspaceWide(app.workspace.me) { Button("Integrations") { app.go(.settings(.integrations)) } }
                if MemberRules.may("create_teams", me: app.workspace.me, permissions: app.memberAdmin.permissions) {
                    Button("New team…") { app.settingsCommand = .newTeam; app.go(.settings(.teams)) }
                }
                Divider()
                // TEAM-07, SEC-06: every signed-in workspace, switched without signing in (WorkspaceSwitcher.swift).
                Menu("Switch workspace") {
                    if let notice = app.accountNotice { Text(notice) }
                    ForEach(app.accounts.switcherRows) { row in
                        Toggle(isOn: Binding(get: { row.active }, set: { _ in app.switchAccount(row.id) })) {
                            Text(row.title + "  ·  " + row.subtitle)
                        }
                    }
                    Divider()
                    Button("Add a workspace…") { app.startAddingAccount() }
                    Text("O then W").font(.inter(11))
                }
                Divider()
                Button("Log out") { app.signOut() }
            } label: {
                HStack(spacing: 7) {
                    WorkspaceLogo(info: app.workspace.info, size: 18)  // WorkspaceSettingsViews.swift
                    Text(app.workspace.info?.name ?? "Tangent").font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    Glyph(name: "chevron-down", size: 12).foregroundStyle(Color.cText2)
                }
                .padding(.horizontal, 6).frame(height: 28).contentShape(Rectangle())
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
            Spacer(minLength: 2)
            StripButton(glyph: "ribbon.search", help: "Search (/)") { app.go(.search) }
            Button { app.startNewIssue() } label: {
                Glyph(name: "ribbon.new-issue", size: 14).foregroundStyle(Color.cText)
                    .frame(width: 28, height: 28)
                    .background(Color.cPanelRaised, in: Circle())
                    .overlay(Circle().strokeBorder(Color.cBorder, lineWidth: 1))
                    .shadow(color: .black.opacity(0.04), radius: 0.5, y: 0.5)
                    .contentShape(Circle())
            }
            .buttonStyle(.plain).help("New issue (C)")
        }
        .padding(.leading, 0).padding(.trailing, 0)
        .frame(height: Tokens.headerHeight)
        // The header's drawn width, for the automation's layout check (`syncing`).
        .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: {
            DesktopShellUI.shared.sidebarHeaderWidth = $0.width
            DesktopShellUI.shared.sidebarHeaderTop = $0.minY
        }
    }

    private func sectionHeader(_ title: String, open: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                Image(systemName: "triangle.fill").font(.system(size: 5.5)).foregroundStyle(Color.cText3)
                    .rotationEffect(.degrees(open ? 180 : 90))
                Spacer()
            }
            .padding(.horizontal, 8).frame(height: 28).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .padding(.top, 16)
    }

    @ViewBuilder private func teamItems(_ team: Team, depth: Int = 0) -> some View {
        let open = !collapsedTeams.contains(team.id)
        let inset = CGFloat(depth) * 14
        teamRow(team, open: open).padding(.leading, inset)
        if open {
            Group {
                SidebarRows(rows: app.teamSidebar(team), options: options).padding(.leading, 17)
                TeamInitiativesSidebarItem(team: team)
            }
            .padding(.leading, inset)
        }
    }

    private func teamRow(_ team: Team, open: Bool) -> some View {
        TeamSidebarRow(team: team, open: open, options: options) {
            if open { collapsedTeams.insert(team.id) } else { collapsedTeams.remove(team.id) }
        }
    }
}

struct SidebarItem: View {
    @Environment(DesktopContextMenu.self) private var menus: DesktopContextMenu?
    let title: String
    let glyph: String
    let selected: Bool
    /// Drawn in place of the glyph (a team, project or status icon).
    var icon: AnyView? = nil
    /// A count on the right (issues waiting in triage); hidden at 0.
    var count: Int = 0
    var warning: String? = nil
    var badge: SidebarBadge = .count
    /// When set, hovering shows an X that calls it (a favorite's "remove", NAV-01).
    var onRemove: (() -> Void)? = nil
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                if let icon {
                    icon.frame(width: 14, height: 14).foregroundStyle(selected ? Color.cText : Color.cText2)
                } else {
                    Glyph(name: glyph, size: 14).foregroundStyle(selected ? Color.cText : Color.cText2)
                }
                Text(title).font(.inter(13, .medium)).foregroundStyle(selected ? Color.cText : Color.cText2)
                    .lineLimit(1)
                Spacer()
                if let warning {
                    Image(systemName: "exclamationmark.circle.fill")
                        .foregroundStyle(.orange).accessibilityLabel(warning).help(warning)
                } else if let onRemove, hover {
                    Button(action: onRemove) {
                        Image(systemName: "xmark").font(.system(size: 9.5, weight: .semibold)).foregroundStyle(Color.cText3)
                            .frame(width: 16, height: 16).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help("Remove from favorites")
                } else if count > 0 && badge == .dot {
                    Circle().fill(Color.cAccent).frame(width: 7, height: 7).padding(.trailing, 3)
                        .accessibilityLabel("\(count) unread")
                } else if count > 0 && badge == .count {
                    Text(count > 99 ? "99+" : String(count)).font(.inter(11.5, .medium)).foregroundStyle(Color.cText3).monospacedDigit()
                }
            }
            .padding(.horizontal, 8)
            .frame(height: 28)
            .background {
                let shape = RoundedRectangle(cornerRadius: 8)
                if selected { shape.fill(Color.cSidebarSelected) }
                else if let point = menus?.sourcePoint {
                    // Retain the clicked row while the pointer travels into its menu.
                    GeometryReader { proxy in
                        if proxy.frame(in: .global).contains(point) { shape.fill(Color.cSidebarSelected.opacity(0.55)) }
                    }
                } else if hover { shape.fill(Color.cSidebarSelected.opacity(0.55)) }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}

/// The header's star: favorites the open issue or the current page. Filled when it is one.
struct FavoriteStar: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        if app.favoriteHere != nil {
            let on = app.isFavoriteHere
            Button { app.toggleFavoriteHere() } label: {
                Group {
                    if on {
                        Image(systemName: "star.fill").font(.system(size: 13)).foregroundStyle(Color(hexString: "#F2C94C"))
                    } else {
                        Glyph(name: "star", size: 15).foregroundStyle(Color.cText3)
                    }
                }
                .frame(width: 20, height: 20).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(on ? "Remove from favorites" : "Add to favorites")
        }
    }
}

/// A team's row in the sidebar: click to expand, and a "…" menu on hover (also the context menu).
struct TeamSidebarRow: View {
    @Environment(AppModel.self) private var app
    let team: Team
    let open: Bool
    let options: SidebarOptions
    let toggle: () -> Void
    @State private var hover = false

    var body: some View {
        HStack(spacing: 0) {
            Button(action: toggle) {
                HStack(spacing: 7) {
                    TeamIcon(team: team, size: 16)
                    Text(team.name).font(.inter(13, .medium)).foregroundStyle(Color.cText2).lineLimit(1).help(team.name)
                    if team.isPrivate { PrivateTeamMark() }
                    Image(systemName: "triangle.fill").font(.system(size: 5.5)).foregroundStyle(Color.cText3)
                        .rotationEffect(.degrees(open ? 180 : 90))
                    Spacer()
                }
                .padding(.leading, 7).frame(height: 28).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            Menu { TeamMenuItems(team: team, options: options) } label: {
                Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText2)
                    .frame(width: 24, height: 24).contentShape(Rectangle())
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .opacity(hover || app.teamMenuOpen == team.id ? 1 : 0)
            .help("Team options")
            .padding(.trailing, 4)
        }
        .background(hover ? Color.cSidebarSelected.opacity(0.55) : .clear, in: RoundedRectangle(cornerRadius: 6))
        .onHover { hover = $0 }
        .contextMenu { TeamMenuItems(team: team, options: options) }
    }
}

/// The per-team menu: the same items from the "…" button and the context menu.
struct TeamMenuItems: View {
    @Environment(AppModel.self) private var app
    let team: Team
    let options: SidebarOptions

    var body: some View {
        let ws = app.workspace
        Button("New issue") { app.startNewIssue(teamId: team.id) }
        Button(ws.favorite(.team, team.id) == nil ? "Add to favorites" : "Remove from favorites") {
            ws.toggleFavorite(.team, team.id)
        }
        Divider()
        if ws.triageEnabled(team.id) { Button("Triage") { app.go(.triage(team.id)) } }
        if team.cyclesEnabled { Button("Cycles") { app.go(.cycles(team.id)) } }
        Button("Projects") { app.go(.projects(team.id)) }
        TeamInitiativesMenuItem(team: team)
        Button("Views") { app.go(.views(team.id)) }
        if AutomationsUI.shared.settings.allows(team.id) { Button("Automations") { app.go(.automations(team.id)) } }
        Button("Archive") { app.openArchive(team.id) }
        Divider()
        Button("Customize sidebar…") { options.customize(team.id) }
        Button("Team settings") { app.go(.settings(.team(team.id))) }
        Button("Copy team key") { app.copy(team.key) }
        SidebarLinks(row: SidebarEntry(key: "overview", title: "Overview", destination: .teamHome(team.id)))
    }
}

struct TeamIcon: View {
    let team: Team
    var size: CGFloat = 16
    var body: some View {
        RoundedRectangle(cornerRadius: size * 0.25).fill(Color(hexString: team.color)).frame(width: size, height: size)
            .overlay(Text(String(team.name.prefix(1))).font(.inter(size * 0.62, .semibold)).foregroundStyle(.white))
    }
}

// MARK: - Content panel

struct ContentPanel: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        VStack(spacing: 0) {
            if app.destination != .inbox || app.openIssueId != nil {
                HeaderBar()
                    .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).offset(y: Tokens.hairline) }
                    .zIndex(1)
            }
            if let open = app.openIssueId {
                IssueDetailView(issueId: open)
            } else if case .project(let id) = app.destination, app.projectTab == .overview {
                ViewBar()
                HStack(spacing: 0) {
                    ProjectOverview(projectId: id)
                    // The details sidebar (⌘I): properties, resources and the progress graph.
                    if ProjectPageUI.shared.sidebar { ProjectDetailsSidebar(projectId: id) }
                }
            } else if case .project(let id) = app.destination, app.projectTab == .updates {
                ViewBar()
                ProjectUpdatesPage(projectId: id)
            } else if case .project(let id) = app.destination, app.projectTab == .requests {
                ViewBar()
                ProjectRequestsPage(projectId: id)  // CustomerViews.swift
            } else if case .search = app.destination, app.searchKind != .issues {
                SearchField()
                ViewBar()
                SearchResults(kind: app.searchKind)
            } else if app.destination.isList {
                if case .search = app.destination { SearchField().zIndex(2) }
                if case .cycle(let id) = app.destination {
                    // The cycle's dates and figures sit in the view bar (CycleViews.swift).
                    ViewBar { CycleBarDetails(cycleId: id) } trailing: { CycleBarFigures(cycleId: id) }
                    CycleSummary(cycleId: id)
                } else if case .release(let id) = app.destination {
                    // The release's stage, version and commit sit in the view bar (ReleaseViews.swift).
                    ViewBar { ReleaseBarDetails(releaseId: id) } trailing: { ReleaseBarActions(releaseId: id) }
                    ReleaseSummary(releaseId: id)
                } else {
                    ViewBar()
                }
                if case .project(let id) = app.destination { ProjectTeamTabs(projectId: id) }
                if AIFilterUI.shared.isOpen(app) { AIFilterBar() }  // VIEW-38 (AIAgentsViews.swift)
                if !app.viewFilter.isEmpty { FilterChips() }
                if let pick = InsightsUI.shared.activePick(app) { InsightPickBar(pick: pick) }
                if let note = app.linkNotice { LinkNotice(text: note) }
                let sections = app.sections
                if case .search = app.destination {
                    ArchiveReadStatus(request: .search(SearchText.withoutMention(app.searchQuery)))
                    SearchCapNote()
                }
                HStack(spacing: 0) {
                Group {
                    if sections.isEmpty, case .search = app.destination, app.searchShowsRecents {
                        SearchRecentsView()
                    } else if sections.isEmpty {
                        EmptyList()
                    } else if app.display.layout == .board {
                        BoardView(sections: sections)
                    } else {
                        IssueTableView(sections: sections, dataVersion: app.sectionsVersion, fields: RowFields(app.display),
                                       focusedId: app.focusedIssueId, selection: app.selection)
                            // The first band sits flush under the view bar, as in the reference: the group
                            // row's 2pt top inset tucks under it.
                            .padding(.top, -2)
                    }
                }
                .overlay(alignment: .bottom) {
                    if !app.selection.isEmpty { SelectionBar().padding(.bottom, 18).transition(.move(edge: .bottom).combined(with: .opacity)) }
                }
                .animation(.easeOut(duration: 0.16), value: app.selection.isEmpty)
                    // A project's milestones beside its issues: drop issues on one to move them in.
                    if case .project(let id) = app.destination, !app.workspace.milestones(of: id).isEmpty { ProjectMilestoneRail(projectId: id) }
                    // Insights take the right-hand side while open; the details sidebars come back when they close.
                    let insights = InsightsUI.shared.open && InsightsUI.supports(app)
                    if case .project(let id) = app.destination, ProjectPageUI.shared.sidebar, !insights { ProjectDetailsSidebar(projectId: id) }
                    // A cycle's details beside its issues (⌘I).
                    if case .cycle(let id) = app.destination, CycleUI.shared.sidebar, !insights { CycleSidebar(cycleId: id) }
                    // A saved view's summary (⌘I): its issues by assignee, label or project.
                    if case .view = app.destination, app.viewSummaryOpen, !insights { ViewSummarySidebar() }
                    // Insights (⇧⌘I): charts of the issues this view's filters select.
                    if InsightsUI.shared.open, !InsightsUI.shared.fullScreen, InsightsUI.supports(app) { InsightsPanel() }
                    if app.boardUI.peekIssueId != nil { PeekPane() }
                }
                .overlay { if InsightsUI.shared.open, InsightsUI.shared.fullScreen, InsightsUI.supports(app) { InsightsPanel(full: true) } }
                .animation(.easeOut(duration: 0.14), value: app.boardUI.peekIssueId)
            } else {
                switch app.destination {
                case .inbox: InboxPage()
                case .cycles(let id): CyclesPage(teamId: id)
                case .projects(let id):
                    HStack(spacing: 0) {
                        ProjectsPage(teamId: id)
                        if app.boardUI.peekProjectId != nil {
                            PeekPane()
                        } else if ProjectSummaryUI.shared.open, ProjectSummaryUI.supports(app) {
                            ProjectViewSummarySidebar()
                        }
                    }
                case .views(let id): ViewsPage(teamId: id)
                case .settings(let page): SettingsPageView(page: page)
                case .drafts: DraftsPage()
                // Guests never see initiatives: a restored Initiatives page sends them to My issues.
                case .initiatives: InitiativesPage().modifier(InitiativesGuestGuard())
                case .initiative(let id): InitiativePage(initiativeId: id).modifier(InitiativesGuestGuard())
                case .documents: DocumentsPage()
                case .document(let id):
                    DocumentPage(documentId: id)
                        .overlay { DocumentSharingOverlay(documentId: id) }
                case .archive(let id): ArchivePage(teamId: id)
                case .automations(let id): AutomationsPage(teamId: id)
                case .automation(let id): AutomationPage(automationId: id)
                case .customers: CustomersPage()
                case .customer(let id): CustomerPage(customerId: id)
                case .releases: ReleasesPage()
                case .pipeline(let id): PipelinePage(pipelineId: id)
                case .teamHome(let id): TeamHomePage(teamId: id)
                case .home: WorkspaceHomePage()
                case .linearFeed:
                    if let account = app.accounts.activeId { LinearFeedPage(account: account).id(account) }
                case .agentWork: AgentWorkPage().id(app.sync.config?.token)
                case .activity: AgentActivityScreen()
                case .reviews: ReviewsPage()
                case .pulse: PulsePage()  // PulseViews.swift
                case .dashboard(let id): DashboardPage(dashboardId: id)  // DashboardViews.swift
                default: NotBuiltView(destination: app.destination)
                }
            }
        }
        // A pull request's view covers the panel until it closes (PRDetailViews.swift).
        .overlay { if let pr = PRDetailUI.shared.ref { PRDetailPage(ref: pr) } }
        .clipShape(RoundedRectangle(cornerRadius: Tokens.panelRadius))
    }
}

/// An honest placeholder for a page Tangent does not have yet, pointing at its ledger entry.
struct NotBuiltView: View {
    let destination: Destination

    var body: some View {
        let (name, id): (String, String) = switch destination {
        case .inbox: ("Inbox", "INBOX-01")
        case .cycles: ("Cycles", "CYC-01")
        case .projects: ("Projects", "PROJ-01")
        case .views: ("Views", "VIEW-01")
        default: ("This page", "")
        }
        VStack(spacing: 10) {
            Spacer()
            Glyph(name: destination.glyph, size: 28).foregroundStyle(Color.cText3)
            Text("\(name) isn't built yet").font(.inter(14, .medium)).foregroundStyle(Color.cText)
            Text("Planned as \(id)").font(.inter(13)).foregroundStyle(Color.cText3)
            Spacer()
        }
        .frame(maxWidth: .infinity)
    }
}

struct EmptyList: View {
    @Environment(AppModel.self) private var app
    var body: some View {
        if app.workspace.isEmpty, app.sync.status != .live {
            VStack(spacing: 10) {
                Spacer()
                ProgressView().controlSize(.small)
                Text("Loading workspace…").font(.inter(13)).foregroundStyle(Color.cText3)
                Spacer()
            }
            .frame(maxWidth: .infinity)
        } else if case .search = app.destination {
            PageEmpty(glyph: "search", title: app.searchQuery.isEmpty ? "Search issues" : "No matching issues",
                      detail: app.searchQuery.isEmpty ? "Type an identifier like TNG-12, or words from a title." : "Try fewer words or another spelling.",
                      art: .search)
        } else if !app.viewFilter.isEmpty {
            PageEmpty(glyph: "list-filter", title: "No issues match these filters",
                      detail: "Nothing in this list matches every filter. Clear them to see all of its issues again.",
                      art: .filtered, actionTitle: "Clear filters") { app.viewFilter = ViewFilter() }
        } else if case .cycle(let id) = app.destination, let cycle = app.workspace.cycles[id],
                  cycle.archivedAt != nil || cycle.completedAt != nil {
            PageEmpty(glyph: "rotate-ccw", title: "No issues in this cycle",
                      detail: "This cycle ended with nothing in it. Its details still show its dates and history.",
                      art: .cycles, actionTitle: CycleUI.shared.sidebar ? nil : "Show cycle details") { CycleUI.shared.sidebar = true }
        } else if case .triage(let teamId) = app.destination {
            PageEmpty(glyph: "triage", title: "Triage",
                      detail: "New issues from integrations, forms and other teams land here first, to be accepted, merged or declined before they join the team's work.",
                      art: .triage, footer: AnyView(TriageDutyLine(teamId: teamId)))
        } else {
            let (title, detail) = emptyCopy
            PageEmpty(glyph: "copy", title: title, detail: detail, art: .issues, shortcut: "C",
                      actionTitle: "New issue") { app.startNewIssue() }
        }
    }

    /// The page's own name as the title, as on every illustrated empty page.
    private var emptyCopy: (String, String) {
        switch app.destination {
        case .team:
            ("Issues", "Bugs, tasks and ideas for this team are tracked here as issues. Write the first one to get started.")
        case .myIssues:
            ("My issues", "Issues assigned to you, created by you or that you subscribe to collect here, across every team.")
        case .project:
            ("Project issues", "Issues added to this project show up here, from every team that works on it.")
        default:
            (app.title.isEmpty ? "Issues" : app.title, "Issues that belong on this page show up here.")
        }
    }
}

/// First panel row: breadcrumb (team › page, or page › issue) with a star, and
/// "New issue" on the right.
struct HeaderBar: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        if case .settings(let page) = app.destination, app.openIssueId == nil {
            settingsHeader(page)
        } else {
            pageHeader
        }
    }

    /// Settings: "Settings › page", without favorites or New issue.
    private func settingsHeader(_ page: SettingsPage) -> some View {
        HStack(spacing: 8) {
            Glyph(name: "ribbon.settings", size: 15).foregroundStyle(Color.cText2)
            Button { app.go(.settings(.teams)) } label: { Text("Settings").font(.inter(13.5, .medium)).foregroundStyle(Color.cText2) }
                .buttonStyle(.plain)
            chevron
            if case .team(let id) = page, let team = app.workspace.teams[id] { TeamIcon(team: team, size: 16) }
            Text(app.title).font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
            Spacer()
        }
        .padding(.leading, 18).padding(.trailing, 11)
        .frame(height: Tokens.headerHeight)
    }

    private var pageHeader: some View {
        let ws = app.workspace
        return HStack(spacing: 8) {
            if let open = app.openIssueId, let issue = ws.issues[open] {
                issueCrumbs(issue)
            } else if app.destination == .documents {
                DocumentsHeader()
            } else {
                pageCrumbs
            }
            if app.destination == .documents && app.openIssueId == nil {
                NewDocumentButton()
            } else if case .document(let id) = app.destination, app.openIssueId == nil {
                DocumentHeaderActions(documentId: id)
            } else if case .cycles(let id) = app.destination, app.openIssueId == nil {
                CycleControls(teamId: id)
            } else if app.destination == .linearFeed && app.openIssueId == nil {
                Label("Linear", systemImage: "link").font(.inter(12)).foregroundStyle(Color.cText2).padding(.trailing, 8)
            } else {
                Button { app.startNewIssue() } label: {
                    HStack(spacing: 6) {
                        Glyph(name: "ribbon.new-issue", size: 15)
                        Text("New issue").font(.inter(13.5))
                    }
                    .foregroundStyle(Color.cText2)
                    .padding(.horizontal, 8).frame(height: 28)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain).help("New issue (C)")
            }
        }
        .padding(.leading, 18).padding(.trailing, 11)
        .frame(height: Tokens.headerHeight)
    }

    /// An open issue: its own team, the page it was opened from only when that page is the same
    /// team's, then the issue (HeaderCrumbs.issueTrail). Opened from Settings › Asks, another
    /// team's list or the team's own home, it reads "Team › KEY-n".
    @ViewBuilder private func issueCrumbs(_ issue: Issue) -> some View {
        let ws = app.workspace
        let team = ws.teams[issue.teamId]
        let trail = Self.issueTrail(app, issue)
        if let team {
            TeamIcon(team: team, size: 16)
            Button {
                app.closeIssue()
                if trail.page == nil, !team.sharedOnly { app.go(.team(team.id)) }
            } label: {
                Text(team.name).font(.inter(13.5, .medium)).foregroundStyle(trail.page == nil ? Color.cText2 : Color.cText)
            }
            .buttonStyle(.plain)
            chevron
        }
        if let page = trail.page {
            Button { app.closeIssue() } label: {
                Text(page).font(.inter(13.5, .medium)).foregroundStyle(Color.cText2)
            }.buttonStyle(.plain)
            chevron
        }
        Text(ws.identifier(issue)).font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
        Text(issue.title).font(.inter(13.5)).foregroundStyle(Color.cText2).lineLimit(1)
        FavoriteStar().padding(.leading, 2)
        IssueLifecycleMenu(issueId: issue.id)
        Spacer()
        let ids = app.visibleIssueIds
        if let i = ids.firstIndex(of: issue.id) {
            Text("\(i + 1) / \(ids.count)").font(.inter(12.5)).foregroundStyle(Color.cText3).monospacedDigit()
        }
    }

    /// A page with no issue open: team › page, list › item, or the page's glyph and title.
    @ViewBuilder private var pageCrumbs: some View {
        let ws = app.workspace
            if let team = app.destination.teamId.flatMap({ ws.teams[$0] }) {
                // A team home is the team itself: its name shows once (HeaderCrumbs).
                let isHome = { if case .teamHome = app.destination { true } else { false } }()
                if let name = HeaderCrumbs.teamCrumb(teamName: team.name, isTeamHome: isHome && app.openIssueId == nil) {
                    TeamIcon(team: team, size: 16)
                    Text(name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
                    chevron
                } else {
                    TeamIcon(team: team, size: 16)
                }
            } else if let (parent, back) = parentPage {
                if let team = back.teamId.flatMap({ ws.teams[$0] }) {
                    TeamIcon(team: team, size: 16)
                    Text(team.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
                    chevron
                }
                Button { app.go(back) } label: { Text(parent).font(.inter(13.5, .medium)).foregroundStyle(Color.cText2) }.buttonStyle(.plain)
                chevron
            } else if app.destination != .myIssues && app.destination != .projects(nil) {
                Glyph(name: app.destination.glyph, size: 15).foregroundStyle(Color.cText2)
            }
            if case .document(let id) = app.destination {
                ForEach(ws.ancestors(ofDocument: id)) { parent in
                    Button(parent.title.isEmpty ? "Untitled" : parent.title) { app.go(.document(parent.id)) }
                        .buttonStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText2)
                        .lineLimit(1).frame(maxWidth: 160, alignment: .leading)
                    chevron
                }
            }
            Text(app.destination == .myIssues ? "Issues" : app.title).font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
                .lineLimit(1)
            if app.destination != .myIssues && app.destination != .projects(nil) {
                FavoriteStar().padding(.leading, 6)
            }
            Spacer()
    }

    private var chevron: some View {
        Glyph(name: "chevron-right", size: 12).foregroundStyle(Color.cText3)
    }

    /// The open issue's crumbs (also read by the `issue-crumbs` automation verb).
    static func issueTrail(_ app: AppModel, _ issue: Issue) -> HeaderCrumbs.IssueTrail {
        HeaderCrumbs.issueTrail(issueTeamId: issue.teamId, teamName: app.workspace.teams[issue.teamId]?.name ?? "",
                                pageTeamId: app.destination.teamId ?? parentPage(app)?.1.teamId, pageTitle: app.title)
    }

    private var parentPage: (String, Destination)? { Self.parentPage(app) }

    /// For a single cycle, project or view: the list page it belongs to.
    static func parentPage(_ app: AppModel) -> (String, Destination)? {
        let ws = app.workspace
        switch app.destination {
        case .cycle(let id): return ("Cycles", .cycles(ws.cycles[id]?.teamId ?? ""))
        case .project: return ("Projects", .projects(nil))
        case .initiative: return ("Initiatives", .initiatives)
        case .customer: return ("Customers", .customers)
        case .document: return ("Documents", .documents)
        case .automation(let id): return ("Automations", .automations(ws.automation(id)?.teamId))
        case .pipeline: return ("Releases", .releases)
        case .release(let id): return (ws.releases[id].flatMap { ws.releasePipelines[$0.pipelineId]?.name } ?? "Releases", ws.releases[id].map { .pipeline($0.pipelineId) } ?? .releases)
        case .view(let id): return ("Views", .views(ws.views[id]?.teamId))
        case .label: return ("Labels", .settings(.labels))
        case .issueList: return ("Linked issues", .myIssues)
        case .dashboard(let id): return ("Dashboards", .views(ws.dashboards[id]?.teamId))
        default: return nil
        }
    }
}

/// Second panel row: view tabs as pills on the left, filter and display controls on the right.
/// The row under the header: a page's tabs on the left and its list controls on the right. A
/// page can put its own details in it (round 2): `leading` after the tabs (a cycle's dates, a
/// release's stage and version) and `trailing` before the list controls (a cycle's scope), so
/// they don't need a second row under an empty bar.
struct ViewBar<Leading: View, Trailing: View>: View {
    @Environment(AppModel.self) private var app
    private let leading: Leading
    private let trailing: Trailing

    init(@ViewBuilder leading: () -> Leading, @ViewBuilder trailing: () -> Trailing) {
        self.leading = leading()
        self.trailing = trailing()
    }

    var body: some View {
        @Bindable var app = app
        HStack(spacing: 8) {
            switch app.destination {
            case .myIssues:
                ForEach(MyIssuesTab.visible(app.workspace), id: \.self) { tab in
                    Pill(label: tab.title, on: app.myTab == tab) { app.setMyTab(tab) }
                }
            case .team(let teamId):
                ForEach([(IssueFilter.Scope.active, "Active"), (.backlog, "Backlog"), (.all, "All issues")], id: \.0) { scope, label in
                    Pill(label: label, on: app.scope == scope) { app.scope = scope }
                }
                TeamViewTabs(teamId: teamId)
            case .view(let id) where app.workspace.views[id]?.isTeamTab == true || app.workspace.views[id]?.isPersonalTeamTab == true:
                // A team's pinned view keeps the team's tabs beside it (VIEW-10).
                let teamId = app.workspace.views[id]?.teamId ?? ""
                ForEach([(IssueFilter.Scope.active, "Active"), (.backlog, "Backlog"), (.all, "All issues")], id: \.0) { scope, label in
                    Pill(label: label, on: false) { app.go(.team(teamId)); app.scope = scope }
                }
                TeamViewTabs(teamId: teamId)
            case .project(let id):
                // The Requests tab shows once the project has a customer request (CUST-09).
                ForEach(ProjectTab.allCases.filter { $0 != .requests || (app.workspace.customersEnabled && !app.workspace.requests(onProject: id).isEmpty) }, id: \.self) { tab in
                    Pill(label: tab.title, on: app.projectTab == tab && (tab != .issues || app.projectViewId == nil)) {
                        app.projectTab = tab; app.projectViewId = nil
                    }
                }
                ProjectViewTabs(projectId: id)
            case .label(let id):
                LabelPageHeader(labelId: id, inline: true)
            case .user(let id): HStack(spacing: 8) { UserProfileHeader(userId: id); MemberStateBadge(userId: id) }.padding(.leading, 6)  // MemberAdmin.swift (MEM-04)
            case .archive: Text("Archived issues").font(.inter(13)).foregroundStyle(Color.cText3).padding(.leading, 6)
            case .documents:
                ForEach(DocumentsTab.allCases.filter { $0 != .workspace || DocumentsUI.shared.tab == .workspace }, id: \.self) { tab in
                    Pill(label: tab.title, on: DocumentsUI.shared.tab == tab) { DocumentsUI.shared.tab = tab }
                }
            case .search:
                ForEach(SearchKind.allCases, id: \.self) { kind in
                    Pill(label: searchLabel(kind), on: app.searchKind == kind) { app.searchKind = kind }
                }
            default:
                EmptyView()
            }
            leading
            Spacer(minLength: 8)
            trailing
            if case .view(let id) = app.destination { SavedViewControls(viewId: id) }
            if case .project = app.destination, app.projectTab == .issues, let v = app.projectViewId { SavedViewControls(viewId: v) }
            if case .project = app.destination, app.projectTab != .updates { ProjectSidebarToggle() }
            if case .documents = app.destination {}
            else if case .document = app.destination {}
            else if case .project = app.destination, app.projectTab != .issues {}
            else if case .search = app.destination, app.searchKind != .issues {}
            else {
                if case .search = app.destination { SearchSortMenu() }
                listControls
            }
        }
        .padding(.leading, Tokens.panelInset).padding(.trailing, 8)
        .frame(height: Tokens.headerHeight)
    }

    /// "Projects 2": a tab title with its result count once there is a query.
    private func searchLabel(_ kind: SearchKind) -> String {
        let q = app.searchQuery
        guard !q.trimmingCharacters(in: .whitespaces).isEmpty else { return kind.title }
        let ws = app.workspace
        // Issues: the total the page's own search counted (every match, past the 500 shown).
        let n = switch kind {
        case .issues: app.searchIssueTotal
        case .projects: ws.searchProjects(q, limit: .max).count
        case .views: ws.searchViews(q, limit: .max).count
        case .documents: ws.searchDocuments(q, limit: .max).count
        }
        return "\(kind.title) \(n)"
    }

    @ViewBuilder private var listControls: some View {
        @Bindable var app = app
        HStack(spacing: 5) {
            if app.boardUI.find != nil { FindInViewField().padding(.trailing, 3) }
            if InsightsUI.supports(app) {
                Button { InsightsUI.shared.toggle(app) } label: { RoundFace(glyph: "chart-no-axes-column", on: InsightsUI.shared.open) }
                    .buttonStyle(.plain).help("Insights (⇧⌘I)")
            }
            Button { app.filterPanelOpen.toggle() } label: {
                RoundFace(glyph: "list-filter", on: !app.viewFilter.isEmpty)
            }
            .buttonStyle(.plain).help("Filter (F)")
            .popover(isPresented: $app.filterPanelOpen, arrowEdge: .bottom) { FilterPanel().environment(app) }
            Button { app.displayPanelOpen.toggle() } label: {
                RoundFace(glyph: app.display.layout == .board ? "ribbon.board" : "sliders-horizontal",
                          on: app.display != app.defaultDisplay(app.viewKey))
            }
            .buttonStyle(.plain).help("Display options (⇧V) · Toggle board (⌘B)")
            .popover(isPresented: $app.displayPanelOpen, arrowEdge: .bottom) { DisplayPanel().environment(app) }
        }
        .popover(isPresented: $app.filterBuilderOpen, arrowEdge: .bottom) { FilterBuilder().environment(app) }
    }
}

extension ViewBar where Leading == EmptyView, Trailing == EmptyView {
    init() { self.init(leading: { EmptyView() }, trailing: { EmptyView() }) }
}

extension ViewBar where Trailing == EmptyView {
    init(@ViewBuilder leading: () -> Leading) { self.init(leading: leading, trailing: { EmptyView() }) }
}

/// Search page input, under the header.
struct SearchField: View {
    @Environment(AppModel.self) private var app
    @FocusState private var focused: Bool

    var body: some View {
        @Bindable var app = app
        HStack(spacing: 10) {
            Glyph(name: "ribbon.search", size: 16).foregroundStyle(Color.cText3)
            TextField(app.searchKind == .issues ? "Search issues, or type @ to filter" : "Search \(app.searchKind.rawValue) by name or description", text: $app.searchQuery)
                .textFieldStyle(.plain).font(.inter(15)).focused($focused)
                .onSubmit {
                    // Enter on an "@" token picks the first suggestion (SearchPage.swift).
                    if app.searchKind == .issues, let m = app.searchMentions().first { app.pickMention(m); return }
                    app.submitSearch()
                    if let first = app.visibleIssueIds.first { app.focusedIssueId = first; focused = false }
                }
            if !app.searchQuery.isEmpty {
                Button { app.searchQuery = "" } label: { Glyph(name: "x", size: 14).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
            }
        }
        .padding(.horizontal, Tokens.panelInset + 4).frame(height: 48)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        .overlay(alignment: .topLeading) {
            if app.searchKind == .issues { SearchMentionMenu().offset(x: Tokens.panelInset + 30, y: 44) }
        }
        .onAppear { focused = !AppModel.automated }
    }
}

struct Pill: View {
    let label: String
    let on: Bool
    var personal = false
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 4) {
                if personal { Image(systemName: "lock").font(.system(size: 10)).accessibilityLabel("Only you") }
                Text(label)
            }.font(.inter(12.5, .medium)).foregroundStyle(on ? Color.cText : Color.cText2)
                .padding(.horizontal, 10).frame(height: 28)
                .background(on ? Color.cSidebarSelected.opacity(0.60) : (hover ? Color.cHover : Color.cPanelRaised), in: Capsule())
                .overlay(Capsule().strokeBorder(on ? Color.clear : Color.cBorder, lineWidth: Tokens.hairline))
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}


/// Search results that aren't issues: projects or saved views.
struct SearchResults: View {
    @Environment(AppModel.self) private var app
    let kind: SearchKind

    var body: some View {
        let ws = app.workspace
        let q = app.searchQuery
        Group {
            if q.trimmingCharacters(in: .whitespaces).isEmpty {
                PageEmpty(glyph: "search", title: "Search \(kind.rawValue)", detail: "Type to find \(kind.rawValue) by name or description.")
            } else {
                switch kind {
                case .projects:
                    let found = ws.searchProjects(q)
                    if found.isEmpty { none } else {
                        ScrollView { LazyVStack(spacing: 0) { ProjectListHeader(); ForEach(found) { ProjectListRow(project: $0) } } }
                    }
                case .views:
                    let found = ws.searchViews(q)
                    if found.isEmpty { none } else {
                        ScrollView {
                            LazyVStack(spacing: 0) {
                                ForEach(found) { v in
                                    PageRow(action: { app.go(.view(v.id)) }) {
                                        Glyph(name: "layers", size: 14).foregroundStyle(Color.cText2)
                                        Text(v.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
                                        if let d = v.description, !d.isEmpty {
                                            Text(d).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
                                        }
                                        Spacer()
                                        Text(v.teamId.flatMap { ws.teams[$0]?.name } ?? "Workspace").font(.inter(12.5)).foregroundStyle(Color.cText3)
                                    }
                                }
                            }
                        }
                    }
                case .documents:
                    // Pages by title, then body (DocumentViews.swift).
                    let found = ws.searchDocuments(q)
                    if found.isEmpty { none } else {
                        ScrollView { LazyVStack(spacing: 0) { ForEach(found) { DocumentListRow(document: $0, depth: 0) } } }
                    }
                case .issues:
                    EmptyView()
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
    }

    private var none: some View {
        PageEmpty(glyph: "search", title: "No \(kind.rawValue) match “\(app.searchQuery)”", detail: "Try fewer or different words.")
    }
}


/// A team's views pinned next to its issue tabs (VIEW-10), after All issues, Active and Backlog.
struct TeamViewTabs: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        ForEach(app.workspace.teamTabs(teamId) + app.workspace.personalTeamTabs(teamId, kind: .issues)) { v in
            Pill(label: v.name, on: app.destination == .view(v.id), personal: v.isPersonalTeamTab) { app.go(.view(v.id)) }
                .pointTarget("automation|team-tab|\(v.name)")
                .contextMenu { SavedViewMenuItems(view: v) }
        }
    }
}

/// A link that could not open everything it named, over the list until dismissed.
struct LinkNotice: View {
    @Environment(AppModel.self) private var app
    let text: String

    var body: some View {
        HStack(spacing: 8) {
            Glyph(name: "link", size: 13).foregroundStyle(Color.cText3)
            Text(text).font(.inter(12.5)).foregroundStyle(Color.cText2)
            Spacer()
            Button { app.linkNotice = nil } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
        }
        .padding(.horizontal, Tokens.pageEdge).frame(height: 32)
        .background(Color.cGroupHeader)
    }
}
