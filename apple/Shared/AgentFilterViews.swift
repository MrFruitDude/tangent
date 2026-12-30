import SwiftUI
import TangentKit

// The filter bar of Agent work and Agent activity, and the way to any agent however many there
// are: the few that were active last, and a list to search. Values and wording:
// TangentKit/AgentFilter.swift; the server filters (server/src/agent_filter.rs).

extension View {
    /// Where the bar's panels open. One place, so that they all change together.
    func agentPanel<Panel: View>(isPresented: Binding<Bool>, @ViewBuilder content: @escaping () -> Panel) -> some View {
        panelPopover(isPresented: isPresented, content: content)
    }
}

/// One page's filter, remembered for each account on this device.
@MainActor @Observable
final class AgentFilterUI {
    static let work = AgentFilterUI("work")
    static let activity = AgentFilterUI("activity")

    var filter = AgentFilter() { didSet { if filter != oldValue { save() } } }
    /// What is in the search field; the filter follows when typing pauses.
    var typed = ""
    var open = false
    private let page: String
    @ObservationIgnored private var viewer: String?

    private init(_ page: String) { self.page = page }

    func recall(_ app: AppModel) {
        let me = "\(app.accounts.activeId ?? "")|\(app.workspace.meId ?? "")"
        guard me != viewer else { return }
        viewer = nil
        filter = AppModel.automated ? AgentFilter() : AgentFilter(stored: UserDefaults.standard.string(forKey: key(me)))
        typed = filter.text
        viewer = me
    }

    func clear() { (filter, typed) = (AgentFilter(), "") }

    private func save() {
        guard let viewer, !AppModel.automated else { return }
        if filter.isEmpty { UserDefaults.standard.removeObject(forKey: key(viewer)) } else { UserDefaults.standard.set(filter.stored, forKey: key(viewer)) }
    }

    private func key(_ account: String) -> String { "tangent.agentFilter.\(page).\(account)" }
}

/// When each agent was last active, for whichever page shows it.
@MainActor @Observable
final class AgentRoster {
    static let shared = AgentRoster()
    /// Latest first.
    private(set) var seen: [AgentSeen] = []
    /// The server predates the board and the filter.
    private(set) var isOld = false
    @ObservationIgnored private var source: String?
    @ObservationIgnored private var read = Date.distantPast
    @ObservationIgnored private var reading = false

    var order: [String] { seen.map(\.who) }

    func refresh(_ app: AppModel, atMostEvery pause: TimeInterval = 0) async {
        let from = "\(app.accounts.activeId ?? "")|\(app.workspace.meId ?? "")"
        if from != source { (source, seen, isOld, read) = (from, [], false, .distantPast) }
        guard !reading, Date().timeIntervalSince(read) >= pause else { return }
        reading = true
        defer { reading = false }
        do {
            let new = try await app.sync.agentsSeen()
            guard from == source else { return }
            (seen, isOld, read) = (new, false, Date())
        } catch is AgentBoardUnsupported {
            if from == source { (isOld, read) = (true, Date()) }
        } catch {}
    }
}

// MARK: - The bar

/// Search, "Filter" and what is chosen, with the page's own controls on the right.
struct AgentFilterBar<Trailing: View>: View {
    @Environment(AppModel.self) private var app
    @Bindable var ui: AgentFilterUI
    let prompt: String
    @ViewBuilder let trailing: Trailing

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 6) {
                search
                Button { ui.open = true } label: {
                    HStack(spacing: 6) {
                        Glyph(name: "list-filter", size: 14)
                        Text("Filter").font(.inter(13, .medium))
                    }
                }
                .buttonStyle(BarButtonStyle())
                .agentPanel(isPresented: $ui.open) { AgentFilterPanel(ui: ui).environment(app) }
                Spacer(minLength: 8)
                trailing
            }
            .padding(.horizontal, 12)
            .frame(height: Tokens.headerHeight)
            if !ui.filter.fields.isEmpty { AgentFilterChips(ui: ui) }
        }
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        .task(id: ui.typed) {
            guard ui.typed != ui.filter.text else { return }
            if !ui.typed.isEmpty { try? await Task.sleep(for: .milliseconds(250)) }
            if !Task.isCancelled { ui.filter.text = ui.typed }
        }
    }

    private var search: some View {
        HStack(spacing: 7) {
            Glyph(name: "search", size: 14).foregroundStyle(Color.cText3)
            TextField(prompt, text: $ui.typed).textFieldStyle(.plain).font(.inter(13)).autocorrectionDisabled()
            if !ui.typed.isEmpty {
                Button { ui.typed = "" } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3).frame(width: 18, height: 24).contentShape(Rectangle()) }
                    .buttonStyle(.plain).help("Clear search").accessibilityLabel("Clear search")
            }
        }
        .padding(.leading, 9).padding(.trailing, 4).frame(height: 28)
        .frame(maxWidth: 240)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

/// What is chosen, each to be changed or removed.
private struct AgentFilterChips: View {
    @Environment(AppModel.self) private var app
    let ui: AgentFilterUI
    @State private var editing: AgentFilter.Field?

    var body: some View {
        ScrollView(.horizontal) {
            HStack(spacing: 6) {
                ForEach(ui.filter.fields) { field in
                    HStack(spacing: 0) {
                        Button { editing = field } label: {
                            HStack(spacing: 5) {
                                Glyph(name: field.glyph, size: 13).foregroundStyle(Color.cText3)
                                Text(field.title).foregroundStyle(Color.cText2)
                                Text(app.workspace.agentFilterTitle(ui.filter, field)).foregroundStyle(Color.cText)
                            }
                            .font(.inter(12.5)).lineLimit(1).padding(.leading, 9).padding(.trailing, 3).frame(height: 26).contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .agentPanel(isPresented: Binding(get: { editing == field }, set: { if !$0 { editing = nil } })) { AgentFilterPanel(ui: ui, only: field).environment(app) }
                        Button { ui.filter[field] = [] } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3).frame(width: 22, height: 26).contentShape(Rectangle()) }
                            .buttonStyle(.plain).help("Remove filter").accessibilityLabel("Remove the filter \(field.title)")
                    }
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                }
                Button { ui.clear() } label: { Text("Clear").font(.inter(12.5)).foregroundStyle(Color.cText2).padding(.horizontal, 6).frame(height: 26).contentShape(Rectangle()) }
                    .buttonStyle(.plain)
            }
            .padding(.horizontal, 12)
        }
        .scrollIndicators(.never)
        .frame(height: 38)
    }
}

/// Pick what to filter by, then its values. Typing searches; on the first level it finds values of
/// every kind.
private struct AgentFilterPanel: View {
    @Environment(AppModel.self) private var app
    let ui: AgentFilterUI
    var only: AgentFilter.Field?
    @State private var field: AgentFilter.Field?
    @State private var query = ""
    /// Rows at once. Nobody scrolls through more; typing finds the rest.
    private static let most = 80

    var body: some View {
        let shown = only ?? field
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                if only == nil, field != nil {
                    Button { (field, query) = (nil, "") } label: { Glyph(name: "chevron-left", size: 14).foregroundStyle(Color.cText2).frame(width: 20, height: 24).contentShape(Rectangle()) }
                        .buttonStyle(.plain).help("Back").accessibilityLabel("Back")
                }
                TextField(shown.map(\.title) ?? "Filter by…", text: $query).textFieldStyle(.plain).font(.inter(13)).autocorrectionDisabled()
                    .onSubmit {
                        guard let first = found(shown).first else { return }
                        ui.filter.toggle(first.field, first.option.id)
                        query = ""
                    }
            }
            .padding(.horizontal, 12).frame(height: 38)
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 1) {
                    if shown == nil, query.isEmpty {
                        ForEach(AgentFilter.Field.allCases) { f in
                            AgentPanelRow(title: f.title, chevron: true) { Glyph(name: f.glyph, size: 14).foregroundStyle(Color.cText2) } action: { (field, query) = (f, "") }
                        }
                    } else {
                        let all = found(shown)
                        ForEach(all.prefix(Self.most), id: \.key) { r in
                            AgentPanelRow(title: r.option.title, detail: shown == nil ? r.field.title : r.option.detail, checked: ui.filter.has(r.field, r.option.id)) {
                                AgentFilterIcon(icon: r.option.icon)
                            } action: { ui.filter.toggle(r.field, r.option.id) }
                        }
                        if all.isEmpty { note("Nothing matches") }
                        if all.count > Self.most { note("\((all.count - Self.most).formatted()) more. Type to find them.") }
                    }
                }
                .padding(4)
            }
            .frame(maxHeight: 340)
        }
        .frame(width: 280)
        .background(Color.cPanelRaised)
        .environment(\.showsAgentCards, false)
        .presentationCompactAdaptation(.popover)
        .task { await AgentRoster.shared.refresh(app, atMostEvery: 60) }
    }

    private struct Found { var field: AgentFilter.Field; var option: AgentFilterOption; var key: String { "\(field.rawValue)|\(option.id)" } }

    private func found(_ shown: AgentFilter.Field?) -> [Found] {
        let words = query.trimmingCharacters(in: .whitespaces)
        if shown == nil, words.isEmpty { return [] }
        return (shown.map { [$0] } ?? AgentFilter.Field.allCases).flatMap { f in
            app.workspace.agentFilterOptions(f, recent: AgentRoster.shared.order)
                .filter { words.isEmpty || $0.title.localizedStandardContains(words) || (f == .agent && $0.detail?.localizedStandardContains(words) == true && shown != nil) }
                .map { Found(field: f, option: $0) }
        }
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.horizontal, 8).frame(height: 30)
    }
}

private struct AgentPanelRow<Icon: View>: View {
    let title: String
    var detail: String?
    var checked = false
    var chevron = false
    @ViewBuilder let icon: Icon
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 9) {
                icon.frame(width: 18, height: 18)
                Text(title).font(.inter(13)).foregroundStyle(Color.cText).layoutPriority(1)
                if let detail { Text(detail).font(.inter(12)).foregroundStyle(Color.cText3) }
                Spacer(minLength: 6)
                if checked { Glyph(name: "check", size: 14).foregroundStyle(Color.cText2) }
                if chevron { Glyph(name: "chevron-right", size: 12).foregroundStyle(Color.cText3) }
            }
            .lineLimit(1)
            .padding(.horizontal, 8).frame(height: 30)
            .contentShape(Rectangle())
        }
        .buttonStyle(HoverRowStyle())
        .accessibilityAddTraits(checked ? .isSelected : [])
    }
}

struct AgentFilterIcon: View {
    @Environment(AppModel.self) private var app
    let icon: AgentFilterOption.Icon
    var size: CGFloat = 16

    var body: some View {
        switch icon {
        case .agent(let id):
            if let a = app.workspace.agent(id) { AgentBlob(color: a.color, look: a.avatar, size: size + 2) } else { Glyph(name: "bot", size: size - 2) }
        case .person(let id): Avatar(user: app.workspace.users[id], size: size)
        case .team(let id): if let t = app.workspace.teams[id] { TeamIcon(team: t, size: size) }
        case .project(let id): if let p = app.workspace.projects[id] { ProjectIcon(project: p, size: size) } else { Glyph(name: "box", size: size - 2).foregroundStyle(Color.cText2) }
        case .provider(let p): AgentProviderLogo(provider: p, size: size - 1)
        case .state(let s): AgentStateDot(state: s)
        case .glyph(let name): Glyph(name: name, size: size - 2).foregroundStyle(Color.cText2)
        }
    }
}

/// Working and waiting are filled, idle is a ring and closed a tick, so that they differ without colour.
struct AgentStateDot: View {
    let state: AgentCard.State
    var size: CGFloat = 8

    var body: some View {
        Group {
            switch state {
            case .working: Circle().fill(Color(hexString: "#30A46C")).frame(width: size, height: size)
            case .waiting: RoundedRectangle(cornerRadius: 2).fill(Color(hexString: "#F2994A")).frame(width: size, height: size)
            case .idle: Circle().strokeBorder(Color.cText3, lineWidth: 1.5).frame(width: size, height: size)
            case .closed: Glyph(name: "check", size: size + 5).foregroundStyle(Color.cText3)
            }
        }
        .accessibilityHidden(true)
    }
}

// MARK: - Every agent

/// The few agents that were active last, and the list of all. It stays this small with any number.
struct AgentFaces: View {
    @Environment(AppModel.self) private var app
    /// From the feed, for a server that can't tell who was active.
    var fallback: [String] = []
    /// The agent whose page this is.
    var current: String?
    @State private var open = false

    var body: some View {
        let roster = AgentRoster.shared
        let latest = Array((roster.seen.isEmpty ? fallback : roster.order).lazy.filter { $0 != current }.compactMap { who in app.workspace.agent(who).map { (who, $0) } }.prefix(5))
        HStack(spacing: 10) {
            HStack(spacing: -5) {
                ForEach(latest, id: \.0) { who, author in
                    Button { app.go(.agentActivity(who)) } label: {
                        AgentBlob(color: author.color, look: author.avatar, size: 22)
                            .padding(1.5).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 8))
                    }
                    .buttonStyle(.plain)
                    .agentHoverCard(author)
                    .accessibilityLabel("\(author.signature). Show its page")
                }
            }
            BarButton(title: "All agents") { open = true }
                .agentPanel(isPresented: $open) { AgentDirectory(fallback: fallback, current: current) { open = false }.environment(app) }
        }
        .task(id: app.sync.agentsRevision) { await roster.refresh(app, atMostEvery: 15) }
    }
}

/// Every agent, the latest active first. Typing finds any of them.
private struct AgentDirectory: View {
    @Environment(AppModel.self) private var app
    let fallback: [String]
    let current: String?
    let close: () -> Void
    @State private var query = ""
    private static let most = 80

    var body: some View {
        let roster = AgentRoster.shared
        let all = app.workspace.agentFilterOptions(.agent, recent: roster.seen.isEmpty ? fallback : roster.order)
        let words = query.trimmingCharacters(in: .whitespaces)
        let found = words.isEmpty ? all : all.filter { $0.title.localizedStandardContains(words) || $0.detail?.localizedStandardContains(words) == true }
        let seen = Dictionary(roster.seen.map { ($0.who, $0) }, uniquingKeysWith: { a, _ in a })
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Glyph(name: "search", size: 14).foregroundStyle(Color.cText3)
                TextField("Find an agent", text: $query).textFieldStyle(.plain).font(.inter(13)).autocorrectionDisabled()
                    .onSubmit { if let first = found.first { show(first.id) } }
                Text(all.count.formatted()).font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit().accessibilityLabel("\(all.count) agents")
            }
            .padding(.horizontal, 12).frame(height: 40)
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 1) {
                    ForEach(found.prefix(Self.most)) { a in
                        Button { show(a.id) } label: { row(a, seen[a.id]) }.buttonStyle(HoverRowStyle())
                            .accessibilityAddTraits(a.id == current ? .isSelected : [])
                    }
                    if found.isEmpty { note(all.isEmpty ? "No agent has introduced itself yet" : "No agent is called that") }
                    if found.count > Self.most { note("\((found.count - Self.most).formatted()) more. Type to find them.") }
                }
                .padding(4)
            }
            .frame(maxHeight: 420)
        }
        .frame(width: 340)
        .background(Color.cPanelRaised)
        .environment(\.showsAgentCards, false)
        .presentationCompactAdaptation(.popover)
    }

    private func row(_ a: AgentFilterOption, _ seen: AgentSeen?) -> some View {
        HStack(spacing: 10) {
            AgentFilterIcon(icon: a.icon, size: 24)
            VStack(alignment: .leading, spacing: 1) {
                Text(a.title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                if let detail = a.detail { Text(detail).font(.inter(12)).foregroundStyle(Color.cText2) }
            }
            Spacer(minLength: 8)
            if let seen {
                Text(DateText.relative(seen.date)).font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
                AgentStateDot(state: seen.state).frame(width: 14).help(seen.state.title)
            }
        }
        .lineLimit(1)
        .padding(.horizontal, 8).frame(height: 44)
        .contentShape(Rectangle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([a.title, a.detail, seen?.state.title, seen.map { "last active \(DateText.relative($0.date))" }].compactMap { $0 }.joined(separator: ", "))
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.horizontal, 8).frame(height: 32)
    }

    private func show(_ who: String) {
        close()
        app.go(.agentActivity(who))
    }
}
