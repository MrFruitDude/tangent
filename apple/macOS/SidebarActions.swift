import SwiftUI
import TangentKit

/// Stable keys keep choices independent of localization, badges and team renames.
struct SidebarEntry: Identifiable {
    let key: String
    let title: String
    let destination: Destination
    var count: Int?
    var group: String { destination.teamId.map { "team/" + $0 } ?? (Self.personal.contains(key) ? "personal" : "workspace") }
    var id: String { group + "/" + key }
    var icon: String { destination == .reviews ? "ribbon.review" : destination.glyph }
    static let personal = ["pulse", "inbox", "issues", "reviews", "documents", "agent", "activity", "linear", "drafts"]
}

extension AppModel {
    var personalSidebar: [SidebarEntry] {
        let ws = workspace, member = MemberRules.seesWorkspaceWide(ws.me)
        var rows: [SidebarEntry] = []
        if ws.me?.isGuest != true && PulseUI.shared.settings.enabled {
            rows.append(.init(key: "pulse", title: "Updates", destination: .pulse, count: ws.pulseBadge()))
        }
        rows.append(.init(key: "inbox", title: "Inbox", destination: .inbox, count: ws.inboxBadgeCount()))
        rows.append(.init(key: "issues", title: "Issues", destination: .myIssues))
        if member { rows.append(.init(key: "reviews", title: "Reviews", destination: .reviews, count: ws.reviewBadge())) }
        rows.append(.init(key: "documents", title: "Documents", destination: .documents))
        if member {
            rows.append(.init(key: "agent", title: "Agent work", destination: .agentWork))
            rows.append(.init(key: "activity", title: "Agent activity", destination: .activity))
            rows.append(.init(key: "linear", title: "Linear", destination: .linearFeed))
        }
        rows.append(.init(key: "drafts", title: "Drafts", destination: .drafts, count: ws.myDrafts.count))
        return rows
    }

    var workspaceSidebar: [SidebarEntry] {
        let member = MemberRules.seesWorkspaceWide(workspace.me)
        var rows: [SidebarEntry] = []
        if member { rows.append(.init(key: "home", title: "Home", destination: .home)) }
        if InitiativeUI.showsInSidebar(workspace) { rows.append(.init(key: "initiatives", title: "Initiatives", destination: .initiatives)) }
        rows.append(.init(key: "projects", title: "Projects", destination: .projects(nil)))
        if member {
            rows.append(.init(key: "views", title: "Views", destination: .views(nil)))
            if workspace.customersEnabled { rows.append(.init(key: "customers", title: "Customers", destination: .customers)) }
            rows.append(.init(key: "releases", title: "Releases", destination: .releases))
            if AutomationsUI.shared.settings.enabled { rows.append(.init(key: "automations", title: "Automations", destination: .automations(nil))) }
            rows.append(.init(key: "members", title: "Members", destination: .settings(.members)))
            rows.append(.init(key: "teams", title: "Teams", destination: .settings(.teams)))
        }
        return rows
    }

    func teamSidebar(_ team: Team) -> [SidebarEntry] {
        let id = team.id, ws = workspace
        var rows = [SidebarEntry(key: "overview", title: "Overview", destination: .teamHome(id))]
        if ws.triageEnabled(id) {
            let count = ws.issues.values.lazy.filter { $0.teamId == id && $0.archivedAt == nil && ws.isInTriage($0) && !ws.isSnoozed($0) }.count
            rows.append(.init(key: "triage", title: "Triage", destination: .triage(id), count: count))
        }
        rows.append(.init(key: "issues", title: "Issues", destination: .team(id)))
        if team.cyclesEnabled { rows.append(.init(key: "cycles", title: "Cycles", destination: .cycles(id))) }
        rows.append(.init(key: "projects", title: "Projects", destination: .projects(id)))
        rows.append(.init(key: "views", title: "Views", destination: .views(id)))
        if AutomationsUI.shared.settings.allows(id) { rows.append(.init(key: "automations", title: "Automations", destination: .automations(id))) }
        return rows
    }

    /// Open directly at the destination. newTab() would visit the account's
    /// default home first and leave a spurious Back entry.
    func openSidebarTab(_ d: Destination) {
        let place = Location(destination: d, openIssueId: nil, scope: .all, myTab: myTab)
        let previous = location
        tabSet.open(place, current: previous)
        projectViewId = nil
        focusedCommentId = nil
        linkNotice = nil
        boardUI.reset()
        apply(place)
    }

    func sidebarLink(_ entry: SidebarEntry) -> URL? {
        sidebarURL(entry.key, team: entry.destination.teamId)
    }

    func favoriteURL(_ favorite: Favorite) -> URL? {
        sidebarURL("favorite", favorite: favorite)
    }

    private func sidebarURL(_ key: String, team: String? = nil, favorite: Favorite? = nil) -> URL? {
        var c = URLComponents()
        c.scheme = "tangent"
        c.host = "sidebar"
        c.path = "/" + key
        var items: [URLQueryItem] = []
        if let favorite {
            items.append(.init(name: "kind", value: favorite.kind.rawValue))
            items.append(.init(name: "target", value: favorite.targetId))
        }
        if let team { items.append(.init(name: "team", value: team)) }
        if let url = sync.config?.url, let host = PageLink.host(of: url) { items.append(.init(name: "server", value: host)) }
        if !items.isEmpty { c.queryItems = items }
        return c.url
    }

    func openSidebarLink(_ url: URL) {
        let query = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
        if let host = query.first(where: { $0.name == "server" })?.value, let server = sync.config?.url,
           !PageLink.sameServer(host, server) {
            linkNotice = PageLink.otherServerNotice(host: host, server: server)
            return
        }
        if url.path == "/favorite" {
            guard let kind = query.first(where: { $0.name == "kind" })?.value.flatMap(FavoriteKind.init(rawValue:)),
                  let target = query.first(where: { $0.name == "target" })?.value, !target.isEmpty,
                  let favorite = Favorite(row: ["id": .string("link"), "user_id": .string(workspace.meId ?? ""),
                       "kind": .string(kind.rawValue), "target_id": .string(target)]),
                  destination(of: favorite) != nil,
                  kind != .project || workspace.projects[target] != nil,
                  kind != .team || workspace.teams[target] != nil,
                  kind != .cycle || workspace.cycles[target] != nil,
                  kind != .view || workspace.views[target] != nil else {
                linkNotice = "This item isn’t available."
                return
            }
            open(favorite: favorite)
            return
        }
        let rows: [SidebarEntry]
        if let id = query.first(where: { $0.name == "team" })?.value {
            guard let team = workspace.teams[id] else { linkNotice = "This team isn’t available."; return }
            rows = teamSidebar(team)
        } else {
            rows = personalSidebar + workspaceSidebar
        }
        guard let row = rows.first(where: { url.path == "/" + $0.key }) else {
            linkNotice = "This page isn’t available."
            return
        }
        go(row.destination)
    }
}

enum SidebarVisibility: String, Codable, CaseIterable {
    case always = "Always show", badged = "Show when badged", more = "Move to More", hidden = "Hide"
}
enum SidebarBadge: String, Codable, CaseIterable {
    case count = "Count", dot = "Dot", off = "None"
}

@Observable @MainActor
final class SidebarOptions {
    private struct Choices: Codable {
        var order: [String: [String]] = [:]
        var visibility: [String: SidebarVisibility] = [:]
        var badges: [String: SidebarBadge] = [:]
        var defaultBadge: SidebarBadge?
    }
    private let storageKey: String
    private var choices: Choices {
        didSet {
            if let data = try? JSONEncoder().encode(choices) { AppModel.tabDefaults.set(data, forKey: storageKey) }
        }
    }
    var customizing = false
    var draftsToDiscard: [String: Date] = [:]
    var editingTeam: String?

    init(account: String) {
        storageKey = "sidebar.v1|" + account
        choices = AppModel.tabDefaults.data(forKey: storageKey).flatMap { try? JSONDecoder().decode(Choices.self, from: $0) } ?? Choices()
    }

    func ordered(_ rows: [SidebarEntry]) -> [SidebarEntry] {
        guard let first = rows.first, let saved = choices.order[first.group] else { return rows }
        return rows.sorted { (saved.firstIndex(of: $0.key) ?? Int.max) < (saved.firstIndex(of: $1.key) ?? Int.max) }
    }

    func visibility(_ row: SidebarEntry, _ ws: Workspace) -> SidebarVisibility {
        if row.destination == .pulse {
            switch ws.pulsePrefs.sidebar { case .always: return .always; case .badged: return .badged; case .never: return .hidden }
        }
        if let value = choices.visibility[row.id] { return value }
        if row.destination == .drafts { return .badged }
        return ["teams", "members"].contains(row.key) ? .more : .always
    }
    var defaultBadge: SidebarBadge {
        get { choices.defaultBadge ?? .count }
        set { choices.defaultBadge = newValue }
    }
    func badgeOverride(_ row: SidebarEntry) -> SidebarBadge? { choices.badges[row.id] }
    func badge(_ row: SidebarEntry) -> SidebarBadge { badgeOverride(row) ?? defaultBadge }
    func setBadge(_ value: SidebarBadge?, _ row: SidebarEntry) { choices.badges[row.id] = value }
    func setVisibility(_ value: SidebarVisibility, _ row: SidebarEntry, _ ws: Workspace) {
        if row.destination == .pulse {
            ws.updatePulsePrefs { $0.sidebar = value == .always ? .always : value == .badged ? .badged : .never }
        } else {
            choices.visibility[row.id] = value
        }
    }
    func move(_ source: String, to target: SidebarEntry, rows: [SidebarEntry]) -> Bool {
        var ordered = ordered(rows)
        guard let from = ordered.firstIndex(where: { $0.id == source }),
              let to = ordered.firstIndex(where: { $0.id == target.id }), from != to else { return false }
        let row = ordered.remove(at: from)
        ordered.insert(row, at: to)
        choices.order[target.group] = ordered.map(\.key)
        return true
    }
    func reset() { choices = Choices() }
    func customize(_ team: String? = nil) { editingTeam = team; customizing = true }
}

struct SidebarLinks: View {
    @Environment(AppModel.self) private var app
    let row: SidebarEntry
    var body: some View {
        if let link = app.sidebarLink(row) {
            Button { app.copy(link.absoluteString) } label: { Label("Copy link", systemImage: "link") }
        }
        Button { app.openSidebarTab(row.destination) } label: { Label("Open in new tab", systemImage: "plus.rectangle.on.rectangle") }
    }
}

private struct SidebarChoiceMenu: View {
    @Environment(AppModel.self) private var app
    let options: SidebarOptions
    let row: SidebarEntry
    var body: some View {
        Picker("Visibility", selection: Binding(get: { options.visibility(row, app.workspace) }, set: {
            options.setVisibility($0, row, app.workspace)
        })) {
            ForEach(SidebarVisibility.allCases, id: \.self) { value in
                if (value != .badged || row.count != nil) && (value != .more || row.destination != .pulse) {
                    Text(value.rawValue).tag(value)
                }
            }
        }.pickerStyle(.menu)
        if row.count != nil {
            Menu("Badge") {
                Picker("Badge", selection: Binding(get: { options.badgeOverride(row) }, set: { options.setBadge($0, row) })) {
                    Text("Default (\(options.defaultBadge.rawValue))").tag(SidebarBadge?.none)
                    ForEach(SidebarBadge.allCases, id: \.self) { value in Text(value.rawValue).tag(Optional(value)) }
                }.pickerStyle(.inline).labelsHidden()
                if row.destination == .inbox {
                    Divider()
                    Picker("Include in count", selection: Binding(get: { app.workspace.inboxOptions.badge }, set: { choice in
                        app.workspace.updateInboxOptions { $0.badge = choice }
                    })) {
                        ForEach(InboxBadge.allCases, id: \.self) { Text($0.title).tag($0) }
                    }.pickerStyle(.menu)
                }
            }
        }
    }
}

private struct SidebarReorder: ViewModifier {
    let row: SidebarEntry
    let rows: [SidebarEntry]
    let options: SidebarOptions
    @State private var targeted = false
    func body(content: Content) -> some View {
        content
            .draggable("tangent-sidebar:" + row.id)
            .dropDestination(for: String.self) { values, _ in
                let prefix = "tangent-sidebar:"
                guard let value = values.first, value.hasPrefix(prefix) else { return false }
                return options.move(String(value.dropFirst(prefix.count)), to: row, rows: rows)
            } isTargeted: { targeted = $0 }
            .overlay { if targeted { RoundedRectangle(cornerRadius: 6).stroke(Color.cAccent, lineWidth: 1).allowsHitTesting(false) } }
    }
}

struct SidebarRows: View {
    @Environment(AppModel.self) private var app
    let rows: [SidebarEntry]
    let options: SidebarOptions

    var body: some View {
        let ordered = options.ordered(rows)
        let more = ordered.filter { options.visibility($0, app.workspace) == .more }
        ForEach(ordered) { row in
            let visibility = options.visibility(row, app.workspace)
            let warning = row.destination == .inbox ? SyncBacklogWatch.shared.notice?.title : nil
            if visibility == .always || (visibility == .badged && ((row.count ?? 0) > 0 || app.destination == row.destination)) || warning != nil {
                SidebarItem(title: row.title, glyph: row.icon, selected: app.destination == row.destination,
                            count: row.count ?? 0, warning: warning, badge: options.badge(row)) {
                    if NSEvent.modifierFlags.contains(.command) { app.openSidebarTab(row.destination) }
                    else { app.go(row.destination) }
                }
                .contextMenu {
                    if row.destination == .inbox {
                        Button { app.workspace.markAllRead() } label: { Label("Mark all as read", systemImage: "checkmark.circle") }
                            .disabled(app.workspace.unreadCount() == 0)
                        Divider()
                    }
                    if row.destination == .drafts {
                        Button("Discard all drafts") {
                            options.draftsToDiscard = Dictionary(uniqueKeysWithValues: app.workspace.myDrafts.map { ($0.id, $0.updatedAt) })
                        }
                        .disabled((row.count ?? 0) == 0)
                        Divider()
                    }
                    SidebarChoiceMenu(options: options, row: row)
                    Button("Customize sidebar…") { options.customize(row.destination.teamId) }
                    Divider()
                    SidebarLinks(row: row)
                    if row.destination.teamId != nil, let (kind, id) = AppModel.favoriteTarget(row.destination) {
                        Button(app.workspace.favorite(kind, id) == nil ? "Add to favorites" : "Remove from favorites") {
                            app.workspace.toggleFavorite(kind, id)
                        }
                    }
                    if case .team(let id) = row.destination {
                        Divider()
                        Button("New issue") { app.startNewIssue(teamId: id) }
                        Button("Archive") { app.openArchive(id) }
                    }
                }
                .modifier(SidebarReorder(row: row, rows: ordered, options: options))
            }
        }
        if !more.isEmpty {
            Menu {
                ForEach(more) { row in Button(row.title) { app.go(row.destination) } }
                Divider()
                Button("Customize sidebar…") { options.customize(more.first?.destination.teamId) }
            } label: {
                HStack(spacing: 6) {
                    Glyph(name: "ellipsis", size: 14)
                    Text("More").font(.inter(13, .medium))
                    Spacer()
                    Image(systemName: "chevron.right").font(.system(size: 10))
                }
                .foregroundStyle(Color.cText2).padding(.horizontal, 8).frame(height: 28)
                .contentShape(Rectangle())
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
        }
    }
}

struct SidebarEditor: View {
    @Environment(AppModel.self) private var app
    @Bindable var options: SidebarOptions

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("Customize sidebar").font(.inter(15, .semibold))
                Spacer()
                Button { options.customizing = false } label: { Glyph(name: "x", size: 15) }
                    .buttonStyle(.plain).keyboardShortcut(.cancelAction).accessibilityLabel("Close")
            }.padding(18)
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    HStack {
                        Text("Default badge")
                        Spacer()
                        Picker("Default badge", selection: $options.defaultBadge) {
                            ForEach(SidebarBadge.allCases, id: \.self) { Text($0.rawValue).tag($0) }
                        }.labelsHidden().pickerStyle(.segmented).frame(width: 188)
                    }
                    section("Personal", app.personalSidebar)
                    section("Workspace", app.workspaceSidebar)
                    let teams = SubTeams.sidebarRows(app.workspace).map(\.team)
                    if !teams.isEmpty {
                        let team = teams.first(where: { $0.id == options.editingTeam }) ?? teams[0]
                        VStack(alignment: .leading, spacing: 6) {
                            Menu {
                                ForEach(teams) { t in Button(t.name) { options.editingTeam = t.id } }
                            } label: {
                                HStack { TeamIcon(team: team, size: 14); Text(team.name).lineLimit(1); Image(systemName: "chevron.down").font(.system(size: 9)) }
                            }.menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).font(.inter(12, .medium))
                            editorRows(app.teamSidebar(team))
                        }
                    }
                }.padding(16)
            }
            .defaultScrollAnchor(options.editingTeam == nil ? .top : .bottom, for: .initialOffset)
            Divider()
            HStack {
                Button("Restore defaults") { options.reset() }.buttonStyle(.plain).foregroundStyle(Color.cText2)
                    .help("Restore sidebar choices on this Mac. Synced Updates preferences stay unchanged.")
                Spacer()
                Button("Done") { options.customizing = false }.keyboardShortcut(.defaultAction)
            }.padding(16)
        }
        .font(.inter(13)).foregroundStyle(Color.cText).frame(width: 480, height: 530)
        .background(Color.cPanel)
    }

    private func section(_ title: String, _ rows: [SidebarEntry]) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.inter(12, .medium)).foregroundStyle(Color.cText2)
            editorRows(rows)
        }
    }

    private func editorRows(_ rows: [SidebarEntry]) -> some View {
        let sorted = options.ordered(rows)
        return VStack(spacing: 0) {
            ForEach(Array(sorted.enumerated()), id: \.element.id) { index, row in
                HStack(spacing: 8) {
                    Image(systemName: "line.3.horizontal").font(.system(size: 10)).foregroundStyle(Color.cText3)
                    Glyph(name: row.icon, size: 14)
                    Text(row.title).lineLimit(1)
                    Spacer()
                    ForEach([-1, 1], id: \.self) { delta in
                        Button {
                            if sorted.indices.contains(index + delta) {
                                _ = options.move(row.id, to: sorted[index + delta], rows: sorted)
                            }
                        } label: {
                            Image(systemName: delta < 0 ? "chevron.up" : "chevron.down").frame(width: 15, height: 24)
                        }.font(.system(size: 10)).buttonStyle(.plain)
                            .disabled(!sorted.indices.contains(index + delta))
                            .help(delta < 0 ? "Move up" : "Move down")
                    }
                    Menu { SidebarChoiceMenu(options: options, row: row) } label: {
                        HStack(spacing: 5) {
                            Text(options.visibility(row, app.workspace).rawValue)
                            Image(systemName: "chevron.down").font(.system(size: 9))
                        }.font(.inter(12)).foregroundStyle(Color.cText2).frame(width: 142, alignment: .trailing).contentShape(Rectangle())
                    }.menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
                }
                .frame(height: 34).padding(.horizontal, 8).contentShape(Rectangle())
                .modifier(SidebarReorder(row: row, rows: sorted, options: options))
            }
        }.background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
    }
}

extension AppModel {
    func openFavoriteTab(_ favorite: Favorite) {
        guard let destination = destination(of: favorite) else { return }
        openSidebarTab(destination)
        open(favorite: favorite)
        tabSet.setHistory(back: [], forward: [])
    }
}
