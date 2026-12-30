import SwiftUI
import TangentKit

// What agents did in the workspace, newest first. One agent's page adds who it is and what it is
// doing now (AgentPageViews.swift). The filter and the way to every agent:
// AgentFilterViews.swift. The graph above the list: AgentActivityGraphViews.swift.
// Wording and grouping: TangentKit/AgentActivity.swift, the list itself: server/src/agent_activity.rs.

@MainActor @Observable
final class AgentActivityUI {
    enum Trouble: Equatable { case oldServer, failed }

    /// One agent's activity only (`AgentActivityEntry.who`), or what the filter takes.
    struct Asked: Hashable { var agent: String?; var filter = AgentFilter() }

    static let shared = AgentActivityUI()

    private(set) var entries: [AgentActivityEntry] = []
    private(set) var next: Int?
    private(set) var loaded = false
    private(set) var loadingMore = false
    private(set) var trouble: Trouble?
    private(set) var asked = Asked()
    /// What `entries` answer. They stay, dimmed, until those of a new filter are there.
    private(set) var shown = Asked()
    /// The account and server the list came from.
    @ObservationIgnored private var source: String?

    var agent: String? { asked.agent }
    var isBehind: Bool { loaded && shown != asked }

    func choose(_ who: String?, _ filter: AgentFilter = AgentFilter()) {
        let new = Asked(agent: who, filter: who == nil ? filter : AgentFilter())
        guard new != asked else { return }
        // Another page starts empty; the same one with another filter doesn't.
        if new.agent != asked.agent { (entries, next, loaded, trouble) = ([], nil, false, nil) }
        asked = new
    }

    /// Reads the newest page and puts it over what is there.
    func refresh(_ app: AppModel) async {
        let from = Self.source(app)
        if from != source { (source, entries, next, loaded, trouble) = (from, [], nil, false, nil) }
        let asked = asked
        do {
            let page = try await app.sync.agentActivity(agent: asked.agent, filter: asked.filter)
            guard asked == self.asked, from == Self.source(app) else { return }
            if shown == asked, let merged = AgentActivityFeed.refreshed(entries, with: page) { entries = merged } else { (entries, next) = (page.entries, page.next) }
            (loaded, trouble, shown) = (true, nil, asked)
        } catch is CancellationError {
        } catch let e as URLError where e.code == .cancelled {
        } catch {
            guard asked == self.asked, from == Self.source(app) else { return }
            (loaded, trouble) = (true, error is AgentActivityUnsupported ? .oldServer : .failed)
            // What is there answers another question.
            if shown != asked { (entries, next, shown) = ([], nil, asked) }
        }
    }

    func more(_ app: AppModel) async {
        guard let before = next, !loadingMore, !isBehind else { return }
        loadingMore = true
        defer { loadingMore = false }
        let (asked, from) = (asked, source)
        guard let page = try? await app.sync.agentActivity(before: before, agent: asked.agent, filter: asked.filter), asked == self.asked, from == source, before == next else { return }
        let known = Set(entries.map(\.seq))
        entries += page.entries.filter { !known.contains($0.seq) }
        next = page.next
    }

    private static func source(_ app: AppModel) -> String { "\(app.accounts.activeId ?? "")|\(app.workspace.meId ?? "")" }
}

/// Everyone's activity, or one agent's (`AgentActivityEntry.who`).
struct AgentActivityScreen: View {
    @Environment(AppModel.self) private var app
    var agent: String? = nil

    private struct Reading: Hashable { var agent: String?; var filter: AgentFilter; var revision: Int }

    var body: some View {
        let ui = AgentActivityUI.shared
        let filters = AgentFilterUI.activity
        // A server from before the filter would ignore it, and the list would not be what the bar says.
        let filter = AgentRoster.shared.isOld ? AgentFilter() : filters.filter
        let faces = AgentActivityFeed.agents(ui.entries).map(\.who)
        VStack(spacing: 0) {
            if agent != nil {
                #if os(macOS)
                // On iPhone one agent's page is a step further in, and Back leads to the rest.
                PageBar(tabs: true) {
                    BarButton(title: "Everyone’s activity", glyph: "chevron-left") { app.go(.activity) }
                } trailing: { AgentFaces(fallback: faces, current: agent) }
                #endif
            } else if AgentRoster.shared.isOld {
                PageBar(tabs: true) { EmptyView() } trailing: { AgentFaces(fallback: faces) }
            } else {
                AgentFilterBar(ui: filters, prompt: "Search activity") { AgentFaces(fallback: faces) }
            }
            if let agent {
                AgentPage(agent: agent) { its(ui) }.id(agent)
            } else if ui.agent != nil {
                Color.clear
            } else if ui.trouble == .oldServer {
                PageEmpty(glyph: "history", title: "This server can't show agent activity yet", detail: "It needs an update first. The feed then includes what agents did before the update.")
            } else if ui.trouble == .failed, ui.entries.isEmpty {
                PageEmpty(glyph: "history", title: "Couldn't load agent activity", detail: "Check your connection, then try again.", actionTitle: "Try again") { Task { await ui.refresh(app) } }
            } else if !ui.loaded {
                Color.clear
            } else if ui.entries.isEmpty, ui.next == nil {
                if ui.shown.filter.isEmpty {
                    PageEmpty(glyph: "history", title: "No agent activity yet", detail: "When an agent creates, changes or comments on something in Tangent, it shows up here.")
                } else {
                    PageEmpty(glyph: "list-filter", title: "No activity matches", detail: "No agent did anything that fits this search and these filters.", actionTitle: "Clear filters") { filters.clear() }
                }
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 0) {
                        AgentActivityGraphSection(agent: nil, filter: filter, latest: ui.entries.first?.date).padding(.top, 20)
                        AgentActivityDays(groups: AgentActivityFeed.groups(ui.entries), showsAgent: true).padding(.top, 8)
                            .opacity(ui.isBehind ? 0.4 : 1)
                    }
                    .frame(maxWidth: 720, alignment: .leading)
                    .padding(.horizontal, 24).padding(.bottom, 28)
                    .frame(maxWidth: .infinity)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onAppear { filters.recall(app) }
        // What an agent writes arrives here through sync like anyone's changes. A burst is one read.
        .task(id: Reading(agent: agent, filter: agent == nil ? filter : AgentFilter(), revision: app.workspace.revision)) {
            ui.choose(agent, filter)
            if ui.loaded, !ui.isBehind { try? await Task.sleep(for: .milliseconds(800)) }
            guard !Task.isCancelled else { return }
            await ui.refresh(app)
        }
    }

    /// One agent's activity, below the rest of its page.
    @ViewBuilder private func its(_ ui: AgentActivityUI) -> some View {
        if ui.agent != agent || !ui.loaded {
            ProgressView().controlSize(.small).frame(maxWidth: .infinity).padding(.top, 28)
        } else if ui.trouble == .oldServer {
            note("This server can't show agent activity yet. It needs an update first.")
        } else if ui.trouble == .failed, ui.entries.isEmpty {
            VStack(alignment: .leading, spacing: 0) {
                note("Couldn't load what it did. Check your connection, then try again.")
                BarButton(title: "Try again") { Task { await ui.refresh(app) } }.padding(.top, 10)
            }
        } else if ui.entries.isEmpty, ui.next == nil {
            note("When it creates, changes or comments on something in Tangent, it shows up here.")
        } else {
            VStack(alignment: .leading, spacing: 0) {
                AgentActivityGraphSection(agent: agent, filter: AgentFilter(), latest: ui.entries.first?.date).padding(.top, 20)
                AgentActivityDays(groups: AgentActivityFeed.groups(ui.entries), showsAgent: false).padding(.top, 8)
            }
        }
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.inter(13)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true).padding(.top, 20)
    }
}

/// The feed by day. On an agent's own page its name and picture are not repeated.
private struct AgentActivityDays: View {
    @Environment(AppModel.self) private var app
    let groups: [AgentActivityGroup]
    let showsAgent: Bool

    var body: some View {
        let ui = AgentActivityUI.shared
        let days = Dictionary(grouping: groups) { Calendar.current.startOfDay(for: $0.newest.date) }.sorted { $0.key > $1.key }
        LazyVStack(alignment: .leading, spacing: 0) {
            ForEach(days, id: \.key) { day, groups in
                Text(title(day)).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    .padding(.top, 20).padding(.bottom, 4)
                    .accessibilityAddTraits(.isHeader)
                ForEach(groups) { AgentActivityGroupRow(group: $0, showsAgent: showsAgent) }
            }
            if ui.next != nil {
                BarButton(title: ui.loadingMore ? "Loading…" : "Show earlier") { Task { await ui.more(app) } }
                    .disabled(ui.loadingMore)
                    .padding(.top, 12)
            }
        }
    }

    private func title(_ day: Date) -> String {
        if Calendar.current.isDateInToday(day) { return "Today" }
        if Calendar.current.isDateInYesterday(day) { return "Yesterday" }
        return DateText.short(day)
    }
}

/// One agent, one thing, and what it did to it.
private struct AgentActivityGroupRow: View {
    @Environment(AppModel.self) private var app
    let group: AgentActivityGroup
    let showsAgent: Bool

    var body: some View {
        let e = group.newest
        HStack(alignment: .top, spacing: 12) {
            if showsAgent { AuthorAvatar(userId: e.actorId, agentId: e.agentId, size: 28) }
            VStack(alignment: .leading, spacing: 5) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    if showsAgent { AuthorName(userId: e.actorId, agentId: e.agentId) } else { AgentActivityTarget(target: e.target) }
                    Spacer(minLength: 8)
                    Text(e.date, format: .dateTime.hour().minute()).font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
                        .help(e.date.formatted(date: .complete, time: .standard))
                }
                if showsAgent { AgentActivityTarget(target: e.target) }
                ForEach(app.workspace.steps(group), id: \.id) { step in
                    VStack(alignment: .leading, spacing: 3) {
                        Text(step.text).font(.inter(13)).foregroundStyle(Color.cText2)
                        if let words = step.excerpt, !words.isEmpty {
                            Text(words).font(.inter(13)).foregroundStyle(Color.cText).lineSpacing(3).lineLimit(3)
                                .padding(.leading, 10)
                                .overlay(alignment: .leading) { Rectangle().fill(Color.cBorderStrong).frame(width: 2) }
                                .padding(.bottom, 2)
                        }
                    }
                    .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .padding(.vertical, showsAgent ? 13 : 11)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

/// The issue, page, project, initiative or team, opening it.
private struct AgentActivityTarget: View {
    @Environment(AppModel.self) private var app
    let target: AgentActivityEntry.Target
    @State private var hovering = false

    var body: some View {
        if let open {
            Button(action: open) { label }
                .buttonStyle(.plain)
                .onHover { hovering = $0 }
                .help("Open \(target.identifier ?? target.title ?? "")")
        } else {
            label
        }
    }

    private var label: some View {
        HStack(spacing: 7) {
            Glyph(name: glyph, size: 14).foregroundStyle(Color.cText3)
            if let id = target.identifier { Text(id).font(.inter(13)).foregroundStyle(Color.cText2).monospacedDigit() }
            Text(target.title.flatMap { $0.isEmpty ? nil : $0 } ?? "Untitled").font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
                .underline(hovering).lineLimit(1)
        }
        .contentShape(Rectangle())
    }

    private var glyph: String {
        switch target.entity {
        case "documents": "file-text"
        case "projects": "box"
        case "initiatives": "target"
        case "teams": "users"
        default: "circle-dot"
        }
    }

    private var open: (() -> Void)? {
        let id = target.id
        switch target.entity {
        case "issues": return { app.open(id) }
        case "projects": return { app.go(.project(id)) }
        case "initiatives": return { app.go(.initiative(id)) }
        #if os(macOS)
        case "documents": return { app.go(.document(id)) }
        case "teams": return app.workspace.teams[id] == nil ? nil : { app.go(.teamHome(id)) }
        #endif
        default: return nil
        }
    }
}
