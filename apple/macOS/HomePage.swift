import SwiftUI
import TangentKit

// The page behind Home and a team's Overview: widgets in columns, arranged for everyone by an
// admin or a team's owners. What is in them: HomeWidgets.swift, HomeActivityChart.swift and
// HomePins.swift. Layout, numbers and rules: TangentKit/HomePage.swift.

/// What the pages know and what is being arranged.
@MainActor @Observable
final class HomePageUI {
    enum Trouble { case oldServer, failed }

    static let shared = HomePageUI()

    private struct Key: Hashable { var account: String; var home: HomeKind }
    private struct Answer { var at: Date; var took: TimeInterval; var revision: Int; var agents: Int }

    private var summaries: [Key: HomeSummary] = [:]
    private var troubles: [Key: Trouble] = [:]
    @ObservationIgnored private var answers: [Key: Answer] = [:]

    /// The home being arranged and how it will be. Others see it once it is saved.
    private(set) var arranging: HomeKind?
    var draft = HomeLayout.standard
    /// Days or weeks in the activity charts.
    var weekly = false

    func summary(_ app: AppModel, _ home: HomeKind) -> HomeSummary? { summaries[key(app, home)] }
    func trouble(_ app: AppModel, _ home: HomeKind) -> Trouble? { troubles[key(app, home)] }

    /// The last answer from before the app was closed, so that the page opens with numbers.
    func recall(_ app: AppModel, _ home: HomeKind) {
        let key = key(app, home)
        if summaries[key] == nil, let kept = app.workspace.keptHomeSummary(home) { summaries[key] = kept }
    }

    func load(_ app: AppModel, _ home: HomeKind) async {
        let key = key(app, home), began = Date(), revision = app.workspace.revision, agents = app.sync.agentsRevision
        do {
            let new = try await app.sync.homeSummary(home)
            guard !Task.isCancelled else { return }
            if summaries[key] != new { summaries[key] = new }
            troubles[key] = nil
        } catch is CancellationError {
            return
        } catch let e as URLError where e.code == .cancelled {
            return
        } catch {
            guard !Task.isCancelled else { return }
            troubles[key] = error is HomeUnsupported ? .oldServer : .failed
        }
        answers[key] = Answer(at: Date(), took: Date().timeIntervalSince(began), revision: revision, agents: agents)
    }

    func isDue(_ app: AppModel, _ home: HomeKind) -> Bool {
        guard let last = answers[key(app, home)] else { return true }
        return HomeRefresh.isDue(waited: Date().timeIntervalSince(last.at), took: last.took, changed: app.workspace.revision != last.revision || app.sync.agentsRevision != last.agents,
                                 failed: troubles[key(app, home)] != nil, recheck: summaries[key(app, home)]?.agents?.recheckIn)
    }

    private func key(_ app: AppModel, _ home: HomeKind) -> Key { Key(account: "\(app.accounts.activeId ?? "")|\(app.workspace.meId ?? "")", home: home) }

    // MARK: Arranging

    func layout(_ ws: Workspace, _ home: HomeKind) -> HomeLayout { arranging == home ? draft : ws.homeLayout(home) }

    func arrange(_ ws: Workspace, _ home: HomeKind) {
        guard ws.canArrangeHome(home) else { return }
        (draft, arranging) = (ws.homeLayout(home), home)
    }

    func save(_ ws: Workspace) {
        if let home = arranging { ws.setHomeLayout(home, draft) }
        arranging = nil
    }

    func cancel() { arranging = nil }
}

/// The scrolling page: a header, then the widgets.
struct HomeBoard<Header: View>: View {
    @Environment(AppModel.self) private var app
    @Environment(\.scenePhase) private var phase
    @Environment(\.accessibilityReduceMotion) private var still
    let home: HomeKind
    @ViewBuilder let header: Header
    @State private var width: CGFloat = 0

    private struct Watching: Hashable { var home: HomeKind; var account: String?; var on: Bool }
    static var widest: CGFloat { 1120 }

    var body: some View {
        let ui = HomePageUI.shared
        let ws = app.workspace
        let layout = ui.layout(ws, home)
        let arranging = ui.arranging == home
        let summary = ui.summary(app, home)
        VStack(spacing: 0) {
            if arranging { HomeArrangeBar(home: home) }
            ScrollView {
                VStack(alignment: .leading, spacing: 32) {
                    header
                    if let trouble = ui.trouble(app, home), !arranging { note(trouble, stale: summary != nil) }
                    if arranging {
                        HomeArranger(home: home, narrow: narrow)
                    } else {
                        ForEach(layout.rows(narrow: narrow), id: \.self) { row in
                            HStack(alignment: .top, spacing: 40) {
                                ForEach(row, id: \.self) { kind in
                                    HomeWidgetView(kind: kind, home: home, summary: summary, wide: row.count == 1 && !narrow)
                                        .frame(maxWidth: .infinity, alignment: .topLeading)
                                }
                            }
                        }
                        if layout.rows().isEmpty {
                            Text(ws.canArrangeHome(home) ? "This page has no widgets. Choose Customize to add some." : "This page has no widgets yet.")
                                .font(.inter(13)).foregroundStyle(Color.cText2)
                        }
                    }
                }
                .padding(.horizontal, narrow ? 24 : 40).padding(.top, 28).padding(.bottom, 48)
                .frame(maxWidth: Self.widest, alignment: .leading)
                .frame(maxWidth: .infinity)
            }
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        }
        .animation(still ? nil : .easeOut(duration: 0.18), value: arranging)
        .onAppear { ui.recall(app, home) }
        .onChange(of: home) { ui.recall(app, home) }
        .task(id: Watching(home: home, account: app.accounts.activeId, on: phase != .background)) {
            guard phase != .background else { return }
            while !Task.isCancelled {
                if ui.isDue(app, home) { await ui.load(app, home) }
                try? await Task.sleep(for: .seconds(1))
            }
        }
        .onDisappear { if ui.arranging == home { ui.cancel() } }
    }

    private var narrow: Bool { width > 0 && width < 760 }

    private func note(_ trouble: HomePageUI.Trouble, stale: Bool) -> some View {
        Text(trouble == .oldServer ? "This server can't count these numbers yet. It needs an update first."
             : stale ? "Couldn't update the numbers. These are the last ones. Trying again shortly." : "Couldn't load the numbers. Trying again shortly.")
            .font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
    }
}

/// "Customize", for those who may.
struct HomeCustomizeButton: View {
    @Environment(AppModel.self) private var app
    let home: HomeKind

    var body: some View {
        if app.workspace.canArrangeHome(home), HomePageUI.shared.arranging != home {
            BarButton(title: "Customize", glyph: "sliders-horizontal") { HomePageUI.shared.arrange(app.workspace, home) }
                .help("Choose what this page shows for everyone")
        }
    }
}

// MARK: - One widget

/// A widget's title over its content. No card around it: the page is one sheet.
struct HomeWidgetView: View {
    @Environment(AppModel.self) private var app
    let kind: HomeWidgetKind
    let home: HomeKind
    let summary: HomeSummary?
    /// It has the whole row.
    let wide: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                Text(kind.title).font(.inter(14, .semibold)).foregroundStyle(Color.cText).accessibilityAddTraits(.isHeader)
                Spacer(minLength: 8)
                trailing
            }
            .frame(height: 24)
            .padding(.bottom, 6)
            .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
            content
        }
    }

    @ViewBuilder private var trailing: some View {
        switch kind {
        case .activity: HomePeriodSwitch()
        case .contributions: HomeQuietText("Completed, last 30 days")
        case .agents: if MemberRules.seesWorkspaceWide(app.workspace.me) { HomeLink("Open board") { HomeAgents.openBoard(app, home) } }
        case .projects: HomeLink("All projects") { app.go(.projects(home.teamId)) }
        case .topics: HomeQuietText("Last 7 days")
        case .documents:
            HomeLink("All documents") {
                if let t = home.teamId { TeamHomeUI.shared.tabs[t] = .documents } else { app.go(.documents) }
            }
        case .updates: if home == .workspace, MemberRules.seesWorkspaceWide(app.workspace.me) { HomeLink("All updates") { app.go(.pulse) } }
        case .pinned: HomePinsMenu(home: home)
        case .glance: EmptyView()
        }
    }

    @ViewBuilder private var content: some View {
        switch kind {
        case .glance: HomeGlance(home: home, summary: summary)
        case .pinned: HomePins(home: home)
        case .documents: HomeDocuments(home: home, ids: summary?.documents)
        default:
            if let summary {
                switch kind {
                case .activity: HomeActivity(activity: summary.activity, wide: wide)
                case .contributions: HomeContributions(contributions: summary.contributions, home: home, wide: wide)
                case .agents: HomeAgents(board: summary.agents, home: home)
                case .projects: HomeProjects(projects: summary.projects, initiatives: summary.initiatives)
                case .topics: HomeTopics(topics: summary.topics)
                default: HomeUpdates(updates: summary.updates)
                }
            } else {
                // Only the very first time, or on a server without numbers.
                HomeEmpty(HomePageUI.shared.trouble(app, home) == nil ? "Counting…" : "Nothing to show yet.")
            }
        }
    }
}

struct HomeQuietText: View {
    let text: String
    init(_ text: String) { self.text = text }
    var body: some View { Text(text).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1) }
}

struct HomeLink: View {
    let title: String
    let action: () -> Void
    @State private var hover = false
    init(_ title: String, action: @escaping () -> Void) { (self.title, self.action) = (title, action) }

    var body: some View {
        Button(action: action) { Text(title).font(.inter(12.5)).foregroundStyle(hover ? Color.cText : Color.cText2).lineLimit(1).contentShape(Rectangle()) }
            .buttonStyle(.plain).onHover { hover = $0 }
    }
}

struct HomeEmpty: View {
    let text: String
    init(_ text: String) { self.text = text }
    var body: some View {
        Text(text).font(.inter(13)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 6)
    }
}

/// A row that opens something. Its hover fill reaches a little past the text's edge.
struct HomeRow<Content: View>: View {
    var height: CGFloat = 34
    let action: () -> Void
    @ViewBuilder let content: Content
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) { content }
                .frame(maxWidth: .infinity, minHeight: height, alignment: .leading)
                .contentShape(Rectangle())
                .background(hover ? Color.cHover : .clear, in: RoundedRectangle(cornerRadius: 6).inset(by: -6))
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}
