import SwiftUI
import AppKit
import TangentKit

// Team home (NAV-05, NAV-06, NAV-07, DOC-02) and workspace home (NAV-13, DOC-03): pinned pages and
// links up front, resources in sections, a team's shortcuts, members and documents (groupable by
// cycle, CYC-23). The server owns the rules (server/src/team_home.rs); the kit holds the lists
// (TeamHome.swift). Automation drives every control through `home …` (Automation+Home.swift).

enum TeamHomeTab: String, CaseIterable, Hashable {
    case overview, documents, members
    var title: String { rawValue.capitalized }
}

/// What the home pages show: each team's tab, the documents grouping, and the inline forms.
@MainActor
@Observable
final class TeamHomeUI {
    static let shared = TeamHomeUI()
    var tabs: [String: TeamHomeTab] = [:]
    var groupByCycle = false
    /// The home whose "Add a link" form is open.
    var addingLink: HomeKind?
    var linkURL = ""
    var linkLabel = ""
    var linkPinned = false
    /// The home whose "New section" field is open.
    var addingSection: HomeKind?
    var sectionName = ""

    func tab(_ team: String) -> TeamHomeTab { tabs[team] ?? .overview }

    func startLink(_ home: HomeKind, pinned: Bool = false) {
        addingLink = home; linkURL = ""; linkLabel = ""; linkPinned = pinned
    }

    var linkValid: Bool {
        let u = linkURL.trimmingCharacters(in: .whitespaces)
        return !u.contains(" ") && u.range(of: "^[a-zA-Z][a-zA-Z0-9+.-]*:", options: .regularExpression) != nil
    }

    @discardableResult
    func submitLink(_ ws: Workspace) -> String? {
        guard let home = addingLink, linkValid else { return nil }
        let id = ws.addHomeLink(home: home, url: linkURL, label: linkLabel, pinned: linkPinned)
        addingLink = nil; linkURL = ""; linkLabel = ""; linkPinned = false
        return id
    }

    @discardableResult
    func submitSection(_ ws: Workspace) -> String? {
        let n = sectionName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let home = addingSection, !n.isEmpty else { return nil }
        let id = ws.addHomeSection(home: home, name: n)
        addingSection = nil; sectionName = ""
        return id
    }
}

// MARK: - Team home

struct TeamHomePage: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let ui = TeamHomeUI.shared
        let tab = ui.tab(teamId)
        if let team = ws.teams[teamId] {
            VStack(spacing: 0) {
                HStack(spacing: 5) {
                    ForEach(TeamHomeTab.allCases, id: \.self) { t in
                        Pill(label: label(t), on: tab == t) { ui.tabs[teamId] = t }
                    }
                    Spacer()
                    switch tab {
                    case .overview:
                        if ws.canEditHome(.team(teamId)) {
                            BarButton(title: "New section", glyph: "plus") { ui.addingSection = .team(teamId); ui.sectionName = "" }
                            HomeAddMenu(home: .team(teamId))
                        }
                    case .documents:
                        Pill(label: "Group by cycle", on: ui.groupByCycle) { ui.groupByCycle.toggle() }.opacity(team.cyclesEnabled ? 1 : 0)
                        BarButton(title: "New page", glyph: "plus") {
                            if let id = ws.createDocument(title: "Untitled", place: .team(teamId)) { app.go(.document(id)) }
                        }
                    case .members:
                        BarButton(title: "Manage members", glyph: "settings") { app.go(.settings(.team(teamId))) }
                    }
                }
                .padding(.horizontal, Tokens.panelInset).frame(height: 44)
                .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                switch tab {
                case .overview: TeamOverview(team: team)
                case .documents: TeamDocumentsTab(team: team)
                case .members: TeamMembersTab(team: team)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        } else {
            PageEmpty(glyph: "users", title: "This team isn't available", detail: "It may have been deleted, or you left it.")
        }
    }

    private func label(_ t: TeamHomeTab) -> String {
        let ws = app.workspace
        switch t {
        case .overview: return "Overview"
        case .documents: return "Documents \(ws.teamDocuments(teamId).count)"
        case .members: return "Members \(ws.homeMembers(team: teamId).count)"
        }
    }
}

/// The Overview tab: the team, its shortcuts, pinned items, resources, members and recent pages.
struct TeamOverview: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        let members = ws.homeMembers(team: team.id)
        let agents = ws.agents(inTeam: team.id)
        ScrollView {
            VStack(alignment: .leading, spacing: 28) {
                HStack(spacing: 12) {
                    TeamIcon(team: team, size: 32)
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 6) {
                            Text(team.name).font(.inter(20, .semibold)).foregroundStyle(Color.cText)
                            if team.isPrivate { PrivateTeamMark() }
                        }
                        Text("\(team.key) · \(TeamCount.text(members: members.count, agents: agents.count))").font(.inter(12.5)).foregroundStyle(Color.cText3)
                    }
                    Spacer()
                    Button { TeamHomeUI.shared.tabs[team.id] = .members } label: { AvatarStack(users: Array(members.prefix(6))) }
                        .buttonStyle(.plain).help("Members")
                }
                if let what = team.description {
                    Text(what).font(.inter(14)).foregroundStyle(Color.cText2).lineSpacing(3).textSelection(.enabled)
                        .frame(maxWidth: 620, alignment: .leading).fixedSize(horizontal: false, vertical: true)
                        .padding(.top, -12)
                }
                TeamShortcuts(team: team)
                if !agents.isEmpty {
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Text("Agents").font(.inter(13, .medium)).foregroundStyle(Color.cText2)
                            Spacer()
                            if agents.count > 6 {
                                Button("View all \(agents.count)") { TeamHomeUI.shared.tabs[team.id] = .members }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText3)
                            }
                        }
                        ForEach(agents.prefix(6)) { TeamAgentRow(member: $0) }
                    }
                }
                HomeBoard(home: .team(team.id))
                let docs = ws.teamDocuments(team.id).sorted { $0.updatedAt > $1.updatedAt }
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text("Recent documents").font(.inter(13, .medium)).foregroundStyle(Color.cText2)
                        Spacer()
                        if !docs.isEmpty {
                            Button("View all") { TeamHomeUI.shared.tabs[team.id] = .documents }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText3)
                        }
                    }
                    ForEach(docs.prefix(5)) { DocumentMiniRow(document: $0) }
                    if docs.isEmpty {
                        AddRow(title: "New team document") { if let id = ws.createDocument(title: "Untitled", place: .team(team.id)) { app.go(.document(id)) } }
                    }
                }
            }
            .padding(.horizontal, 40).padding(.vertical, 28)
            .frame(maxWidth: 860, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
    }
}

/// Buttons to the team's pages: Issues, Triage, Cycles, Projects, Views, Archive and settings.
struct TeamShortcuts: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        var items: [(String, String, Destination)] = []
        if ws.triageEnabled(team.id) { items.append(("Triage", "circle-dot-dashed", .triage(team.id))) }
        items.append(("Issues", "copy", .team(team.id)))
        if team.cyclesEnabled { items.append(("Cycles", "rotate-ccw", .cycles(team.id))) }
        items.append(("Projects", "box", .projects(team.id)))
        items.append(("Views", "layers", .views(team.id)))
        items.append(("Archive", "archive", .archive(team.id)))
        items.append(("Settings", "settings", .settings(.team(team.id))))
        return HStack(spacing: 8) {
            ForEach(items, id: \.0) { item in
                ShortcutChip(title: item.0, glyph: item.1) {
                    if case .archive(let t) = item.2 { app.openArchive(t) } else { app.go(item.2) }
                }
            }
            Spacer(minLength: 0)
        }
    }
}

struct ShortcutChip: View {
    let title: String
    let glyph: String
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Glyph(name: glyph, size: 13).foregroundStyle(Color.cText2)
                Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
            }
            .padding(.horizontal, 10).frame(height: 30)
            .background(hover ? Color.cHover : Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}

struct AvatarStack: View {
    let users: [User]
    var body: some View {
        HStack(spacing: -6) {
            ForEach(users) { u in
                Avatar(user: u, size: 22).overlay(Circle().strokeBorder(Color.cPanel, lineWidth: 1.5))
            }
        }
    }
}

/// The Documents tab: the team's pages, in one list or grouped by cycle (CYC-23).
struct TeamDocumentsTab: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        let groups = ws.teamDocumentGroups(team.id, byCycle: TeamHomeUI.shared.groupByCycle && team.cyclesEnabled)
        if groups.isEmpty {
            PageEmpty(glyph: "file-text", title: "No team documents", detail: "Runbooks, meeting notes and design links that belong to the whole team, not one project.",
                      art: .documents, actionTitle: "New page") { if let id = ws.createDocument(title: "Untitled", place: .team(team.id)) { app.go(.document(id)) } }
        } else {
            ScrollView {
                LazyVStack(spacing: 0) {
                    DocumentListHeader()
                    ForEach(groups, id: \.title) { g in
                        if groups.count > 1 || g.cycleId != nil { PageSectionHeader(title: g.title, count: g.documents.count, band: true) }
                        ForEach(g.documents) { top in
                            ForEach(ws.tree(of: top.id), id: \.document.id) { item in
                                DocumentListRow(document: item.document, depth: item.depth)
                                    .contextMenu { TeamDocumentCycleMenu(document: item.document, team: team) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// "Cycle" in a team page's menu: attach it to one of the team's cycles, or none.
struct TeamDocumentCycleMenu: View {
    @Environment(AppModel.self) private var app
    let document: TangentKit.Document
    let team: Team

    var body: some View {
        let ws = app.workspace
        DocumentMenuItems(documentId: document.id)
        if document.parentId == nil, team.cyclesEnabled, ws.canEditDocument(document.id) {
            Divider()
            Menu("Cycle") {
                Button("No cycle") { ws.setDocumentCycle(document.id, cycleId: nil) }
                ForEach(ws.cycles(team: team.id).sorted { $0.startsAt > $1.startsAt }) { c in
                    Button((document.cycleId == c.id ? "✓ " : "") + c.displayName) { ws.setDocumentCycle(document.id, cycleId: c.id) }
                }
            }
        }
    }
}

/// The Members tab: everyone on the team, with their role and when they joined (NAV-06).
struct TeamMembersTab: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        let members = ws.homeMembers(team: team.id)
        ScrollView {
            LazyVStack(spacing: 0) {
                HStack(spacing: 12) {
                    Text("Name").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Email").frame(width: 220, alignment: .leading)
                    Text("Team role").frame(width: 90, alignment: .leading)
                    Text("Joined").frame(width: 90, alignment: .leading)
                }
                .font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                .padding(.horizontal, PageRow<EmptyView>.contentLeading).frame(height: 32)
                .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                ForEach(members) { u in
                    let m = ws.membership(team: team.id, user: u.id)
                    PageRow(height: Tokens.rowHeight, action: { app.go(.user(u.id)) }) {
                        HStack(spacing: 10) {
                            Avatar(user: u, size: 22)
                            Text(u.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                            if u.isGuest { Text("Guest").font(.inter(11.5)).foregroundStyle(Color.cText3) }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        Text(u.email ?? "").font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1).frame(width: 220, alignment: .leading)
                        Text(m?.role == "owner" ? "Owner" : "Member").font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 90, alignment: .leading)
                        Text(m.map { DateText.relative($0.createdAt) } ?? "").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 90, alignment: .leading)
                    }
                }
                let agents = ws.agents(inTeam: team.id)
                if !agents.isEmpty {
                    Text("Agents").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, PageRow<EmptyView>.contentLeading).padding(.top, 16).frame(height: 48)
                        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                    ForEach(agents) { a in
                        HStack(spacing: 12) {
                            TeamAgentRow(member: a).frame(maxWidth: .infinity, alignment: .leading)
                            Text(DateText.relative(a.joinedAt)).font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 90, alignment: .leading)
                        }
                        .padding(.horizontal, PageRow<EmptyView>.contentLeading).frame(height: Tokens.rowHeight)
                    }
                }
            }
        }
    }
}

// MARK: - Workspace home

struct WorkspaceHomePage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Spacer()
                if ws.me?.isGuest == false {
                    BarButton(title: "Import with Agent", glyph: "download") { AgentChatModel.shared.startImport(app) }
                }
                if ws.canEditHome(.workspace) {
                    BarButton(title: "New section", glyph: "plus") { TeamHomeUI.shared.addingSection = .workspace; TeamHomeUI.shared.sectionName = "" }
                    HomeAddMenu(home: .workspace)
                }
            }
            .padding(.horizontal, Tokens.panelInset).frame(height: 44)
            .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
            ScrollView {
                VStack(alignment: .leading, spacing: 28) {
                    HStack(spacing: 12) {
                        WorkspaceLogo(info: ws.info, size: 32)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(ws.info?.name ?? "Workspace").font(.inter(20, .semibold)).foregroundStyle(Color.cText)
                            Text("Pages and links for everyone in the workspace").font(.inter(12.5)).foregroundStyle(Color.cText3)
                        }
                    }
                    HomeBoard(home: .workspace)
                }
                .padding(.horizontal, 40).padding(.vertical, 28)
                .frame(maxWidth: 860, alignment: .leading)
                .frame(maxWidth: .infinity)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
    }
}

// MARK: - The board both homes share

/// "Add" on a home: a link, an existing page, or a new page placed with the home.
struct HomeAddMenu: View {
    @Environment(AppModel.self) private var app
    let home: HomeKind

    var body: some View {
        let ws = app.workspace
        let candidates = ws.homeDocumentCandidates(home: home)
        Menu {
            Button("Add a link…") { TeamHomeUI.shared.startLink(home) }
            Button("Pin a link…") { TeamHomeUI.shared.startLink(home, pinned: true) }
            Menu("Add a page") {
                if candidates.isEmpty { Text("No pages to add") }
                ForEach(candidates) { d in Button(d.title) { ws.addHomeDocument(home: home, documentId: d.id) } }
            }
            Button("New page") { HomeActions.newPage(app, home: home, title: "Untitled", open: true) }
        } label: {
            HStack(spacing: 6) {
                Glyph(name: "plus", size: 14)
                Text("Add").font(.inter(13, .medium))
            }
            // A page bar's create button is the outlined BarButton on every planning page;
            // filled accent stays for an empty state's one action and a sheet's confirm.
            .foregroundStyle(Color.cText2)
            .padding(.horizontal, 10).frame(height: 28)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

enum HomeActions {
    /// A new page placed where the home is (the team, or the workspace) and put on the home.
    @MainActor @discardableResult
    static func newPage(_ app: AppModel, home: HomeKind, title: String, pinned: Bool = false, open: Bool) -> String? {
        let ws = app.workspace
        let place: DocumentPlace = home.teamId.map(DocumentPlace.team) ?? .workspace
        guard let id = ws.createDocument(title: title, place: place) else { return nil }
        ws.addHomeDocument(home: home, documentId: id, pinned: pinned)
        if open { app.go(.document(id)) }
        return id
    }
}

/// Pinned cards, the add forms, and resources by section.
struct HomeBoard: View {
    @Environment(AppModel.self) private var app
    let home: HomeKind
    @State private var renaming: String?
    @State private var newName = ""

    var body: some View {
        let ws = app.workspace
        let ui = TeamHomeUI.shared
        let pinned = ws.pinnedResources(home: home)
        let sections = ws.homeSections(home: home)
        let loose = ws.homeListItems(home: home, section: nil)
        let editable = ws.canEditHome(home)
        VStack(alignment: .leading, spacing: 24) {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 6) {
                    Glyph(name: "pin", size: 13).foregroundStyle(Color.cText3)
                    Text("Pinned").font(.inter(13, .medium)).foregroundStyle(Color.cText2)
                    Spacer()
                }
                if pinned.isEmpty {
                    Text(editable ? "Pin the pages and links people need most. Right-click any item below to pin it." : "Nothing pinned yet.")
                        .font(.inter(12.5)).foregroundStyle(Color.cText3)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 12).frame(height: 44)
                        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, style: StrokeStyle(lineWidth: 1, dash: [4, 3])))
                } else {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 220), spacing: 10)], alignment: .leading, spacing: 10) {
                        ForEach(Array(pinned.enumerated()), id: \.element.id) { i, r in
                            PinnedCard(resource: r, index: i, count: pinned.count, editable: editable)
                                .homeDrag(HomeDragItem.pin(r.id), enabled: editable) { item in
                                    guard case .pin(let id) = item else { return false }
                                    ws.movePin(id, to: i); return true
                                }
                        }
                    }
                }
            }
            if ui.addingLink == home { HomeLinkForm() }
            if ui.addingSection == home { HomeSectionForm() }
            ForEach(Array(sections.enumerated()), id: \.element.id) { si, s in
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        if editable { Image(systemName: "line.3.horizontal").font(.system(size: 10, weight: .medium)).foregroundStyle(Color.cText3).help("Drag to reorder") }
                        Text(s.name).font(.inter(13, .medium)).foregroundStyle(Color.cText2)
                        Spacer()
                        if editable {
                            Menu {
                                Button("Add a link…") { ui.startLink(home) }
                                Button("Rename section…") { newName = s.name; renaming = s.id }
                                Button("Delete section", role: .destructive) { ws.deleteHomeSection(s.id) }
                            } label: { Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3).frame(width: 22, height: 22) }
                                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                        }
                    }
                    .homeDrag(HomeDragItem.section(s.id), enabled: editable) { item in
                        switch item {
                        case .section(let id): ws.moveHomeSection(id, to: si)
                        case .item(let id): ws.moveHomeResource(id, toSection: s.id, at: 0)
                        case .pin: return false
                        }
                        return true
                    }
                    let items = ws.homeListItems(home: home, section: s.id)
                    ForEach(Array(items.enumerated()), id: \.element.id) { i, r in
                        HomeResourceRow(resource: r, editable: editable)
                            .homeDrag(HomeDragItem.item(r.id), enabled: editable) { item in
                                guard case .item(let id) = item else { return false }
                                ws.moveHomeResource(id, toSection: s.id, at: i); return true
                            }
                    }
                    if items.isEmpty {
                        Text("Empty section. Drag an item here, or right-click it and choose Move to section.").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.horizontal, 8).frame(height: 30)
                    }
                }
            }
            if !loose.isEmpty || sections.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    Text(sections.isEmpty ? "Resources" : "Other").font(.inter(13, .medium)).foregroundStyle(Color.cText2)
                    ForEach(Array(loose.enumerated()), id: \.element.id) { i, r in
                        HomeResourceRow(resource: r, editable: editable)
                            .homeDrag(HomeDragItem.item(r.id), enabled: editable) { item in
                                guard case .item(let id) = item else { return false }
                                ws.moveHomeResource(id, toSection: nil, at: i); return true
                            }
                    }
                    if loose.isEmpty && editable {
                        AddRow(title: home == .workspace ? "Add policies, onboarding guides and links for everyone" : "Add runbooks, design files and links for the team") {
                            ui.startLink(home)
                        }
                    }
                }
            }
        }
        .alert("Rename section", isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } })) {
            TextField("Section name", text: $newName)
            Button("Save") { if let id = renaming { ws.renameHomeSection(id, newName) }; renaming = nil }
            Button("Cancel", role: .cancel) { renaming = nil }
        }
    }
}

/// What is dragged on a home: a pin, a section or a section's item (as plain text, so the
/// pasteboard needs no custom type).
enum HomeDragItem: Equatable {
    case pin(String), section(String), item(String)

    var text: String {
        switch self {
        case .pin(let id): "tangent-home-pin:" + id
        case .section(let id): "tangent-home-section:" + id
        case .item(let id): "tangent-home-item:" + id
        }
    }

    init?(text: String) {
        let parts = text.split(separator: ":", maxSplits: 1).map(String.init)
        guard parts.count == 2 else { return nil }
        switch parts[0] {
        case "tangent-home-pin": self = .pin(parts[1])
        case "tangent-home-section": self = .section(parts[1])
        case "tangent-home-item": self = .item(parts[1])
        default: return nil
        }
    }
}

extension View {
    /// Drag this to reorder; a drop on it puts the dragged thing at its place (`perform`).
    @ViewBuilder func homeDrag(_ item: HomeDragItem, enabled: Bool, perform: @escaping (HomeDragItem) -> Bool) -> some View {
        if enabled {
            self.draggable(item.text)
                .dropDestination(for: String.self) { texts, _ in
                    guard let t = texts.first, let dropped = HomeDragItem(text: t), dropped != item else { return false }
                    return perform(dropped)
                }
        } else {
            self
        }
    }
}

struct HomeLinkForm: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var ui = TeamHomeUI.shared
        HStack(spacing: 8) {
            Glyph(name: "link", size: 13).foregroundStyle(Color.cText3)
            TextField("https://…", text: $ui.linkURL).textFieldStyle(.plain).font(.inter(13)).onSubmit { ui.submitLink(app.workspace) }
            TextField("Label (optional)", text: $ui.linkLabel).textFieldStyle(.plain).font(.inter(13)).frame(width: 170).onSubmit { ui.submitLink(app.workspace) }
            Toggle("Pin", isOn: $ui.linkPinned).toggleStyle(.checkbox).font(.inter(12.5))
            BarButton(title: "Add", prominent: true) { ui.submitLink(app.workspace) }.disabled(!ui.linkValid)
            Button { ui.addingLink = nil } label: { Image(systemName: "xmark").font(.system(size: 11, weight: .medium)).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain)
        }
        .padding(.horizontal, 10).frame(height: 38)
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorderStrong, lineWidth: 1))
    }
}

struct HomeSectionForm: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var ui = TeamHomeUI.shared
        HStack(spacing: 8) {
            TextField("Section name", text: $ui.sectionName).textFieldStyle(.plain).font(.inter(13)).onSubmit { ui.submitSection(app.workspace) }
            BarButton(title: "Create section", prominent: true) { ui.submitSection(app.workspace) }
            Button { ui.addingSection = nil } label: { Image(systemName: "xmark").font(.system(size: 11, weight: .medium)).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain)
        }
        .padding(.horizontal, 10).frame(height: 38)
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorderStrong, lineWidth: 1))
    }
}

/// Opening a resource: a page in the app, a link in the browser.
@MainActor
private func open(_ r: HomeResource, _ app: AppModel, _ openURL: OpenURLAction) {
    if let d = r.documentId { app.go(.document(d)) } else if let u = r.url.flatMap(URL.init(string:)) { openURL(u) }
}

/// The menu of a resource, on cards and rows.
struct HomeResourceMenu: View {
    @Environment(AppModel.self) private var app
    let resource: HomeResource

    var body: some View {
        let ws = app.workspace
        let home = resource.home
        Button(resource.pinned ? "Unpin" : "Pin") { ws.setHomePinned(resource.id, !resource.pinned) }
        let sections = ws.homeSections(home: home)
        if !sections.isEmpty {
            Menu("Move to section") {
                Button("No section") { ws.moveHomeResource(resource.id, toSection: nil) }
                ForEach(sections) { s in Button(s.name) { ws.moveHomeResource(resource.id, toSection: s.id) } }
            }
        }
        if let u = resource.url { Button("Copy link") { app.copy(u) } }
        if let d = resource.documentId { Button("Copy link") { app.copy(Workspace.documentLink(d)) } }
        Divider()
        Button("Remove from home", role: .destructive) { ws.deleteHomeResource(resource.id) }
    }
}

struct PinnedCard: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let resource: HomeResource
    let index: Int
    let count: Int
    let editable: Bool
    @State private var hover = false

    var body: some View {
        let ws = app.workspace
        let doc = resource.documentId.flatMap { ws.documents[$0] }
        Button { open(resource, app, openURL) } label: {
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    if let doc { DocumentGlyph(document: doc, size: 16) } else { Glyph(name: "link", size: 15).foregroundStyle(Color.cText2) }
                    Spacer()
                    if editable && hover {
                        Button { ws.setHomePinned(resource.id, false) } label: { Glyph(name: "pin", size: 13).foregroundStyle(Color.cText3) }
                            .buttonStyle(.plain).help("Unpin")
                    }
                }
                Text(ws.homeTitle(resource)).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(2)
                    .multilineTextAlignment(.leading)
                Text(doc.map { "Page · edited \(DateText.relative($0.updatedAt))" } ?? resource.url.flatMap { URL(string: $0)?.host() } ?? resource.url ?? "")
                    .font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            .padding(12)
            .frame(maxWidth: .infinity, minHeight: 96, alignment: .topLeading)
            .background(hover ? Color.cHover : Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
        .contextMenu {
            if editable {
                if index > 0 { Button("Move left") { ws.movePin(resource.id, to: index - 1) } }
                if index < count - 1 { Button("Move right") { ws.movePin(resource.id, to: index + 1) } }
                HomeResourceMenu(resource: resource)
            }
        }
    }
}

struct HomeResourceRow: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let resource: HomeResource
    let editable: Bool
    @State private var hover = false

    var body: some View {
        let ws = app.workspace
        let doc = resource.documentId.flatMap { ws.documents[$0] }
        Button { open(resource, app, openURL) } label: {
            HStack(spacing: 10) {
                if let doc { DocumentGlyph(document: doc, size: 13).frame(width: 18) } else { Glyph(name: "link", size: 13).foregroundStyle(Color.cText2).frame(width: 18) }
                Text(ws.homeTitle(resource)).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                Text(doc.map { _ in "Page" } ?? resource.url.flatMap { URL(string: $0)?.host() } ?? "").font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                Spacer(minLength: 0)
                if resource.pinned { Glyph(name: "pin", size: 12).foregroundStyle(Color.cText3) }
                if editable && hover && !resource.pinned {
                    Button { ws.setHomePinned(resource.id, true) } label: { Glyph(name: "pin", size: 12).foregroundStyle(Color.cText3) }
                        .buttonStyle(.plain).help("Pin")
                }
            }
            .padding(.horizontal, 8).frame(height: 32)
            .background(hover ? Color.cHover : .clear, in: RoundedRectangle(cornerRadius: 6))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
        .contextMenu { if editable { HomeResourceMenu(resource: resource) } }
    }
}

// MARK: - A cycle's documents and links (CYC-23)

struct CycleResources: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let cycleId: String

    var body: some View {
        let ws = app.workspace
        let ui = TeamHomeUI.shared
        let readOnly = ws.cycles[cycleId]?.archivedAt != nil
        let docs = ws.documents(ofCycle: cycleId)
        let links = ws.homeResources(home: .cycle(cycleId))
        VStack(alignment: .leading, spacing: 14) {
            VStack(alignment: .leading, spacing: 4) {
                if !readOnly || !docs.isEmpty {
                    SectionTitle(title: "Documents", action: readOnly || docs.isEmpty ? nil : { create() })
                }
                ForEach(docs) { DocumentMiniRow(document: $0) }
                if docs.isEmpty && !readOnly { AddRow(title: "New cycle document", action: create) }
            }
            VStack(alignment: .leading, spacing: 4) {
                if !readOnly || !links.isEmpty {
                    SectionTitle(title: "Links", action: readOnly || links.isEmpty || ui.addingLink == .cycle(cycleId) ? nil : { ui.startLink(.cycle(cycleId)) })
                }
                ForEach(links) { r in
                    Button { open(r, app, openURL) } label: {
                        HStack(spacing: 8) {
                            Glyph(name: "link", size: 12).foregroundStyle(Color.cText2)
                            Text(ws.homeTitle(r)).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                            Spacer(minLength: 0)
                        }
                        .padding(.horizontal, 8).frame(height: 30).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .contextMenu {
                        if !readOnly { Button("Remove", role: .destructive) { ws.deleteHomeResource(r.id) } }
                    }
                }
                if !readOnly && ui.addingLink == .cycle(cycleId) {
                    @Bindable var ui = ui
                    VStack(alignment: .leading, spacing: 8) {
                        TextField("https://…", text: $ui.linkURL).textFieldStyle(.plain).font(.inter(13)).onSubmit { ui.submitLink(ws) }
                        TextField("Label (optional)", text: $ui.linkLabel).textFieldStyle(.plain).font(.inter(13)).onSubmit { ui.submitLink(ws) }
                        HStack {
                            Spacer()
                            Button("Cancel") { ui.addingLink = nil }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText3)
                            BarButton(title: "Add", prominent: true) { ui.submitLink(ws) }.disabled(!ui.linkValid)
                        }
                    }
                    .padding(10)
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorderStrong, lineWidth: 1))
                } else if !readOnly && links.isEmpty {
                    AddRow(title: "Add a link") { ui.startLink(.cycle(cycleId)) }
                }
            }
        }
    }

    private func create() {
        if let id = app.workspace.createCycleDocument(cycleId: cycleId, title: "Untitled") { app.go(.document(id)) }
    }
}
