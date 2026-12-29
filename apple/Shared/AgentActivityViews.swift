import SwiftUI
import TangentKit

// What agents did in the workspace, newest first. Wording and grouping: TangentKit/AgentActivity.swift,
// the list itself: server/src/agent_activity.rs.

@MainActor @Observable
final class AgentActivityUI {
    enum Trouble: Equatable { case oldServer, failed }

    static let shared = AgentActivityUI()

    private(set) var entries: [AgentActivityEntry] = []
    /// Latest first, from everyone's activity: choosing one agent leaves the others to choose from.
    private(set) var agents: [AgentActivityEntry] = []
    private(set) var next: Int?
    private(set) var loaded = false
    private(set) var loadingMore = false
    private(set) var trouble: Trouble?
    /// One agent's activity only (`AgentActivityEntry.who`).
    private(set) var agent: String?
    /// The account and server the list came from.
    @ObservationIgnored private var source: String?

    func choose(_ who: String?, _ app: AppModel) {
        guard who != agent else { return }
        agent = who
        (entries, next, loaded) = ([], nil, false)
        Task { await refresh(app) }
    }

    /// Reads the newest page and puts it over what is there.
    func refresh(_ app: AppModel) async {
        let from = Self.source(app)
        if from != source { (source, entries, agents, next, loaded, agent, trouble) = (from, [], [], nil, false, nil, nil) }
        let asked = agent
        do {
            let page = try await app.sync.agentActivity(agent: asked)
            guard asked == agent, from == Self.source(app) else { return }
            if let merged = AgentActivityFeed.refreshed(entries, with: page) { entries = merged } else { (entries, next) = (page.entries, page.next) }
            if asked == nil { agents = AgentActivityFeed.agents(entries) }
            (loaded, trouble) = (true, nil)
        } catch is CancellationError {
        } catch let e as URLError where e.code == .cancelled {
        } catch {
            guard asked == agent, from == Self.source(app) else { return }
            (loaded, trouble) = (true, error is AgentActivityUnsupported ? .oldServer : .failed)
        }
    }

    func more(_ app: AppModel) async {
        guard let before = next, !loadingMore else { return }
        loadingMore = true
        defer { loadingMore = false }
        let (asked, from) = (agent, source)
        guard let page = try? await app.sync.agentActivity(before: before, agent: asked), asked == agent, from == source, before == next else { return }
        entries += page.entries.filter { e in !entries.contains { $0.seq == e.seq } }
        next = page.next
        if asked == nil { agents = AgentActivityFeed.agents(entries) }
    }

    private static func source(_ app: AppModel) -> String { "\(app.accounts.activeId ?? "")|\(app.workspace.meId ?? "")" }
}

struct AgentActivityScreen: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = AgentActivityUI.shared
        VStack(spacing: 0) {
            if !ui.agents.isEmpty { AgentActivityBar() }
            if ui.trouble == .oldServer {
                PageEmpty(glyph: "history", title: "This server can't show agent activity yet", detail: "It needs an update first. The feed then includes what agents did before the update.")
            } else if ui.trouble == .failed, ui.entries.isEmpty {
                PageEmpty(glyph: "history", title: "Couldn't load agent activity", detail: "Check your connection, then try again.", actionTitle: "Try again") { Task { await ui.refresh(app) } }
            } else if !ui.loaded {
                ProgressView().controlSize(.small).frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if ui.entries.isEmpty, ui.next == nil {
                PageEmpty(glyph: "history", title: "No agent activity yet", detail: "When an agent creates, changes or comments on something in Tangent, it shows up here.")
            } else {
                AgentActivityList(groups: AgentActivityFeed.groups(ui.entries))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        // What an agent writes arrives here through sync like anyone's changes. A burst is one read.
        .task(id: app.workspace.revision) {
            if ui.loaded { try? await Task.sleep(for: .milliseconds(800)) }
            guard !Task.isCancelled else { return }
            await ui.refresh(app)
        }
    }
}

/// Which agents were active lately, and when. Choosing one shows only what it did.
private struct AgentActivityBar: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = AgentActivityUI.shared
        TimelineView(.everyMinute) { _ in
            ScrollView(.horizontal) {
                HStack(spacing: 6) {
                    InitiativePill(label: "All agents", on: ui.agent == nil) { ui.choose(nil, app) }
                    ForEach(ui.agents, id: \.who) { e in chip(e, on: ui.agent == e.who) }
                }
                .padding(.horizontal, Tokens.panelInset)
            }
            .scrollIndicators(.never)
        }
        .frame(height: Tokens.headerHeight)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }

    private func chip(_ e: AgentActivityEntry, on: Bool) -> some View {
        let author = app.workspace.author(e.actorId, agent: e.agentId)
        return Button { AgentActivityUI.shared.choose(on ? nil : e.who, app) } label: {
            HStack(spacing: 6) {
                AuthorAvatar(userId: e.actorId, agentId: e.agentId, size: 16)
                Text(author?.name ?? "An agent").font(.inter(13)).foregroundStyle(on ? Color.cText : Color.cText2)
                Text(DateText.relative(e.date)).font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
            }
            .lineLimit(1)
            .padding(.leading, 7).padding(.trailing, 10).frame(height: 28)
            .background(on ? Color.cSidebarSelected : Color.cPanelRaised, in: Capsule())
            .overlay(Capsule().strokeBorder(on ? Color.clear : Color.cBorder, lineWidth: 1))
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(author?.signature ?? "An agent"), active \(DateText.relative(e.date))")
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

private struct AgentActivityList: View {
    @Environment(AppModel.self) private var app
    let groups: [AgentActivityGroup]

    var body: some View {
        let ui = AgentActivityUI.shared
        let days = Dictionary(grouping: groups) { Calendar.current.startOfDay(for: $0.newest.date) }.sorted { $0.key > $1.key }
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(days, id: \.key) { day, groups in
                    Text(title(day)).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        .padding(.top, 20).padding(.bottom, 4)
                        .accessibilityAddTraits(.isHeader)
                    ForEach(groups) { AgentActivityGroupRow(group: $0) }
                }
                if ui.next != nil {
                    BarButton(title: ui.loadingMore ? "Loading…" : "Show earlier") { Task { await ui.more(app) } }
                        .disabled(ui.loadingMore)
                        .padding(.top, 12)
                }
            }
            .frame(maxWidth: 720, alignment: .leading)
            .padding(.horizontal, 24).padding(.bottom, 28)
            .frame(maxWidth: .infinity)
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

    var body: some View {
        let e = group.newest
        HStack(alignment: .top, spacing: 12) {
            AuthorAvatar(userId: e.actorId, agentId: e.agentId, size: 28)
            VStack(alignment: .leading, spacing: 5) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    AuthorName(userId: e.actorId, agentId: e.agentId)
                    Spacer(minLength: 8)
                    Text(e.date, format: .dateTime.hour().minute()).font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
                        .help(e.date.formatted(date: .complete, time: .standard))
                }
                AgentActivityTarget(target: e.target)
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
        .padding(.vertical, 13)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

/// The issue, page, project or initiative, opening it.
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
        #endif
        default: return nil
        }
    }
}
