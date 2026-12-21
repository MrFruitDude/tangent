import SwiftUI
import TangentKit

// Saved views beyond their filters (TangentKit `SavedViews.swift`): the views directory, the
// actions every view menu offers, the summary sidebar, the quick picker and the links that open
// views and filtered lists.

// MARK: Links

extension AppModel {
    /// The server address links point at (the server redirects it into the app), else `tangent://`.
    var linkBase: URL? { sync.config?.url }

    /// The path of the list on screen, for a link that reopens it (`team/TNG/active`, …).
    var listPath: String? {
        let ws = workspace
        switch destination {
        case .team(let id):
            guard let key = ws.teams[id]?.key else { return nil }
            let page = switch scope { case .active: "active"; case .backlog: "backlog"; case .triage: "triage"; case .all: "all"; case .archived: "archive" }
            return "team/\(key)/\(page)"
        case .triage(let id): return ws.teams[id].map { "team/\($0.key)/triage" }
        case .myIssues: return "my-issues/\(myTab.rawValue)"
        case .project(let id): return projectViewId.map { "view/\($0)" } ?? "project/\(id)/issues"
        case .cycle(let id): return "cycle/\(id)"
        case .view(let id): return "view/\(id)"
        case .label(let id): return "label/\(id)"
        case .search: return "issues"
        default: return nil
        }
    }

    /// A link to the list on screen with its filters in the address (VIEW-12). A saved view
    /// without changed filters is just the view's link (VIEW-11); a one-off list keeps its ids.
    var currentListLink: String? {
        if case .issueList(let ids) = destination {
            return ViewLink.issues(ids.split(separator: ",").compactMap { workspace.issues[String($0)].map(workspace.identifier) }, base: linkBase)
        }
        guard let path = listPath else { return nil }
        if case .view(let id) = destination, !viewHasChanges { return ViewLink.view(id, base: linkBase) }
        return ViewLink.list(path, filter: viewFilter, base: linkBase)
    }

    @discardableResult
    func copyListLink() -> String? {
        guard let link = currentListLink else { return nil }
        copy(link)
        return link
    }

    @discardableResult
    func copyViewLink(_ id: String) -> String {
        let link = ViewLink.view(id, base: linkBase)
        copy(link)
        return link
    }

    /// The filters a link carries, applied to the list it opened.
    func applyLinkFilter(_ url: URL) {
        if let f = ViewLink.filter(in: url) { viewFilter = f }
        if let spec = InsightSpec.from(url: url) { InsightsUI.shared.spec = spec; InsightsUI.shared.open = true }
    }

    /// `tangent://team/<KEY>/<page>`, `my-issues/<tab>`, `cycle/<id>`, `label/<id>` and
    /// `issues?ids=…` / `issues?filter=…` (links.rs on the server redirects the https forms).
    func openListLink(_ url: URL) -> Bool {
        guard url.scheme == "tangent", !needsConnection else { return false }
        let parts = ViewLink.path(of: url)
        let ws = workspace
        switch parts.first {
        #if os(macOS)
        case "sidebar":
            openSidebarLink(url)
            return true
        #endif
        case "team":
            guard parts.count >= 2 else { return false }
            guard let team = ws.team(forKey: parts[1]) else { linkNotice = "No team “\(parts[1])” here."; return true }
            switch parts.count > 2 ? parts[2] : "all" {
            case "triage": go(.triage(team.id))
            case "active": go(.team(team.id)); scope = .active
            case "backlog": go(.team(team.id)); scope = .backlog
            default: go(.team(team.id)); scope = .all
            }
        case "my-issues":
            go(.myIssues)
            if parts.count > 1, let tab = MyIssuesTab(rawValue: parts[1]) { setMyTab(tab) }
        case "cycle":
            guard parts.count > 1, ws.cycles[parts[1]] != nil else { linkNotice = "That cycle isn't here."; return true }
            go(.cycle(parts[1]))
        case "label":
            guard parts.count > 1, ws.labels[parts[1]] != nil else { linkNotice = "That label isn't here."; return true }
            go(.label(parts[1]))
        case "issues":
            let keys = ViewLink.issueKeys(in: url)
            if keys.isEmpty { go(.search); applyLinkFilter(url); return true }
            let ids = ws.issueIds(forKeys: keys)
            let missing = keys.count - ids.count
            go(.issueList(ids.joined(separator: ",")))
            linkNotice = missing > 0 ? "\(missing) of the linked issues \(missing == 1 ? "isn't" : "aren't") here or you can't see \(missing == 1 ? "it" : "them")." : nil
            return true
        default: return false
        }
        applyLinkFilter(url)
        return true
    }

    /// A one-off list of these issues, from a selection (⌘K "Copy link to these issues").
    @discardableResult
    func copyIssueListLink(_ ids: [String]) -> String? {
        let keys = ids.compactMap { workspace.issues[$0].map(workspace.identifier) }
        guard !keys.isEmpty else { return nil }
        let link = ViewLink.issues(keys, base: linkBase)
        copy(link)
        return link
    }
}

// MARK: Summary sidebar (VIEW-15)

extension AppModel {
    /// The issues the list shows, once each.
    var listedIssues: [Issue] {
        var seen = Set<String>()
        return sections.flatMap(\.issues).filter { seen.insert($0.id).inserted }
    }

    /// A summary row was clicked: narrow the list to that value.
    func pickSummary(_ kind: Workspace.SummaryKind, _ value: String?) {
        viewFilter = viewFilter.narrowed(kind.field, to: value)
    }
}

/// Beside a saved view: how its issues break down by assignee, label or project. Clicking a
/// row filters the view to it (the view then shows Save / Discard).
struct ViewSummarySidebar: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let issues = app.listedIssues
        let rows = ws.summary(issues, by: app.viewSummaryKind)
        let top = max(rows.map(\.count).max() ?? 1, 1)
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("\(issues.count) \(issues.count == 1 ? "issue" : "issues")").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Spacer()
            }
            .padding(.horizontal, 14).frame(height: 40)
            HStack(spacing: 4) {
                ForEach(Workspace.SummaryKind.allCases, id: \.self) { k in
                    Button { app.viewSummaryKind = k } label: {
                        Text(k.title).font(.inter(12.5, app.viewSummaryKind == k ? .medium : .regular))
                            .foregroundStyle(app.viewSummaryKind == k ? Color.cText : Color.cText3)
                            .padding(.horizontal, 8).frame(height: 24)
                            .background(app.viewSummaryKind == k ? Color.cSelected : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
                Spacer()
            }
            .padding(.horizontal, 10).padding(.bottom, 6)
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
            ScrollView {
                VStack(spacing: 0) {
                    ForEach(rows, id: \.self) { r in
                        SummaryRowView(row: r, kind: app.viewSummaryKind, fraction: Double(r.count) / Double(top))
                    }
                    if rows.isEmpty {
                        Text("Nothing to break down").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, 16)
                    }
                }
                .padding(.vertical, 4)
            }
        }
        .frame(width: 280)
        .background(Color.cPanel)
        .overlay(alignment: .leading) { Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline) }
    }
}

private struct SummaryRowView: View {
    @Environment(AppModel.self) private var app
    let row: Workspace.SummaryRow
    let kind: Workspace.SummaryKind
    let fraction: Double
    @State private var hover = false

    var body: some View {
        let ws = app.workspace
        Button { app.pickSummary(kind, row.value) } label: {
            HStack(spacing: 8) {
                switch kind {
                case .assignee: Avatar(user: row.value.flatMap { ws.users[$0] }, size: 16)
                case .label: Circle().fill(Color(hexString: row.value.flatMap { ws.labels[$0]?.color } ?? "#8A8F98")).frame(width: 8, height: 8).frame(width: 16)
                case .project: Glyph(name: "box", size: 13).foregroundStyle(Color.cText3).frame(width: 16)
                }
                Text(row.title).font(.inter(13)).foregroundStyle(row.value == nil ? Color.cText3 : Color.cText).lineLimit(1)
                Spacer(minLength: 6)
                GeometryReader { g in
                    Capsule().fill(Color.cBorderStrong.opacity(0.6)).frame(width: max(3, g.size.width * fraction), height: 4)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .trailing)
                }
                .frame(width: 44, height: 10)
                Text("\(row.count)").font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit().frame(minWidth: 18, alignment: .trailing)
            }
            .padding(.horizontal, 14).frame(height: 32)
            .background(hover ? Color.cHover : Color.clear)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
        .help("Show only these issues")
    }
}

// MARK: Directory (VIEW-05, VIEW-09)

/// The Views page: every issue view you can open, workspace-wide or one team's, with where it
/// is shared, its owner and whether you follow it.
struct ViewsDirectory: View {
    @Environment(AppModel.self) private var app
    let teamId: String?
    /// The Views page's tab pills, at the start of this bar.
    var tabs: AnyView? = nil

    var body: some View {
        let ws = app.workspace
        let list = ws.viewDirectory(team: teamId)
        VStack(spacing: 0) {
            PageBar(tabs: tabs != nil) {
                if let tabs { tabs } else {
                    Text(teamId == nil ? "All views" : "Team views").font(.inter(13)).foregroundStyle(Color.cText3)
                    Text("\(list.count)").font(.inter(13)).foregroundStyle(Color.cText3)
                }
            } trailing: {
                BarButton(title: "Open view…", glyph: "search") { app.palette = .openView }
                BarButton(title: "New view", glyph: "plus") {
                    app.go(teamId.map { .team($0) } ?? .myIssues)
                    app.filterPanelOpen = true
                }
            }
            if let team = teamId.flatMap({ app.workspace.teams[$0] }), !TeamRules.mayEdit(app.workspace, team: team, area: .views) {
                TeamViewsLockNotice(team: team)
            }
            if list.isEmpty {
                PageEmpty(glyph: "layers", title: "Views",
                          detail: "Filter any issue list, then choose Save view to keep that set of filters and display options under a name.",
                          art: .views)
            } else {
                HStack(spacing: 12) {
                    Text("Name").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Shared with").frame(width: 150, alignment: .leading)
                    Text("Owner").frame(width: 130, alignment: .leading)
                }
                .font(.inter(12)).foregroundStyle(Color.cText3)
                .padding(.horizontal, PageRow<EmptyView>.contentLeading).frame(height: 30)
                .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(list) { v in DirectoryRow(view: v) }
                    }
                }
            }
        }
    }
}

/// Above a team's views when the team keeps pinned views with its owners (MEM-11).
struct TeamViewsLockNotice: View {
    let team: Team

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "lock").font(.system(size: 11, weight: .medium)).foregroundStyle(Color.cText3)
            Text("Only \(team.name)'s owners and workspace admins can pin views to the team or share them with it.")
                .font(.inter(12.5)).foregroundStyle(Color.cText2)
            Spacer()
        }
        .padding(.horizontal, Tokens.pageEdge).frame(height: 32)
        .background(Color.cGroupHeader)
    }
}

private struct DirectoryRow: View {
    @Environment(AppModel.self) private var app
    let view: SavedView

    private func summaryText(_ v: SavedView, in ws: Workspace) -> String {
        guard v.kind == .issues else { return PlanningFilterText.summary(v, in: ws) }
        let filter = ViewJSON.decode(ViewFilter.self, v.filtersJSON) ?? ViewFilter()
        return filter.directorySummary { c in
            let d = app.describe(c)
            return [d.field, d.op, d.value].filter { !$0.isEmpty }.joined(separator: " ")
        }
    }

    var body: some View {
        let ws = app.workspace
        let v = view
        let summary = summaryText(v, in: ws)
        PageRow(height: Tokens.rowHeight, action: { app.go(.view(v.id)) }) {
            Glyph(name: "layers", size: 15).foregroundStyle(Color(hexString: v.color ?? "#8A8F98"))
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(v.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    if !v.shared { badge("Personal") }
                    if v.isPersonalTeamTab || v.isTeamTab || v.projectId != nil || (v.kind == .projects && v.pinned) { badge("Tab") }
                    if ws.isFollowingView(v.id) { Glyph(name: "bell", size: 12).foregroundStyle(Color.cText3).help("You follow this view") }
                }
                Text(summary.isEmpty ? "All issues" : summary).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 6) {
                if !v.shared {
                    Image(systemName: "lock").font(.system(size: 12)).foregroundStyle(Color.cText3)
                } else {
                    switch v.scope {
                    case .workspace: Glyph(name: "layers", size: 13).foregroundStyle(Color.cText3)
                    case .team(let t):
                        #if os(macOS)
                        if let team = ws.teams[t] { TeamIcon(team: team, size: 14) }
                        #else
                        Glyph(name: "users", size: 13).foregroundStyle(Color.cText3)
                        #endif
                    case .project: Glyph(name: "box", size: 13).foregroundStyle(Color.cText3)
                    case .initiative: Glyph(name: "target", size: 13).foregroundStyle(Color.cText3)
                    }
                }
                Text(v.shared ? ws.scopeName(v) : "Only you").font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
            }
            .frame(width: 150, alignment: .leading)
            HStack(spacing: 6) {
                Avatar(user: v.ownerId.flatMap { ws.users[$0] }, size: 16)
                Text(v.ownerId.flatMap { ws.users[$0]?.name } ?? "Nobody").font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
            }
            .frame(width: 130, alignment: .leading)
        }
        .contextMenu { SavedViewMenuItems(view: v) }
    }

    private func badge(_ s: String) -> some View {
        Text(s).font(.inter(11.5, .medium)).foregroundStyle(Color.cText3)
            .padding(.horizontal, 7).frame(height: 20).overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

/// What a saved view's menus offer: link, duplicate, follow, tab, sharing, scope, owner, delete.
/// Used by the directory rows and the open view's header menu.
struct SavedViewMenuItems: View {
    @Environment(AppModel.self) private var app
    let view: SavedView

    var body: some View {
        let ws = app.workspace
        let v = view
        let mine = v.ownerId != nil && v.ownerId == ws.meId
        let admin = ws.me?.isAdmin == true
        if let lock = ws.teamViewLock(v) { Text(lock) }
        Button("Copy link") { app.copyViewLink(v.id) }
        Button("Duplicate") { if let id = ws.duplicateView(v.id) { app.go(.view(id)) } }
        if v.kind == .issues {
            Button(ws.isFollowingView(v.id) ? "Unsubscribe" : "Subscribe to view") { ws.followView(v.id, !ws.isFollowingView(v.id)) }
            SlackViewMenu(viewId: v.id)
        } else if v.kind == .projects {
            FollowViewButton(view: v)
        }
        // A team that keeps pinned views with its owners (MEM-11): read-only for everyone else,
        // as its labels and templates are.
        let lock = ws.teamViewLock(v)
        PersonalTeamTabButton(view: v)
        if v.shared, v.kind == .issues, v.teamId != nil, v.projectId == nil {
            Button(v.isTeamTab ? "Remove from team tabs" : "Show next to team tabs") { ws.setTeamTab(v.id, !v.isTeamTab) }
                .disabled(lock != nil)
        }
        if mine {
            if v.offersSharingToggle(for: ws.meId) {
                Button(v.shared ? "Make personal" : (v.teamId == nil ? "Share with workspace" : "Share with team")) { ws.updateView(v.id, shared: !v.shared) }
                    .disabled(lock != nil)
            }
            Menu("Move to") {
                // A project tab moves between projects (or into an initiative); other views
                // also to the workspace or a team.
                if v.projectId == nil {
                    Button("Workspace") { ws.moveView(v.id, toTeam: nil) }.disabled(v.teamId == nil && v.initiativeId == nil)
                    ForEach(ws.sortedTeams) { t in
                        Button(t.name) { ws.moveView(v.id, toTeam: t.id) }.disabled(v.teamId == t.id && v.initiativeId == nil)
                    }
                }
                if v.kind == .issues {
                    Menu("Project") {
                        ForEach(ws.sortedProjects) { p in
                            Button(p.name) { ws.moveView(v.id, toProject: p.id) }.disabled(v.projectId == p.id)
                        }
                    }
                    if !ws.initiatives.isEmpty {
                        Menu("Initiative") {
                            ForEach(ws.initiatives.values.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }) { i in
                                Button(i.name) { ws.moveView(v.id, toInitiative: i.id) }.disabled(v.initiativeId == i.id)
                            }
                        }
                    }
                }
            }
        }
        if (mine || admin), v.shared {
            Menu("Change owner") {
                ForEach(ws.sortedUsers.filter { $0.active && $0.role != "guest" && $0.kind == "person" }) { u in
                    Button(u.name) { ws.setViewOwner(v.id, u.id) }.disabled(u.id == v.ownerId)
                }
            }
        }
        if mine {
            Divider()
            Button("Delete view", role: .destructive) {
                if v.projectId != nil { app.deleteTab(v.id) } else {
                    let open: Bool = if case .view(let id) = app.destination { id == v.id } else { false }
                    ws.deleteView(v.id)
                    if open { app.go(.views(v.teamId)) }
                }
            }
        }
    }
}

// MARK: Quick picker (O then V)

extension AppModel {
    /// The view picker's rows for a query.
    func viewPickerItems(_ query: String) -> [SavedView] { workspace.viewPicker(query) }
}

struct PersonalTeamTabButton: View {
    @Environment(AppModel.self) private var app
    let view: SavedView

    var body: some View {
        if app.workspace.canSetPersonalTeamTab(view) {
            Button(view.isPersonalTeamTab ? "Remove from my tabs" : "Show in my tabs") {
                app.togglePersonalTeamTab(view)
            }
        }
    }
}

extension AppModel {
    func togglePersonalTeamTab(_ view: SavedView) {
        guard workspace.canSetPersonalTeamTab(view), let team = view.teamId else { return }
        workspace.setPersonalTeamTab(view.id, !view.isPersonalTeamTab)
        if view.kind == .projects && projectUI.viewTab == view.id {
            if view.isPersonalTeamTab { openProjectTab(nil) }
            else { go(.view(view.id)) }
        } else if view.isPersonalTeamTab && destination == .view(view.id) {
            go(.team(team))
        }
    }
}
