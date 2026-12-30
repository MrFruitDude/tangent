import SwiftUI
import AppKit
import TangentKit

// A team's home with its tabs (NAV-05, NAV-06, NAV-07, DOC-02), the workspace's home (NAV-13) and a
// cycle's documents and links (CYC-23). The widgets of both homes: HomePage.swift. The rules of
// what is pinned: server/src/team_home.rs and TangentKit/TeamHome.swift. Automation drives every
// control through `homes …` (Automation+Home.swift).

enum TeamHomeTab: String, CaseIterable, Hashable {
    case overview, documents, members
    var title: String { rawValue.capitalized }
}

/// Each team's tab, the documents grouping, and the inline forms.
@MainActor
@Observable
final class TeamHomeUI {
    static let shared = TeamHomeUI()
    var tabs: [String: TeamHomeTab] = [:]
    var groupByCycle = false
    /// The cycle whose "Add a link" form is open.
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
                        HomeCustomizeButton(home: .team(teamId))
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

/// The Overview tab: the team and its shortcuts, then the page everyone in it shares.
struct TeamOverview: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        let members = ws.homeMembers(team: team.id)
        HomeBoard(home: .team(team.id)) {
            VStack(alignment: .leading, spacing: 16) {
                HStack(spacing: 12) {
                    TeamIcon(team: team, size: 32)
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 6) {
                            Text(team.name).font(.inter(20, .semibold)).foregroundStyle(Color.cText)
                            if team.isPrivate { PrivateTeamMark() }
                        }
                        Text(TeamCount.text(members: members.count, agents: ws.agents(inTeam: team.id).count)).font(.inter(12.5)).foregroundStyle(Color.cText2)
                    }
                    Spacer()
                    Button { TeamHomeUI.shared.tabs[team.id] = .members } label: { AvatarStack(users: Array(members.prefix(6))) }
                        .buttonStyle(.plain).help("Members").accessibilityLabel("Members")
                }
                if let what = team.description {
                    Text(what).font(.inter(14)).foregroundStyle(Color.cText2).lineSpacing(3).textSelection(.enabled)
                        .frame(maxWidth: 620, alignment: .leading).fixedSize(horizontal: false, vertical: true)
                }
                TeamShortcuts(team: team)
            }
        }
        .id(team.id)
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
        if team.showsCycles { items.append(("Cycles", "rotate-ccw", .cycles(team.id))) }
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
        HomeBoard(home: .workspace) {
            HStack(spacing: 12) {
                WorkspaceLogo(info: ws.info, size: 32)
                Text(ws.info?.name ?? "Workspace").font(.inter(20, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                HomeCustomizeButton(home: .workspace)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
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
                    Button { if let u = r.url.flatMap(URL.init(string:)) { openURL(u) } } label: {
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
