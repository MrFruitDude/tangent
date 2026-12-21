import SwiftUI
import TangentKit

/// Keyboard navigation: G/O/M sequences, the help panel and shortcut reference (read from
/// `Shortcuts`, TangentKit), command menu scopes, the favorites picker, a person's profile,
/// a team's archive, and the workspace's default home and welcome message.
@MainActor
@Observable
final class KeyboardUI {
    static let shared = KeyboardUI()

    /// The help panel ("?") and its shortcut reference (⌘/).
    var helpOpen = false
    var helpQuery = ""
    /// The two-key sequence in progress.
    @ObservationIgnored var parser = ChordParser()
    /// The workspace's home settings, and the welcome to show (NAV-14).
    var home: WorkspaceHome?
    var welcome: WorkspaceHome.Welcome?
    /// A favorites folder being created (nil id) or renamed. The Mac shows it in a sheet owned
    /// by the window (`FavoriteFolderPromptHost`), so it opens with no favorites yet.
    var folderPrompt: FolderPrompt?

    typealias FolderPrompt = FavoriteFolderPrompt

    func toggleHelp(shortcutsOnly: Bool = false) {
        if helpOpen, !shortcutsOnly { helpOpen = false; return }
        helpQuery = ""
        helpOpen = true
    }
}

// MARK: - Sequences

extension AppModel {
    /// The team a team-relative sequence (G A, G B, G X, …) acts on: the page's team, else the
    /// open or focused issue's, else the first team in the sidebar.
    var chordTeamId: String? {
        let ws = workspace
        if let t = destination.teamId, ws.teams[t] != nil { return t }
        if case .cycle(let id) = destination, let t = ws.cycles[id]?.teamId { return t }
        if case .project(let id) = destination, let t = ws.projects[id]?.teamIds.first { return t }
        if let t = (openIssueId ?? focusedIssueId).flatMap({ ws.issues[$0]?.teamId }) { return t }
        // The team last visited, then the first one in the sidebar.
        if let t = back.reversed().lazy.compactMap({ $0.destination.teamId }).first(where: { ws.teams[$0] != nil }) { return t }
        return TeamRules.sidebarTeams(ws).first?.id
    }

    /// Runs a G, O or M sequence. False when it has nothing to act on.
    @discardableResult
    func runChord(_ action: ChordAction) -> Bool {
        let ws = workspace
        let team = chordTeamId
        func teamPage(_ s: IssueFilter.Scope, board: Bool = false) -> Bool {
            guard let team else { return false }
            go(.team(team)); scope = s
            if board { setLayout(.board) }
            return true
        }
        switch action {
        case .goInbox: go(.inbox)
        case .goMyIssues: go(.myIssues)
        case .goTriage: goToTriage()
        case .goActive: return teamPage(.active)
        case .goBacklog: return teamPage(.backlog)
        case .goAllIssues: return teamPage(.all)
        case .goBoard: return teamPage(.all, board: true)
        case .goCurrentCycle, .goUpcomingCycle:
            guard let team else { return false }
            let page: FavoritePage.TeamPage = action == .goCurrentCycle ? .currentCycle : .upcomingCycle
            if let c = ws.cycle(for: page, team: team) { go(.cycle(c.id)) } else { go(.cycles(team)) }
        case .goCycles:
            guard let team else { return false }
            go(.cycles(team))
        case .goProjects: go(.projects(nil))
        case .goViews: go(.views(nil))
        case .goArchive:
            guard let team else { return false }
            go(.archive(team))
        case .goSettings: go(.settings(destination.teamId.map { .team($0) } ?? .teams))
        case .goDrafts: go(.drafts)
        // G then Q, O then Q: customers (CustomerViews.swift), never for guests.
        case .goCustomers:
            guard ws.customersEnabled else { return false }
            go(.customers)
        case .openCustomer:
            guard ws.customersEnabled else { return false }
            palette = .scope(.customers)
        // G then R, O then R: Reviews (macOS/ReviewViews.swift), for members.
        case .goReviews:
            guard MemberRules.seesWorkspaceWide(ws.me) else { return false }
            go(.reviews)
        case .openReview:
            guard MemberRules.seesWorkspaceWide(ws.me) else { return false }
            palette = .scope(.reviews)
        case .openRecent: palette = .openIssue
        case .openView: palette = .openView
        case .openWorkspace: palette = .workspaces
        case .openFavorite, .openProject, .openTeam, .openUser, .openLabel:
            palette = PaletteScope.of(action).map(PaletteMode.scope)
        case .markBlockedBy, .markBlocking, .markRelated, .markDuplicate:
            guard targetIssueIds.count == 1 else { return false }
            let kind: RelationPick = switch action {
            case .markBlockedBy: .blockedBy
            case .markBlocking: .blocking
            case .markRelated: .related
            default: .duplicateOf
            }
            palette = .relate(kind, targetIssueIds[0])
        // W then O: Work on issue's coding tools (ISS-39, WorkOnIssueMenu.swift).
        case .workOnIssue:
            guard targetIssueIds.count == 1 else { return false }
            palette = .scope(.workOnIssue)
        }
        return true
    }

    /// ⇧S: subscribe to the target issues, or unsubscribe when all are already followed.
    func toggleSubscription(_ ids: [String]) {
        guard !ids.isEmpty else { return }
        let ws = workspace
        if ids.allSatisfy({ ws.isSubscribed($0) }) { ids.forEach { ws.unsubscribe($0) } } else { ids.forEach { ws.subscribe($0) } }
    }

    /// A home setting ("inbox", "team:<id>", "project:<id>", "view:<id>") as a place.
    func destination(home: String) -> Destination? {
        let ws = workspace
        switch home {
        case "inbox": return .inbox
        case "mine": return .myIssues
        case "projects": return .projects(nil)
        case "views": return .views(nil)
        default:
            guard let (kind, id) = home.split(separator: ":", maxSplits: 1).map(String.init).pair else { return nil }
            switch kind {
            case "team": return ws.teams[id] != nil ? .team(id) : nil
            case "project": return ws.projects[id] != nil ? .project(id) : nil
            case "view": return ws.views[id] != nil ? .view(id) : nil
            default: return nil
            }
        }
    }

    /// Loads the workspace home; with `land`, a new member lands on it and sees the welcome once.
    func loadHome(land: Bool = true) async {
        guard let config = sync.config, let h = try? await WorkspaceHome.fetch(config) else { return }
        KeyboardUI.shared.home = h
        if land, let w = h.welcome {
            // The home may name a team this replica has not received yet: wait for it briefly.
            var d = w.home.flatMap { destination(home: $0) }
            var tries = 0
            while d == nil, w.home != nil, tries < 40 {
                try? await Task.sleep(for: .milliseconds(250))
                tries += 1
                d = w.home.flatMap { destination(home: $0) }
            }
            if let d { go(d) }
            KeyboardUI.shared.welcome = w
        }
    }

    func dismissWelcome() {
        KeyboardUI.shared.welcome = nil
        guard let config = sync.config else { return }
        Task { try? await WorkspaceHome.markSeen(config) }
    }
}

private extension Array {
    var pair: (Element, Element)? { count == 2 ? (self[0], self[1]) : nil }
}

// MARK: - Command menu scopes and commands

extension CommandPalette {
    /// What a scoped menu lists ("p sync": projects matching "sync"), best matches first.
    func scopedItems(_ scope: PaletteScope, _ query: String) -> [Item] {
        let ws = app.workspace
        let q = query.lowercased()
        func hit(_ text: String) -> Int? {
            let t = text.lowercased()
            if q.isEmpty || t.hasPrefix(q) || t.contains(" " + q) { return 0 }
            if t.contains(q) { return 1 }
            return Fuzzy.matches(q, t) ? 2 : nil
        }
        func ranked(_ items: [(Item, String)]) -> [Item] {
            items.enumerated().compactMap { i, pair in hit(pair.1).map { ($0, i, pair.0) } }.sorted { ($0.0, $0.1) < ($1.0, $1.1) }.map(\.2)
        }
        switch scope {
        case .issues:
            let found = q.isEmpty ? ws.switcherIssues("", limit: 30) : ws.search(query, limit: 40)
            return found.map { issue in
                Item(id: "issue-\(issue.id)", title: issue.title, subtitle: ws.identifier(issue),
                     icon: AnyView(StatusIcon(state: ws.states[issue.stateId], size: 13).frame(width: 16))) { app.open(issue.id); return true }
            }
        case .projects:
            return ranked(ws.rankedProjects(team: nil).map { p in
                (Item(id: "project-\(p.id)", title: p.name, subtitle: p.status.title, icon: AnyView(ProjectStatusIcon(status: p.status).frame(width: 16))) {
                    app.go(.project(p.id)); return true
                }, p.name)
            })
        case .users:
            return ranked(ws.sortedUsers.map { u in
                (Item(id: "user-\(u.id)", title: u.name, subtitle: u.id == ws.meId ? "You" : u.email, icon: AnyView(Avatar(user: u))) {
                    app.go(.user(u.id)); return true
                }, u.name)
            })
        case .teams:
            return ranked(TeamRules.sidebarTeams(ws).map { t in
                (Item(id: "team-\(t.id)", title: t.name, subtitle: t.key, icon: AnyView(TeamBadge(team: t, size: 14).frame(width: 16))) {
                    app.go(.team(t.id)); app.scope = .all; return true
                }, t.name + " " + t.key)
            })
        case .labels:
            return ranked(ws.sortedLabelsGrouped.filter { !$0.isArchived }.map { l in
                (Item(id: "label-\(l.id)", title: ws.labelPath(l), subtitle: l.teamId.flatMap { ws.teams[$0]?.key } ?? "Workspace",
                      icon: AnyView(Circle().fill(Color(hexString: l.color)).frame(width: 9, height: 9).frame(width: 16))) {
                    app.go(.label(l.id)); return true
                }, ws.labelPath(l))
            })
        case .favorites:
            var items = ranked(app.sidebarFavorites.map { f in
                let folder = f.folderId.flatMap { ws.favorites[$0]?.name }
                return (Item(id: "fav-\(f.id)", title: app.favoriteTitle(f), subtitle: folder, icon: icon("star")) { app.open(favorite: f); return true },
                        app.favoriteTitle(f))
            })
            // Toggle the current item from the same picker (NAV-04).
            if let (kind, id) = app.favoriteHere, q.isEmpty {
                let on = ws.favorite(kind, id) != nil
                items.append(Item(id: "fav-toggle", title: on ? "Remove this page from favorites" : "Add this page to favorites",
                                  shortcut: Shortcuts.label("favorite"), icon: icon(on ? "star.slash" : "star.fill")) { app.toggleFavoriteHere(); return true })
            }
            return items
        case .customers:
            return ranked(ws.sortedCustomers.map { c in
                (Item(id: "customer-\(c.id)", title: c.name, subtitle: c.domains.first, icon: AnyView(CustomerLogo(customer: c, size: 15).frame(width: 16))) {
                    app.go(.customer(c.id)); return true
                }, c.name + " " + c.domains.joined(separator: " "))
            })
        case .reviews:
            var q = ReviewQuery()
            q.showClosed = true
            let mine = ReviewTab.allCases.flatMap { tab -> [PullRequest] in q.tab = tab; return ws.reviewItems(q) }
            return ranked(mine.map { pr in
                (Item(id: "review-\(pr.id)", title: pr.title, subtitle: pr.reference, icon: icon("arrow.triangle.pull")) {
                    app.openReview(repo: pr.repo, number: pr.number); return true
                }, pr.title + " " + pr.reference + " " + pr.authorLogin)
            })
        case .diffFiles, .diffSymbols, .guideSections:
            return diffJumpItems(scope, query)  // DiffViewerViews.swift (REV-37)
        case .workOnIssue:
            return ranked(WorkOnIssueMenu.paletteItems(app).map { t in
                (Item(id: t.id, title: t.title, icon: icon(t.icon)) { t.run(); return true }, t.title)
            })
        case .documents:
            // Pages I can see, most recently edited first, or the ones matching what is typed.
            return ws.paletteDocuments(query).map { d in
                Item(id: "document-\(d.id)", title: d.title.isEmpty ? "Untitled" : d.title, subtitle: ws.placeTitle(ws.place(ofDocument: d.id)),
                     icon: AnyView(DocumentGlyph(document: d, size: 13).frame(width: 16))) {
                    app.go(.document(d.id)); return true
                }
            }
        case .templates:
            let team = ws.composerTeam(preferring: [app.filter.teamId, app.destination.teamId])
            return ranked(ws.templates(for: team).map { t in
                (Item(id: "template-\(t.id)", title: t.name, subtitle: t.teamId.flatMap { ws.teams[$0]?.key } ?? "Workspace", icon: icon("doc.on.doc")) {
                    app.startNewIssue(teamId: t.teamId ?? team, resume: false)
                    app.applyComposerTemplate(t.id)
                    return true
                }, t.name)
            })
        }
    }

    /// Help, pickers, team archive and rolling-cycle favorites, for the command menu.
    var keyboardNavCommands: [Item] {
        let ws = app.workspace
        var items: [Item] = [
            Item(id: "help", title: "Open help", shortcut: Shortcuts.label("help"), icon: icon("questionmark.circle")) { KeyboardUI.shared.toggleHelp(); return true },
            Item(id: "shortcuts", title: "Show keyboard shortcuts", shortcut: Shortcuts.label("shortcuts"), icon: icon("keyboard")) { KeyboardUI.shared.toggleHelp(shortcutsOnly: true); return true },
            Item(id: "open-favorite", title: "Open favorite…", shortcut: Shortcuts.chord(.openFavorite)?.label, icon: icon("star")) { app.palette = .scope(.favorites); return false },
            Item(id: "open-project", title: "Open project…", shortcut: Shortcuts.chord(.openProject)?.label, icon: icon("shippingbox")) { app.palette = .scope(.projects); return false },
            Item(id: "open-team", title: "Open team…", shortcut: Shortcuts.chord(.openTeam)?.label, icon: icon("square.stack.3d.up")) { app.palette = .scope(.teams); return false },
            Item(id: "open-user", title: "Open person…", shortcut: Shortcuts.chord(.openUser)?.label, icon: icon("person")) { app.palette = .scope(.users); return false },
            Item(id: "open-label", title: "Open label…", shortcut: Shortcuts.chord(.openLabel)?.label, icon: icon("tag")) { app.palette = .scope(.labels); return false },
            Item(id: "open-customer", title: "Open customer…", shortcut: Shortcuts.chord(.openCustomer)?.label, icon: icon("building.2")) { app.palette = .scope(.customers); return false },
            Item(id: "new-from-template", title: "Create issue from template…", shortcut: Shortcuts.label("create-template"), icon: icon("doc.on.doc")) { app.palette = .scope(.templates); return false },
            Item(id: "new-favorite-folder", title: "Create favorites folder…", icon: icon("folder.badge.plus")) {
                KeyboardUI.shared.folderPrompt = .init(folderId: nil, name: ""); return true
            },
        ]
        if !ws.customersEnabled { items.removeAll { $0.id == "open-customer" } }
        items += customerCommands
        if let team = app.chordTeamId.flatMap({ ws.teams[$0] }) {
            items.append(Item(id: "go-archive", title: "Go to \(team.name) archive", shortcut: Shortcuts.chord(.goArchive)?.label, icon: icon("archivebox")) { app.go(.archive(team.id)); return true })
            if team.cyclesEnabled {
                for page in [FavoritePage.TeamPage.currentCycle, .upcomingCycle] {
                    let target = FavoritePage.team(team.id, page).targetId
                    let on = ws.favorite(.page, target) != nil
                    items.append(Item(id: "fav-\(page.rawValue)", title: on ? "Remove \(page.title.lowercased()) from favorites" : "Add \(page.title.lowercased()) to favorites",
                                      subtitle: team.key, icon: icon(on ? "star.slash" : "star")) { ws.toggleFavorite(.page, target); return true })
                }
            }
        }
        if app.targetIssueIds.count >= 1 {
            let ids = app.targetIssueIds
            let all = ids.allSatisfy { ws.isSubscribed($0) }
            items.append(Item(id: "subscribe", title: all ? "Unsubscribe" : "Subscribe", shortcut: Shortcuts.label("subscribe"), icon: icon(all ? "bell.slash" : "bell")) {
                app.toggleSubscription(ids); return true
            })
        }
        return items
    }
}

// MARK: - Help panel

/// "?" and ⌘/: every shortcut from the registry, grouped by section and searchable.
struct ShortcutHelpPanel: View {
    @Environment(AppModel.self) private var app
    var compact = false
    @FocusState private var focused: Bool

    var body: some View {
        @Bindable var ui = KeyboardUI.shared
        let sections = Shortcuts.sections(matching: ui.helpQuery)
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text("Keyboard shortcuts").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                keycap("?")
                Text("or").font(.inter(12)).foregroundStyle(Color.cText3)
                keycap("⌘"); keycap("/")
                Button { ui.helpOpen = false } label: {
                    Image(systemName: "xmark").font(.system(size: 11, weight: .semibold)).foregroundStyle(Color.cText3).frame(width: 22, height: 22)
                }
                .buttonStyle(.plain).padding(.leading, 6).accessibilityLabel("Close")
            }
            .padding(.horizontal, 18).padding(.top, 16).padding(.bottom, 12)
            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass").font(.system(size: 12)).foregroundStyle(Color.cText3)
                TextField("Search shortcuts", text: $ui.helpQuery).textFieldStyle(.plain).font(.inter(13)).focused($focused)
            }
            .padding(.horizontal, 10).frame(height: 30)
            .background(Color.cHover, in: RoundedRectangle(cornerRadius: 7))
            .padding(.horizontal, 14).padding(.bottom, 8)
            Divider().overlay(Color.cBorder)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(sections, id: \.0) { section, list in
                        Text(section.rawValue).font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                            .padding(.horizontal, 18).padding(.top, 14).padding(.bottom, 4)
                        ForEach(list) { s in
                            HStack(spacing: 6) {
                                Text(s.title).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                                Spacer(minLength: 8)
                                ForEach(Array(s.keys.enumerated()), id: \.offset) { i, k in
                                    if i > 0, s.chord != nil { Text("then").font(.inter(11)).foregroundStyle(Color.cText3) }
                                    keycap(k)
                                }
                            }
                            .padding(.horizontal, 18).frame(height: 30)
                        }
                    }
                    if sections.isEmpty {
                        Text("No shortcuts match “\(ui.helpQuery)”").font(.inter(13)).foregroundStyle(Color.cText3).padding(18)
                    }
                }
                .padding(.bottom, 10)
            }
        }
        .frame(width: compact ? nil : 400)
        .frame(maxHeight: .infinity)
        .background {
            if !compact { RoundedRectangle(cornerRadius: 12).fill(Color.cPanelRaised).shadow(color: .black.opacity(0.18), radius: 24, y: 10) }
        }
        .overlay { if !compact { RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorderStrong.opacity(0.7), lineWidth: 1) } }
        .onAppear { if !AppModel.automated { DispatchQueue.main.async { focused = true } } }
    }

    private func keycap(_ k: String) -> some View {
        Text(k).font(.inter(11.5, .medium)).foregroundStyle(Color.cText2)
            .padding(.horizontal, 5).frame(minWidth: 20, minHeight: 20)
            .background(Color.cHover, in: RoundedRectangle(cornerRadius: 4))
            .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Color.cBorder, lineWidth: 0.5))
    }
}

// MARK: - Welcome and default home

/// The welcome note a new member sees once, over the page the workspace set as home.
struct WelcomeCard: View {
    @Environment(AppModel.self) private var app
    let welcome: WorkspaceHome.Welcome

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                TangentMark().frame(width: 18, height: 18)
                Text("Welcome to the workspace").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
            }
            if let m = welcome.message, !m.isEmpty {
                Text((try? AttributedString(markdown: m, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(m))
                    .font(.inter(13)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                if let h = welcome.home, let d = app.destination(home: h) {
                    let place = if case .team(let t) = d { "\(app.workspace.teams[t]?.name ?? "the team")'s issues" } else { app.title(for: d) }
                    Text("You start in \(place).").font(.inter(12)).foregroundStyle(Color.cText3)
                }
                Spacer()
                Button("Got it") { app.dismissWelcome() }.buttonStyle(.borderedProminent).controlSize(.small)
            }
        }
        .padding(16)
        .frame(width: 380, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 12).fill(Color.cPanelRaised).shadow(color: .black.opacity(0.18), radius: 22, y: 10))
        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorderStrong.opacity(0.7), lineWidth: 1))
    }
}

/// Settings › Preferences › New members: where new members land and what they read first.
struct WorkspaceHomeSection: View {
    @Environment(AppModel.self) private var app
    @State private var home = ""
    @State private var message = ""
    @State private var status: String?

    var body: some View {
        let editable = KeyboardUI.shared.home?.editable ?? false
        SettingsSection(title: "New members", detail: editable ? "Where people land the first time they open the workspace, and a note they read once." : "Set by workspace admins.") {
            SettingsRow(label: "Default home", detail: "New members start on this page.") {
                Picker("", selection: $home) {
                    Text("Tangent's default").tag("")
                    ForEach(choices, id: \.0) { Text($0.1).tag($0.0) }
                }
                .labelsHidden().fixedSize().disabled(!editable)
            }
            SettingsRow(label: "Welcome message", detail: "Markdown. Shown once to each new member.", last: true) {
                // A field like the announcement body's: the hover tint alone vanished on a dark card.
                TextEditor(text: $message).font(.inter(13)).frame(width: 260, height: 70).scrollContentBackground(.hidden)
                    .padding(4).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1)).disabled(!editable)
            }
            if editable {
                HStack {
                    if let status { Text(status).font(.inter(12)).foregroundStyle(Color.cText3) }
                    Spacer()
                    BarButton(title: "Save") { Task { await save() } }.fixedSize()
                }
                .padding(.horizontal, 14).padding(.vertical, 10)
            }
        }
        .task(id: app.workspace.meId) {
            await app.loadHome(land: false)
            home = KeyboardUI.shared.home?.defaultHome ?? ""
            message = KeyboardUI.shared.home?.welcomeMessage ?? ""
        }
    }

    /// Pages, open teams, and projects and shared views open to every member (TangentKit
    /// `WorkspaceHome.choices`, the places the server accepts).
    private var choices: [(String, String)] {
        WorkspaceHome.choices(in: app.workspace).map { ($0.id, $0.title) }
    }

    func save() async {
        guard let config = app.sync.config else { return }
        do {
            KeyboardUI.shared.home = try await WorkspaceHome.save(config, defaultHome: .some(home.isEmpty ? nil : home), welcomeMessage: .some(message.isEmpty ? nil : message))
            status = "Saved"
        } catch {
            status = (error as? Membership.Failure)?.message ?? "Couldn't save."
        }
    }
}

// MARK: - Profile

/// The top of a person's page: who they are and how many issues they hold (VIEW-19).
struct UserProfileHeader: View {
    @Environment(AppModel.self) private var app
    let userId: String

    var body: some View {
        let ws = app.workspace
        let user = ws.users[userId]
        // An agent's page counts what is delegated to it (AgentSessionViews.swift).
        let agent = user?.isAgent == true
        let issues = agent ? ws.delegatedIssues(userId) : ws.assignedIssues(userId)
        let open = issues.filter { ws.states[$0.stateId]?.type.isClosed == false }.count
        HStack(spacing: 10) {
            if agent { AgentAvatar(user: user, size: 22) } else { Avatar(user: user, size: 22) }
            Text(user?.name ?? "Person").font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
            if agent { Text("Agent").font(.inter(12.5)).foregroundStyle(Color.cText3) }
            if let e = user?.email { Text(e).font(.inter(12.5)).foregroundStyle(Color.cText3) }
            Text("\(open) open · \(issues.count) \(agent ? "delegated" : "assigned")").font(.inter(12.5)).foregroundStyle(Color.cText3)
        }
    }
}
