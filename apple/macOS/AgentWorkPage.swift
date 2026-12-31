import SwiftUI
import TangentKit

// Agent work: one live board of everyone's agents. Who works on what, who waits for someone, who
// is idle and what is closed. The server works out the states (server/src/agent_board.rs) and says
// over the sync socket when to look again. What each one thinks right now comes on its own, every
// few seconds, and only while this page is open. Grouping and wording: TangentKit/AgentBoard.swift.

/// The task another page wants to see, such as a notification in the inbox.
@MainActor @Observable
final class AgentWorkUI {
    static let shared = AgentWorkUI()
    var opening: String?
}

@MainActor @Observable
final class AgentBoardUI {
    enum Trouble: Equatable { case oldServer, failed }

    /// What a board answers.
    private struct Asked: Equatable { var account: String; var filter: AgentFilter; var idle: Int?; var closed: Int? }

    static let shared = AgentBoardUI()

    /// Kept between visits, so that the page opens with what was there.
    private(set) var board: AgentBoard?
    private(set) var trouble: Trouble?
    /// My tasks, for opening one at once.
    private(set) var tasks: [AgentWorkItem] = []
    private(set) var isBehind = false
    /// What the agents at work think or do right now. Never saved.
    private(set) var lines: [String: AgentNow.Step] = [:]
    /// Those that had a line since the page was opened: their cards keep the room for it.
    private(set) var hadLine: Set<String> = []
    var grouping = AgentBoardGrouping.status { didSet { if !AppModel.automated { UserDefaults.standard.set(grouping.rawValue, forKey: Self.key) } } }
    /// How many idle and closed cards were asked for. Nil: those of the last day.
    private var idle: Int?
    private var closed: Int?
    /// On screen. Nothing is read while it isn't.
    @ObservationIgnored private var visible = false
    @ObservationIgnored private var shown: Asked?
    @ObservationIgnored private var reading = false
    @ObservationIgnored private var again = false
    @ObservationIgnored private var timer: Task<Void, Never>?
    private static let key = "tangent.agentBoard.grouping"

    private init() {
        if !AppModel.automated, let g = UserDefaults.standard.string(forKey: Self.key).flatMap(AgentBoardGrouping.init) { grouping = g }
    }

    func appear(_ app: AppModel) { visible = true; refresh(app) }
    func disappear() { visible = false; timer?.cancel() }

    /// Asks for the lines, again right after each answer. The server answers when there is something
    /// new, and the computers send what their agents think only while somebody asks.
    func listen(_ app: AppModel) async {
        (lines, hadLine) = ([:], [])
        defer { lines = [:] }
        var (version, failures): (Int?, Int) = (nil, 0)
        while !Task.isCancelled {
            do {
                let new = try await app.sync.agentLines(after: version)
                guard !Task.isCancelled else { return }
                (version, failures) = (new.version, 0)
                hadLine.formUnion(new.lines.keys)
                if new.lines != lines { lines = new.lines }
                // Slow enough to be read.
                try? await Task.sleep(for: .seconds(1.5))
            } catch is AgentBoardUnsupported {
                return
            } catch {
                guard !Task.isCancelled else { return }
                failures += 1
                // What it thought before the connection broke may be long over.
                if failures == 3 { lines = [:] }
                try? await Task.sleep(for: .seconds(min(30, 1 << min(failures, 5))))
            }
        }
    }

    func showMore(_ state: AgentCard.State, _ app: AppModel) {
        let have = board?.column(state).cards.count ?? 0
        if state == .idle { idle = have + 50 } else { closed = have + 50 }
        refresh(app)
    }

    /// Reads the board. While one read is on its way, any number of further calls are one more.
    func refresh(_ app: AppModel) {
        guard visible else { return }
        guard !reading else { again = true; return }
        reading = true
        timer?.cancel()
        Task {
            repeat {
                again = false
                await read(app)
            } while again && visible
            reading = false
            wait(app)
        }
    }

    /// Time alone can change something: an agent that goes quiet becomes idle.
    private func wait(_ app: AppModel) {
        guard visible, trouble != .oldServer else { return }
        let seconds = trouble == .failed ? 10 : board?.recheckIn ?? 300
        timer = Task {
            try? await Task.sleep(for: .seconds(seconds))
            if !Task.isCancelled { refresh(app) }
        }
    }

    private func read(_ app: AppModel) async {
        AgentFilterUI.work.recall(app)
        let account = "\(app.accounts.activeId ?? "")|\(app.workspace.meId ?? "")"
        if let shown, shown.account != account { (board, tasks, self.shown, idle, closed) = (nil, [], nil, nil, nil) }
        let filter = AgentFilterUI.work.filter
        // Another question starts with the latest again.
        if let shown, shown.filter != filter { (idle, closed) = (nil, nil) }
        let asked = Asked(account: account, filter: filter, idle: idle, closed: closed)
        isBehind = shown != nil && shown?.filter != filter
        do {
            let new = try await app.sync.agentBoard(filter, idle: idle, closed: closed)
            guard filter == AgentFilterUI.work.filter, account == "\(app.accounts.activeId ?? "")|\(app.workspace.meId ?? "")" else { again = true; return }
            if new != board { board = new }
            (trouble, shown, isBehind) = (nil, asked, false)
            if new.cards.contains(where: { $0.task != nil }) || AgentWorkUI.shared.opening != nil { await readTasks(app) }
        } catch is AgentBoardUnsupported {
            (trouble, board, isBehind) = (.oldServer, nil, false)
        } catch {
            (trouble, isBehind) = (.failed, false)
        }
    }

    func readTasks(_ app: AppModel) async {
        guard let config = app.sync.config, let rows = try? await AgentAppsAPI.work(config), app.sync.config == config else { return }
        tasks = rows
    }

    func saved(_ item: AgentWorkItem, _ app: AppModel) {
        tasks.removeAll { $0.id == item.id }
        tasks.insert(item, at: 0)
        refresh(app)
    }
}

struct AgentWorkPage: View {
    @Environment(AppModel.self) private var app
    @Environment(\.scenePhase) private var phase
    @State private var composing = false
    @State private var selected: AgentWorkItem?
    @State private var notice: String?

    var body: some View {
        let ui = AgentBoardUI.shared
        let filters = AgentFilterUI.work
        VStack(spacing: 0) {
            if ui.trouble == .oldServer {
                PageBar(tabs: true) { EmptyView() } trailing: { newTask }
                PageEmpty(glyph: "kanban", title: "This server can’t show the board yet", detail: "It needs an update first. You can still give an agent a task.")
            } else {
                AgentFilterBar(ui: filters, prompt: "Search agents and work") {
                    AgentGroupingMenu(ui: ui)
                    newTask
                }
                if let notice { line(notice) }
                else if ui.trouble == .failed { line(ui.board == nil ? "Couldn’t load the board. Trying again shortly." : "Couldn’t update the board. Trying again shortly.") }
                if let board = ui.board, board.isEmpty {
                    if filters.filter.isEmpty {
                        PageEmpty(glyph: "ribbon.agents", title: "No agents yet", detail: "An agent shows up here as soon as it introduces itself, says what it is working on or gets a task.",
                                  actionTitle: "Connect an agent") { app.go(.settings(.agents)) }
                    } else {
                        PageEmpty(glyph: "list-filter", title: "No agent matches", detail: "No agent’s work fits this search and these filters.", actionTitle: "Clear filters") { filters.clear() }
                    }
                } else {
                    AgentBoardColumns(ui: ui, board: ui.board, open: open, close: close).opacity(ui.isBehind ? 0.5 : 1)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .foregroundStyle(Color.cText)
        .sheet(isPresented: $composing) { AgentTaskEditor(item: nil) { ui.saved($0, app) } }
        .sheet(item: $selected) { item in AgentTaskEditor(item: ui.tasks.first { $0.id == item.id } ?? item) { ui.saved($0, app) } }
        .onAppear { ui.appear(app); openAsked() }
        .onDisappear { ui.disappear() }
        .task(id: Listening(account: app.accounts.activeId, on: phase != .background && ui.board != nil)) {
            if phase != .background, ui.board != nil { await ui.listen(app) }
        }
        .onChange(of: app.sync.agentsRevision) { ui.refresh(app) }
        .onChange(of: filters.filter) { ui.refresh(app) }
        .onChange(of: AgentWorkUI.shared.opening) { openAsked() }
    }

    private struct Listening: Hashable { var account: String?; var on: Bool }

    private var newTask: some View { BarButton(title: "New task", glyph: "plus") { composing = true } }

    private func line(_ text: String) -> some View {
        Text(text).font(.inter(12.5)).foregroundStyle(Color.cText2).frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 16).padding(.top, 10)
    }

    /// A task that another page asked for.
    private func openAsked() {
        guard let task = AgentWorkUI.shared.opening else { return }
        AgentWorkUI.shared.opening = nil
        show(task)
    }

    private func show(_ task: String) {
        let ui = AgentBoardUI.shared
        if let known = ui.tasks.first(where: { $0.id == task }) { selected = known; return }
        Task {
            await ui.readTasks(app)
            selected = ui.tasks.first { $0.id == task }
            if selected == nil { notice = "That task isn’t there any more." }
        }
    }

    private func open(_ card: AgentCard) {
        if let task = card.task { show(task) }
        else if card.session != nil, let issue = card.issue { app.open(issue.id) }
        else { app.go(.agentActivity(card.who)) }
    }

    private func close(_ card: AgentCard) {
        guard let agent = card.agentId else { return }
        Task {
            do { try await app.sync.closeAgent(agent); notice = nil } catch { notice = "Couldn’t close it. Check your connection, then try again." }
            AgentBoardUI.shared.refresh(app)
        }
    }
}

private struct AgentGroupingMenu: View {
    @Bindable var ui: AgentBoardUI

    var body: some View {
        Menu {
            Picker("Group by", selection: $ui.grouping) { ForEach(AgentBoardGrouping.allCases) { Text($0.title).tag($0) } }.pickerStyle(.inline)
        } label: {
            HStack(spacing: 6) {
                Glyph(name: "layers", size: 14)
                Text("Group by \(ui.grouping.title.lowercased())").font(.inter(13, .medium))
            }
        }
        .menuStyle(.button).buttonStyle(BarButtonStyle()).menuIndicator(.hidden).fixedSize()
        .help("What the columns stand for")
    }
}

// MARK: - Columns

private struct AgentBoardColumns: View {
    @Environment(AppModel.self) private var app
    let ui: AgentBoardUI
    let board: AgentBoard?
    let open: (AgentCard) -> Void
    let close: (AgentCard) -> Void

    static let gap: CGFloat = 8
    static let least: CGFloat = 256

    var body: some View {
        // Before the first answer the columns are there, and empty.
        let lanes = app.workspace.lanes(board ?? .blank, by: board == nil ? .status : ui.grouping)
        let four = lanes.first?.state != nil
        VStack(spacing: 0) {
            ScrollView(.horizontal) {
                LazyHStack(alignment: .top, spacing: Self.gap) {
                    ForEach(lanes) { lane in
                        AgentBoardColumn(lane: lane, loaded: board != nil, open: open, close: close) { state in ui.showMore(state, app) }
                            // Four columns share the page; more of them scroll.
                            .containerRelativeFrame(.horizontal) { width, _ in four ? max(Self.least, (width - 24 - 3 * Self.gap) / 4) : 288 }
                    }
                }
                .padding(.horizontal, 12)
            }
            .padding(.vertical, 10)
            if !four, let board { rest(board) }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    /// In other groupings the idle and closed ones that are not shown are in no column of their own.
    @ViewBuilder private func rest(_ board: AgentBoard) -> some View {
        let more = [AgentCard.State.idle, .closed].filter { board.column($0).more > 0 }
        if !more.isEmpty {
            HStack(spacing: 8) {
                ForEach(more, id: \.self) { s in BarButton(title: "Show \(board.column(s).more.formatted()) more \(s.title.lowercased())") { ui.showMore(s, app) } }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 12).padding(.bottom, 10)
        }
    }
}

private struct AgentBoardColumn: View {
    @Environment(AppModel.self) private var app
    let lane: AgentLane
    let loaded: Bool
    let open: (AgentCard) -> Void
    let close: (AgentCard) -> Void
    let more: (AgentCard.State) -> Void

    var body: some View {
        let mine = lane.cards.count { $0.needs(app.workspace.meId) }
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                if let icon = lane.icon { AgentFilterIcon(icon: icon).frame(width: 18) }
                Text(lane.title).font(.inter(13, .medium)).lineLimit(1)
                if loaded { Text(lane.count.formatted()).font(.inter(13)).foregroundStyle(Color.cText3).monospacedDigit() }
                Spacer(minLength: 4)
                if mine > 0 { Text(mine == 1 ? "1 needs you" : "\(mine) need you").font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent) }
            }
            .padding(.horizontal, 12).frame(height: 40)
            .accessibilityElement(children: .combine)
            .accessibilityAddTraits(.isHeader)
            ScrollView {
                LazyVStack(spacing: 8) {
                    ForEach(lane.cards) { AgentCardView(card: $0, showsState: lane.state == nil, open: open, close: close) }
                    if loaded, lane.count == 0, let state = lane.state {
                        Text(state.nothing).font(.inter(12.5)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 4).padding(.top, 2)
                    }
                    if let state = lane.state, lane.count > lane.cards.count {
                        BarButton(title: lane.cards.isEmpty ? "Show \((lane.count).formatted()) older" : "Show \((lane.count - lane.cards.count).formatted()) more") { more(state) }
                            .frame(maxWidth: .infinity, alignment: .leading).padding(.top, 2)
                    }
                }
                .padding(.horizontal, 8).padding(.bottom, 10)
            }
            .scrollIndicators(.automatic)
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Color.cGroupHeader.opacity(0.45), in: RoundedRectangle(cornerRadius: 10))
    }
}

// MARK: - Card

/// One agent and what it is on. What needs me is the only thing on the board in colour.
private struct AgentCardView: View {
    @Environment(AppModel.self) private var app
    let card: AgentCard
    /// In columns that don't already say it.
    let showsState: Bool
    let open: (AgentCard) -> Void
    let close: (AgentCard) -> Void
    @State private var hovering = false

    var body: some View {
        let ws = app.workspace
        let mine = card.needs(ws.meId)
        VStack(alignment: .leading, spacing: 10) {
            if let waits = ws.waitsFor(card) {
                Text(waits).font(.inter(12.5, .medium)).foregroundStyle(mine ? Color.white : Color.cText2)
                    .padding(.horizontal, mine ? 8 : 0).frame(height: mine ? 22 : nil)
                    .background(mine ? Color.cAccentFill : .clear, in: RoundedRectangle(cornerRadius: 5))
            }
            Button { open(card) } label: { main(ws) }.buttonStyle(.plain)
            about(ws)
            runsOn(ws)
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background {
            RoundedRectangle(cornerRadius: 8).fill(Color.cPanelRaised)
                .contentShape(RoundedRectangle(cornerRadius: 8))
                .onTapGesture { open(card) }
        }
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(mine ? Color.cAccent : hovering ? Color.cBorderStrong : Color.cBorder, lineWidth: 1).allowsHitTesting(false))
        .overlay(alignment: .bottomTrailing) { if hovering, canClose { closeButton } }
        .onHover { hovering = $0 }
        .accessibilityElement(children: .contain)
        .accessibilityActions { if canClose { Button("Close") { close(card) } } }
        .pointTarget("agent-card|\(ws.agent(card.who)?.name ?? card.id)")
    }

    /// Mine to put away: people's own agents. A task or session is ended where it is.
    private var canClose: Bool { card.agentId != nil && card.actorId == app.workspace.meId && (card.state == .waiting || card.state == .idle) }

    private var closeButton: some View {
        Button { close(card) } label: {
            HStack(spacing: 4) { Glyph(name: "check", size: 12); Text("Close").font(.inter(12, .medium)) }
        }
        .buttonStyle(BarButtonStyle(height: 24, radius: 6))
        .padding(8)
        .help("Move it to Closed. It comes back when the agent goes on.")
    }

    private func main(_ ws: Workspace) -> some View {
        let author = ws.author(card.actorId, agent: card.agentId)
        return VStack(alignment: .leading, spacing: 9) {
            HStack(alignment: .center, spacing: 9) {
                AuthorAvatar(userId: card.actorId, agentId: card.agentId, size: 28)
                VStack(alignment: .leading, spacing: 1) {
                    Text(author?.name ?? "An agent").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    Text(author?.kindTitle ?? "Agent").font(.inter(12)).foregroundStyle(Color.cText2)
                }
                .lineLimit(1)
                Spacer(minLength: 6)
                TimelineView(.periodic(from: .now, by: 30)) { t in
                    HStack(spacing: 6) {
                        if let time = card.time(t.date) { Text(time).font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit().help(card.timeSentence(t.date) ?? "") }
                        if showsState { AgentStateDot(state: card.state).help(card.state.title) }
                    }
                }
                .fixedSize()
            }
            Text(ws.headline(card)).font(.inter(13.5)).lineSpacing(2).lineLimit(3)
                .foregroundStyle(card.state == .working || card.state == .waiting ? Color.cText : Color.cText2)
                .frame(maxWidth: .infinity, alignment: .leading)
            if card.state == .working, let agent = card.agentId { AgentCardLine(agent: agent) }
        }
        .contentShape(Rectangle())
        .accessibilityElement(children: .ignore)
        // On request only (More Content): it changes every few seconds.
        .modifier(AgentLineContent(agent: card.state == .working ? card.agentId : nil))
        .accessibilityLabel([author?.signature, card.state.title, ws.waitsFor(card), ws.headline(card), card.timeSentence(Date())].compactMap { $0 }.joined(separator: ", "))
        .accessibilityAddTraits(.isButton)
    }

    /// The issue, or the project when there is none.
    @ViewBuilder private func about(_ ws: Workspace) -> some View {
        if let issue = card.issue {
            link("Open \(issue.identifier), \(issue.title)") { app.open(issue.id) } label: {
                if let state = ws.issues[issue.id].flatMap({ ws.states[$0.stateId] }) { StatusIcon(state: state, size: 13) } else { Glyph(name: "circle-dot", size: 13).foregroundStyle(Color.cText3) }
                Text(issue.identifier).foregroundStyle(Color.cText2).monospacedDigit().fixedSize()
                Text(issue.title).foregroundStyle(Color.cText2)
            }
        } else if let project = card.project {
            link("Open \(project.name)") { app.go(.project(project.id)) } label: {
                AgentFilterIcon(icon: .project(project.id), size: 14)
                Text(project.name).foregroundStyle(Color.cText2)
            }
        }
    }

    private func link(_ says: String, _ action: @escaping () -> Void, @ViewBuilder label: () -> some View) -> some View {
        Button(action: action) { HStack(spacing: 6) { label() }.font(.inter(12.5)).lineLimit(1).contentShape(Rectangle()) }
            .buttonStyle(.plain).help(says).accessibilityLabel(says)
    }

    @ViewBuilder private func runsOn(_ ws: Workspace) -> some View {
        let profile = card.agentId.flatMap { ws.agentIdentities[$0] }
        if profile?.runsOn != nil || profile?.machine != nil || card.pullRequest != nil {
            HStack(spacing: 12) {
                if let provider = profile?.runsOn {
                    HStack(spacing: 5) {
                        AgentProviderLogo(provider: provider, size: 13)
                        Text(profile?.modelTitle ?? provider.title)
                    }
                    .help([provider.title, profile?.model, profile?.effortTitle.map { "\($0) reasoning" }].compactMap { $0 }.joined(separator: ", "))
                }
                if let machine = profile?.machine {
                    HStack(spacing: 5) { Glyph(name: "monitor", size: 12).foregroundStyle(Color.cText3); Text(machine) }.help("Machine: \(machine)")
                }
                if card.pullRequest != nil {
                    HStack(spacing: 5) { Glyph(name: "git-pull-request", size: 12).foregroundStyle(Color.cText3); Text("Pull request") }
                }
            }
            .font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
            .accessibilityElement(children: .combine)
        }
    }
}

/// What the agent thinks or does right now, quieter than what it is on. The room for two lines stays
/// once there was one, so that cards don't jump while it changes every few seconds.
private struct AgentCardLine: View {
    let agent: String

    var body: some View {
        let ui = AgentBoardUI.shared
        let step = ui.lines[agent]
        if step != nil || ui.hadLine.contains(agent) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Glyph(name: step?.glyph ?? "sparkle", size: 12).foregroundStyle(Color.cText3).opacity(step == nil ? 0 : 1)
                    .alignmentGuide(.firstTextBaseline) { $0[.bottom] - 2 }
                // Two lines measured, not `reservesSpace`: that leaves out the space between them.
                Text(" \n ").hidden().frame(maxWidth: .infinity, alignment: .leading)
                    .overlay(alignment: .topLeading) { Text(step?.text ?? "").foregroundStyle(Color.cText2).lineLimit(2) }
                    .font(.inter(12.5)).lineSpacing(2)
            }
            .transaction { $0.animation = nil }
            .help(step.map { "\($0.text)\n\nEveryone in the workspace can see this. It isn’t saved." } ?? "")
        }
    }
}

private struct AgentLineContent: ViewModifier {
    let agent: String?

    func body(content: Content) -> some View {
        content.accessibilityCustomContent("Right now", Text(agent.flatMap { AgentBoardUI.shared.lines[$0]?.text } ?? ""))
    }
}
