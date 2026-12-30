import Charts
import SwiftUI
import TangentKit

// Dashboards (INS-12 to INS-17): the Dashboards tab on the Views page, a dashboard's page of
// insight tiles, "Add to dashboard" from the Insights panel, and drill-down into a tile's
// issues. The rules live on the server (`server/src/dashboards.rs`); the replica's rows and
// the tile maths are TangentKit's `Dashboards.swift`.

@MainActor
@Observable
final class DashboardsUI {
    static let shared = DashboardsUI()

    enum Tab: String, CaseIterable { case views, dashboards }

    /// Which tab the Views page shows; kept so going back from a dashboard lands on Dashboards.
    var tab: Tab = .views
    /// Each dashboard's computed tile data, with the structure it was fetched for.
    private(set) var data: [String: DashboardData] = [:]
    private var fetchedKey: [String: Int] = [:]
    private(set) var loading: Set<String> = []
    var error: String?
    /// Titles for the one-off issue lists a tile opens (the `.issueList` ids → its title).
    var drillTitles: [String: String] = [:]
    /// The tile whose own filters are being edited.
    var editingTile: String?
    /// The last drill-down, for automation.
    private(set) var lastDrill: DashboardDrill?

    /// What a dashboard's data depends on: its place, owner, filters and refresh time, and its
    /// tiles' filters and specs. A change fetches again (the server recomputes only when its
    /// own key changes).
    func key(_ ws: Workspace, _ id: String) -> Int {
        var h = Hasher()
        if let d = ws.dashboards[id] {
            h.combine(d.refreshedAt); h.combine(d.filters); h.combine(d.place); h.combine(d.ownerId)
        }
        for t in ws.tiles(of: id) { h.combine(t.id); h.combine(t.filters); h.combine(t.spec) }
        return h.finalize()
    }

    func load(_ app: AppModel, _ id: String, force: Bool = false) async {
        guard force || fetchedKey[id] != key(app.workspace, id) else { return }
        loading.insert(id)
        defer { loading.remove(id) }
        // Let this dashboard's own writes reach the server first, so the data matches them.
        for _ in 0..<50 where app.workspace.dashboardWritesPending(id) { try? await Task.sleep(nanoseconds: 100_000_000) }
        let k = key(app.workspace, id)
        let settled = !app.workspace.dashboardWritesPending(id)
        do {
            data[id] = try await app.sync.dashboardData(id)
            if settled { fetchedKey[id] = k }
            error = nil
        } catch {
            self.error = "Couldn't load this dashboard's data."
        }
    }

    /// "Refresh data": the server stamps the time; the new key fetches the recomputed data.
    func refresh(_ app: AppModel, _ id: String) {
        app.workspace.refreshDashboard(id)
    }

    /// Opens the issues behind a tile, bar, row or cell as a one-off list.
    func open(_ drill: DashboardDrill?, _ app: AppModel) {
        guard let drill, !drill.issueIds.isEmpty else { return }
        lastDrill = drill
        let ids = drill.issueIds.joined(separator: ",")
        drillTitles[ids] = drill.title
        app.go(.issueList(ids))
    }

    func result(_ app: AppModel, _ tile: DashboardTile) -> InsightResult {
        app.workspace.tileResult(tile, data: data[tile.dashboardId])
    }
}

// MARK: - Views page tabs

/// The Views page: saved views of issues and of projects, and dashboards once there are some (INS-12).
struct ViewsPageTabs: View {
    @Environment(AppModel.self) private var app
    let teamId: String?

    var body: some View {
        // The tabs sit in the directory's own bar, as pills with counts,
        // like the Initiatives and Projects pages: one row, not a tab strip over a toolbar.
        if DashboardsUI.shared.tab == .views { ViewsDirectory(teamId: teamId, tabs: AnyView(ViewsPagePills(teamId: teamId))) }
        else { DashboardsDirectory(teamId: teamId, tabs: AnyView(ViewsPagePills(teamId: teamId))) }
    }
}

/// "Issues" and "Projects", what a view lists. Dashboards follow quietly once the page has one:
/// the first is made from a view's Insights panel.
struct ViewsPagePills: View {
    @Environment(AppModel.self) private var app
    let teamId: String?

    var body: some View {
        let ws = app.workspace
        let ui = DashboardsUI.shared
        let editor = ViewEditorUI.shared
        let dashboards = ws.dashboardSections(team: teamId).reduce(0) { $0 + $1.dashboards.count }
        HStack(spacing: 5) {
            ForEach([SavedView.Kind.issues, .projects], id: \.self) { k in
                TabPill(title: k == .issues ? "Issues" : "Projects", on: ui.tab == .views && editor.listKind == k) { ui.tab = .views; editor.listKind = k }
                    .pointTarget("automation|views-tab|\(k.rawValue)")
            }
            if dashboards > 0 || ui.tab == .dashboards {
                TabPill(title: "Dashboards", on: ui.tab == .dashboards) { ui.tab = .dashboards }
                    .pointTarget("automation|views-tab|dashboards")
            }
        }
    }
}

/// The Dashboards tab: the workspace's, each team's, and my personal dashboards.
struct DashboardsDirectory: View {
    @Environment(AppModel.self) private var app
    let teamId: String?
    /// The Views page's tab pills, at the start of this bar.
    var tabs: AnyView? = nil
    @State private var naming = false
    @State private var name = ""

    var body: some View {
        let ws = app.workspace
        let sections = ws.dashboardSections(team: teamId)
        let count = sections.reduce(0) { $0 + $1.dashboards.count }
        VStack(spacing: 0) {
            PageBar(tabs: tabs != nil) {
                if let tabs { tabs } else {
                    Text(teamId == nil ? "All dashboards" : "Team dashboards").font(.inter(13)).foregroundStyle(Color.cText3)
                    Text("\(count)").font(.inter(13)).foregroundStyle(Color.cText3)
                }
            } trailing: {
                if ws.me?.isGuest != true {
                    BarButton(title: "New dashboard", glyph: "plus") { name = ""; naming = true }
                }
            }
            if sections.isEmpty {
                PageEmpty(glyph: "chart-no-axes-column", title: "No dashboards",
                          detail: "A dashboard puts insights from any team or project side by side. Make one here, or choose Add to dashboard in a view's Insights panel.",
                          art: .glyph("chart-no-axes-column"), actionTitle: ws.me?.isGuest == true ? nil : "New dashboard") { name = ""; naming = true }
            } else {
                HStack(spacing: 12) {
                    Text("Name").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Insights").frame(width: 70, alignment: .leading)
                    Text("Owner").frame(width: 150, alignment: .leading)
                }
                .font(.inter(12)).foregroundStyle(Color.cText3)
                .padding(.horizontal, PageRow<EmptyView>.contentLeading).frame(height: 30)
                .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 0) {
                        ForEach(sections) { s in
                            Text(s.title).font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                                .padding(.horizontal, PageRow<EmptyView>.contentLeading).padding(.top, 14).padding(.bottom, 4)
                            ForEach(s.dashboards) { d in DashboardRow(dashboard: d) }
                        }
                    }
                }
            }
        }
        .alert("New dashboard", isPresented: $naming) {
            TextField("Dashboard name", text: $name)
            Button("Create") { create() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text(teamId.flatMap { ws.teams[$0]?.name }.map { "It lives in \($0). Add insights to it from any view." } ?? "It lives in the workspace. Add insights to it from any view.")
        }
    }

    private func create() {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !n.isEmpty else { return }
        let id = app.workspace.createDashboard(name: n, place: teamId.map(DashboardPlace.team) ?? .workspace)
        app.go(.dashboard(id))
    }
}

private struct DashboardRow: View {
    @Environment(AppModel.self) private var app
    let dashboard: Dashboard

    var body: some View {
        let ws = app.workspace
        let d = dashboard
        PageRow(height: Tokens.rowHeight, action: { app.go(.dashboard(d.id)) }) {
            Glyph(name: "chart-no-axes-column", size: 15).foregroundStyle(Color.cAccent)
            VStack(alignment: .leading, spacing: 2) {
                Text(d.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                Text(ws.placeName(d)).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Text("\(ws.tiles(of: d.id).count)").font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 70, alignment: .leading)
            HStack(spacing: 6) {
                Avatar(user: d.ownerId.flatMap { ws.users[$0] }, size: 16)
                Text(d.ownerId.flatMap { ws.users[$0]?.name } ?? "Nobody").font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
            }
            .frame(width: 150, alignment: .leading)
        }
        .contextMenu { DashboardMenuItems(dashboard: d) }
    }
}

// MARK: - Menus

/// Rename, refresh, move, owner and delete: the dashboard's "…" menu and the row's context menu.
struct DashboardMenuItems: View {
    @Environment(AppModel.self) private var app
    let dashboard: Dashboard
    var rename: (() -> Void)? = nil

    var body: some View {
        let ws = app.workspace
        let d = dashboard
        if let rename { Button("Rename…", action: rename) }
        Button("Refresh data") { DashboardsUI.shared.refresh(app, d.id) }
        Menu("Move to") {
            ForEach(ws.dashboardPlaces, id: \.self) { p in
                // Only its owner makes it personal or takes it out of their personal dashboards.
                let ownerOnly = (p == .personal || d.personal) && d.ownerId != ws.meId
                Button { ws.moveDashboard(d.id, to: p) } label: {
                    if d.place == p { Label(ws.placeTitle(p), systemImage: "checkmark") } else { Text(ws.placeTitle(p)) }
                }
                .disabled(d.place == p || ownerOnly)
            }
        }
        if ws.mayReassign(d) {
            Menu("Change owner") {
                ForEach(ws.dashboardOwnerCandidates(d)) { u in
                    Button { ws.setDashboardOwner(d.id, u.id) } label: {
                        if d.ownerId == u.id { Label(u.name, systemImage: "checkmark") } else { Text(u.name) }
                    }
                }
            }
        }
        Button(d.filtersHidden ? "Show filters" : "Hide filters") { ws.setDashboardFiltersHidden(d.id, !d.filtersHidden) }
            .disabled(d.filters.isEmpty)
        Divider()
        Button("Delete dashboard", role: .destructive) {
            ws.deleteDashboard(d.id)
            if app.destination == .dashboard(d.id) { DashboardsUI.shared.tab = .dashboards; app.go(.views(d.teamId)) }
        }
        .disabled(d.ownerId != ws.meId && ws.me?.isAdmin != true)
    }
}

/// "Add to dashboard" in the Insights panel: an existing dashboard, or a new one (INS-12).
struct AddToDashboardMenu: View {
    @Environment(AppModel.self) private var app
    let spec: InsightSpec
    @State private var naming = false
    @State private var name = ""

    var body: some View {
        let ws = app.workspace
        let sections = ws.dashboardSections(team: nil)
        Menu {
            ForEach(sections) { s in
                Section(s.title) {
                    ForEach(s.dashboards) { d in Button(d.name) { DashboardsUI.addInsight(app, spec: spec, to: d.id) } }
                }
            }
            Divider()
            Button("New dashboard…") { name = ""; naming = true }
        } label: {
            Glyph(name: "chart-no-axes-column", size: 14).foregroundStyle(Color.cText2).frame(width: 26, height: 26).contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Add to dashboard")
        .alert("New dashboard", isPresented: $naming) {
            TextField("Dashboard name", text: $name)
            Button("Create and add") {
                let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !n.isEmpty else { return }
                let id = ws.createDashboard(name: n)
                DashboardsUI.addInsight(app, spec: spec, to: id)
            }
            Button("Cancel", role: .cancel) {}
        }
    }
}

extension DashboardsUI {
    /// The insight on this list as a new tile: the list's place and filters become the tile's
    /// own filters; the server resolves "My teams" for whoever adds it.
    @discardableResult
    static func addInsight(_ app: AppModel, spec: InsightSpec, to dashboardId: String) -> String {
        let ws = app.workspace
        var s = spec
        s.zoom = nil
        let filter = ws.tileFilter(base: app.filter, view: app.effectiveViewFilter)
        let source = app.title
        let title = s.slice == .none ? "\(s.measure.title) · \(source)" : "\(s.measure.title) by \(s.slice.title.lowercased()) · \(source)"
        return ws.addTile(to: dashboardId, title: title, spec: s, filters: filter)
    }
}

// MARK: - Dashboard page

struct DashboardPage: View {
    @Environment(AppModel.self) private var app
    let dashboardId: String
    @State private var renaming = false
    @State private var pageWidth: CGFloat = 1180
    @State private var newName = ""

    var body: some View {
        let ws = app.workspace
        let ui = DashboardsUI.shared
        if let d = ws.dashboards[dashboardId] {
            let tiles = ws.tiles(of: d.id)
            VStack(spacing: 0) {
                PageBar {
                    Glyph(name: "chart-no-axes-column", size: 15).foregroundStyle(Color.cAccent)
                    Text(d.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    placeBadge(ws.placeName(d))
                } trailing: {
                    if let at = ui.data[d.id]?.computedAt {
                        Text("Updated \(DateText.relative(at))").font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                    if !d.filters.isEmpty {
                        Button { ws.setDashboardFiltersHidden(d.id, !d.filtersHidden) } label: { RoundFace(glyph: "list-filter", on: !d.filtersHidden) }
                            .buttonStyle(.plain).help(d.filtersHidden ? "Show the dashboard's filters" : "Hide the dashboard's filters (they still apply)")
                    }
                    Button { ui.refresh(app, d.id) } label: { RoundFace(glyph: "rotate-ccw") }
                        .buttonStyle(.plain).help("Refresh data")
                    AddInsightMenu(dashboardId: d.id)
                    Menu {
                        DashboardMenuItems(dashboard: d) { newName = d.name; renaming = true }
                    } label: { RoundFace(glyph: "ellipsis") }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                }
                if !d.filtersHidden || d.filters.isEmpty { DashboardFilterBar(dashboard: d) }
                if tiles.isEmpty {
                    PageEmpty(glyph: "chart-no-axes-column", title: "No insights yet",
                              detail: "Add an insight here, or open any view's Insights panel (⇧⌘I) and choose Add to dashboard.", art: .glyph("chart-no-axes-column"))
                } else {
                    ScrollView {
                        // Two tiles side by side from about a 780 pt page up, filling it; three
                        // only on a very wide one (kit `DashboardGrid`). Round 2's adaptive 460 pt
                        // minimum dropped to one per row below a 944 pt page.
                        let n = DashboardGrid.columns(pageWidth: Double(pageWidth))
                        LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 12, alignment: .top), count: n), spacing: 12) {
                            ForEach(tiles) { t in TileCard(tile: t) }
                        }
                        // Cards line up with the page bar's content at the panel inset.
                        .padding(.horizontal, Tokens.panelInset).padding(.vertical, 12)
                    }
                    .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { pageWidth = $0 }
                }
                if let e = ui.error { Text(e).font(.inter(12)).foregroundStyle(Color.cText3).padding(8) }
            }
            .task(id: ui.key(ws, d.id)) { await ui.load(app, d.id) }
            .alert("Rename dashboard", isPresented: $renaming) {
                TextField("Name", text: $newName)
                Button("Rename") { ws.renameDashboard(d.id, newName) }
                Button("Cancel", role: .cancel) {}
            }
            .sheet(isPresented: Binding(get: { ui.editingTile.flatMap { ws.dashboardTiles[$0] }?.dashboardId == d.id }, set: { if !$0 { ui.editingTile = nil } })) {
                if let id = ui.editingTile, let t = ws.dashboardTiles[id] { TileFilterSheet(tile: t) }
            }
        } else {
            PageEmpty(glyph: "chart-no-axes-column", title: "Dashboard not found", detail: "It was deleted, or moved somewhere you can't see.")
        }
    }

    private func placeBadge(_ s: String) -> some View {
        Text(s).font(.inter(11.5, .medium)).foregroundStyle(Color.cText3)
            .padding(.horizontal, 7).frame(height: 20).overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

/// Starting points for "Add insight" on a dashboard.
enum AddInsightPresets {
    static let all: [(String, InsightSpec)] = [
        ("Issues by status", InsightSpec(measure: .issueCount, slice: .status)),
        ("Issues by assignee", InsightSpec(measure: .issueCount, slice: .assignee, segment: .priority)),
        ("Effort by project", InsightSpec(measure: .effort, slice: .project)),
        ("Issues by team", InsightSpec(measure: .issueCount, slice: .team, segment: .statusType)),
        ("Created per week", InsightSpec(measure: .issueCount, slice: .createdWeek)),
        ("Cycle time", InsightSpec(measure: .cycleTime, slice: .none)),
        ("Total issues", InsightSpec(measure: .issueCount, slice: .none)),
    ]
}

/// "Add insight" on a dashboard: a few starting points, refined per tile afterwards.
private struct AddInsightMenu: View {
    @Environment(AppModel.self) private var app
    let dashboardId: String


    var body: some View {
        Menu {
            ForEach(AddInsightPresets.all, id: \.0) { p in
                Button(p.0) { app.workspace.addTile(to: dashboardId, title: p.0, spec: p.1, format: p.0 == "Total issues" ? .metric : .chart) }
            }
        } label: {
            HStack(spacing: 6) {
                Glyph(name: "plus", size: 14)
                Text("Add insight").font(.inter(13, .medium))
            }
            .foregroundStyle(Color.cText2).padding(.horizontal, 10).frame(height: 28)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

// MARK: - Filters

/// The fields dashboard and tile filters offer. "My teams" and "Current user" are not offered:
/// the server would fix them to whoever saves.
private let dashboardFilterFields: [FilterCondition.Field] = [.statusType, .priority, .assignee, .team, .project, .label, .creator, .cycle]

/// Condition chips with an "Add filter" menu, editing a filter in place.
struct FilterChipsEditor: View {
    @Environment(AppModel.self) private var app
    let filter: ViewFilter
    let save: (ViewFilter) -> Void

    var body: some View {
        FlowRow(spacing: 6) {
            ForEach(Array(filter.conditions.enumerated()), id: \.offset) { i, c in
                let d = app.describe(c)
                HStack(spacing: 5) {
                    Glyph(name: c.field.glyph, size: 12).foregroundStyle(Color.cText3)
                    Text("\(d.field) \(d.op) \(d.value)").font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
                    Button { var f = filter; f.conditions.remove(at: i); save(f) } label: { Glyph(name: "x", size: 11).foregroundStyle(Color.cText3) }
                        .buttonStyle(.plain).help("Remove filter")
                }
                .padding(.horizontal, 8).frame(height: 24)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            Menu {
                ForEach(dashboardFilterFields, id: \.self) { field in
                    Menu(field.title) {
                        ForEach(app.filterOptions(field).filter { $0.value != FilterValue.myTeams }) { o in
                            Button(o.title) { save(Self.adding(filter, field, o.value)) }
                        }
                    }
                }
            } label: {
                HStack(spacing: 4) {
                    Glyph(name: "plus", size: 12)
                    Text(filter.conditions.isEmpty ? "Add filter" : "Filter").font(.inter(12))
                }
                .foregroundStyle(Color.cText3).padding(.horizontal, 6).frame(height: 24).contentShape(Rectangle())
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
    }

    /// Adds `value` to the field's `in` condition, or a new one.
    static func adding(_ filter: ViewFilter, _ field: FilterCondition.Field, _ value: String?) -> ViewFilter {
        var f = filter
        if let i = f.conditions.firstIndex(where: { $0.field == field && $0.op == .in }) {
            if !f.conditions[i].values.contains(value) { f.conditions[i].values.append(value) }
        } else {
            f.conditions.append(FilterCondition(field, .in, [value]))
        }
        return f
    }
}

/// Dashboard-wide filters (INS-14): applied to every tile, folded away with the filter button.
struct DashboardFilterBar: View {
    @Environment(AppModel.self) private var app
    let dashboard: Dashboard

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            Text("Dashboard filters").font(.inter(12, .medium)).foregroundStyle(Color.cText3).frame(height: 24)
            FilterChipsEditor(filter: dashboard.filters) { app.workspace.setDashboardFilters(dashboard.id, $0) }
            Spacer(minLength: 0)
        }
        .padding(.leading, Tokens.pageEdge).padding(.trailing, Tokens.panelInset).padding(.vertical, 8)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

/// A tile's own filters (INS-15), layered on top of the dashboard's.
struct TileFilterSheet: View {
    @Environment(AppModel.self) private var app
    let tile: DashboardTile

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Filters for \(tile.displayTitle)").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
            Text("These narrow only this insight, on top of the dashboard's own filters.").font(.inter(12.5)).foregroundStyle(Color.cText3)
            FilterChipsEditor(filter: tile.filters) { app.workspace.setTileFilters(tile.id, $0) }
            HStack {
                Spacer()
                Button("Done") { DashboardsUI.shared.editingTile = nil }.keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: 520)
        .background(Color.cPanelRaised)
    }
}

// MARK: - Tiles

/// One insight: a chart, a table or a single number (INS-13). Clicking opens its issues.
struct TileCard: View {
    @Environment(AppModel.self) private var app
    let tile: DashboardTile

    var body: some View {
        let ws = app.workspace
        let ui = DashboardsUI.shared
        let r = ui.result(app, tile)
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(tile.displayTitle).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    Text(subtitle(ws)).font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(1)
                }
                Spacer(minLength: 4)
                formatPicker
                Menu {
                    Button("Open issues") { ui.open(ws.drill(tile, result: r), app) }.disabled(r.issueCount == 0)
                    Button("Filters…") { ui.editingTile = tile.id }
                    Divider()
                    Button("Remove from dashboard", role: .destructive) { ws.removeTile(tile.id) }
                } label: { Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3).frame(width: 22, height: 22).contentShape(Rectangle()) }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            Group {
                if ui.data[tile.dashboardId] == nil {
                    ProgressView().controlSize(.small).frame(maxWidth: .infinity, minHeight: 200)
                } else if r.issueCount == 0 {
                    Text("No issues match.").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity, minHeight: 200)
                } else {
                    switch tile.format {
                    case .chart: TileChart(tile: tile, result: r).frame(height: 200)
                    case .table: TileTable(tile: tile, result: r)
                    // As tall as a chart, so tiles side by side line up at the bottom too.
                    case .metric: TileMetric(tile: tile, result: r).frame(maxWidth: .infinity, minHeight: 200, alignment: .topLeading)
                    }
                }
            }
        }
        .padding(14)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func subtitle(_ ws: Workspace) -> String {
        let n = tile.filters.conditions.count + tile.filters.groups.count
        var s = tile.spec.segment == .none ? tile.spec.measure.detail : "\(tile.spec.measure.detail), by \(tile.spec.segment.title.lowercased())"
        if n > 0 { s += n == 1 ? " · 1 filter" : " · \(n) filters" }
        return s
    }

    private var formatPicker: some View {
        HStack(spacing: 0) {
            ForEach(DashboardTileFormat.allCases, id: \.self) { f in
                Button { app.workspace.setTileFormat(tile.id, f) } label: {
                    Glyph(name: f.glyph, size: 12).foregroundStyle(tile.format == f ? Color.cText : Color.cText3)
                        .frame(width: 24, height: 20)
                        .background(tile.format == f ? Color.cSelected : .clear, in: RoundedRectangle(cornerRadius: 4))
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain).help(f.title)
            }
        }
        .padding(2)
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

struct TileChart: View {
    @Environment(AppModel.self) private var app
    let tile: DashboardTile
    let result: InsightResult
    /// The plot's width, for the x-axis labels' room (`ChartAxisLabels.fit`).
    @State private var plotWidth: CGFloat = 0
    /// The bar under the pointer: its full name and total show in a readout, since its axis
    /// label may be truncated.
    @State private var hoverSlice: String?

    private struct Bar: Identifiable {
        var id: String { slice + "|" + segment }
        let slice: String
        let segment: String
        let value: Double
    }

    private struct Dot: Identifiable {
        let id: String
        let slice: String
        let date: Date
        let days: Double
    }

    var body: some View {
        let titles = Dictionary((result.slices + result.segments).map { ($0.id, $0.title) }, uniquingKeysWith: { a, _ in a })
        let scale = InsightColors.scale(result)
        switch result.kind {
        case .bars, .burnUp:
            let bars = result.slices.flatMap { s in result.segments.compactMap { g in result.cell(s.id, g.id).map { Bar(slice: s.id, segment: g.id, value: $0.value) } } }
            Chart(bars) { b in
                if result.kind == .burnUp {
                    AreaMark(x: .value("Bucket", b.slice), y: .value("Issues", b.value), stacking: .standard)
                        .foregroundStyle(by: .value("Segment", b.segment))
                } else {
                    BarMark(x: .value("Slice", b.slice), y: .value(result.spec.measure.title, b.value))
                        .foregroundStyle(by: .value("Segment", b.segment)).cornerRadius(2)
                }
            }
            .chartForegroundStyleScale(domain: scale.domain, range: scale.range)
            .chartXScale(domain: result.slices.map(\.id))
            .chartLegend(.hidden)
            .chartXAxis {
                // Each label keeps to its bar's share of the plot, truncated, with a gap to its
                // neighbours; too narrow a share prints every n-th label (round 4).
                let ids = result.slices.map(\.id)
                let fit = ChartAxisLabels.fit(width: Double(plotWidth), count: ids.count)
                let shown = Set(ids.enumerated().filter { $0.offset % fit.step == 0 }.map(\.element))
                AxisMarks { v in
                    AxisValueLabel(collisionResolution: .disabled) {
                        if let id = v.as(String.self), shown.contains(id), plotWidth > 0 {
                            Text(titles[id] ?? "").font(.inter(10)).foregroundStyle(Color.cText3).lineLimit(1).truncationMode(.tail)
                                .frame(maxWidth: CGFloat(fit.width))
                        }
                    }
                }
            }
            .chartYAxis { AxisMarks(position: .leading, values: .automatic(desiredCount: 4)) { _ in
                AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5)).foregroundStyle(Color.cSeparator)
                AxisValueLabel().font(.inter(10)).foregroundStyle(Color.cText3)
            } }
            .chartOverlay { proxy in
                GeometryReader { geo in
                    let frame = proxy.plotFrame.map { geo[$0] }
                    Rectangle().fill(.clear).contentShape(Rectangle())
                        .onTapGesture { p in
                            guard let frame, frame.contains(p),
                                  let slice = proxy.value(atX: p.x - frame.minX, as: String.self) else { return }
                            DashboardsUI.shared.open(app.workspace.drill(tile, result: result, slice: slice), app)
                        }
                        .onContinuousHover { phase in
                            guard case .active(let p) = phase, let frame, frame.contains(p) else { hoverSlice = nil; return }
                            hoverSlice = proxy.value(atX: p.x - frame.minX, as: String.self)
                        }
                        .onChange(of: frame?.width ?? 0, initial: true) { _, w in plotWidth = w }
                }
            }
            .overlay(alignment: .topTrailing) {
                if let s = hoverSlice, let title = titles[s] { ChartReadout(title: title, value: result.format(result.sliceTotal(s).value)) }
            }
        case .scatter:
            let dots = result.points.map { Dot(id: $0.id, slice: $0.slice, date: $0.date, days: $0.value / 86_400) }
            Chart(dots) { d in
                PointMark(x: .value("Date", d.date), y: .value("Days", d.days)).symbolSize(18).foregroundStyle(Color.cAccent)
            }
            .chartYAxis { AxisMarks(position: .leading, values: .automatic(desiredCount: 4)) { v in
                AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5)).foregroundStyle(Color.cSeparator)
                AxisValueLabel { Text("\(v.as(Double.self).map { Insights.number($0) } ?? "")d").font(.inter(10)).foregroundStyle(Color.cText3) }
            } }
            .onTapGesture { DashboardsUI.shared.open(app.workspace.drill(tile, result: result), app) }
        }
    }
}

/// The bar under the pointer, named in full with its total, at the chart's top corner.
struct ChartReadout: View {
    let title: String
    let value: String
    var body: some View {
        HStack(spacing: 6) {
            Text(title).foregroundStyle(Color.cText).lineLimit(1)
            Text(value).foregroundStyle(Color.cText2).monospacedDigit()
        }
        .font(.inter(11.5, .medium))
        .padding(.horizontal, 8).frame(height: 22)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
        .allowsHitTesting(false)
    }
}

struct TileTable: View {
    @Environment(AppModel.self) private var app
    let tile: DashboardTile
    let result: InsightResult

    var body: some View {
        let showSegments = (result.spec.segment != .none || result.kind == .burnUp) && result.segments.count <= 4
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Text(result.spec.slice == .none ? "Issues" : result.spec.slice.title).frame(maxWidth: .infinity, alignment: .leading)
                if showSegments { ForEach(result.segments) { g in Text(g.title).lineLimit(1).frame(width: 58, alignment: .trailing) } }
                Text(result.kind == .scatter ? "Median" : "Total").frame(width: 58, alignment: .trailing)
            }
            .font(.inter(11.5, .medium)).foregroundStyle(Color.cText3).frame(height: 24)
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
            ForEach(result.slices.prefix(8)) { s in
                Button { DashboardsUI.shared.open(app.workspace.drill(tile, result: result, slice: s.id), app) } label: {
                    HStack(spacing: 8) {
                        Text(s.title).foregroundStyle(Color.cText).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                        if showSegments {
                            ForEach(result.segments) { g in Text(result.format(result.cell(s.id, g.id)?.value ?? 0)).foregroundStyle(Color.cText2).frame(width: 58, alignment: .trailing) }
                        }
                        Text(result.format(result.sliceTotal(s.id).value)).foregroundStyle(Color.cText).frame(width: 58, alignment: .trailing)
                    }
                    .font(.inter(12.5)).frame(height: 26).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            if result.slices.count > 8 {
                Text("\(result.slices.count - 8) more").font(.inter(11.5)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity, alignment: .leading).frame(height: 22)
            }
        }
    }
}

struct TileMetric: View {
    @Environment(AppModel.self) private var app
    let tile: DashboardTile
    let result: InsightResult

    var body: some View {
        Button { DashboardsUI.shared.open(app.workspace.drill(tile, result: result), app) } label: {
            VStack(alignment: .leading, spacing: 4) {
                Text(app.workspace.tileMetric(result)).font(.inter(40, .semibold)).foregroundStyle(Color.cText).monospacedDigit()
                Text(caption).font(.inter(12)).foregroundStyle(Color.cText3)
            }
            .frame(maxWidth: .infinity, minHeight: 120, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Open these issues")
    }

    private var caption: String {
        switch result.spec.measure {
        case .issueCount: result.total == 1 ? "issue" : "issues"
        case .effort: "points of effort across \(result.issueCount) issue\(result.issueCount == 1 ? "" : "s")"
        default: "median \(result.spec.measure.title.lowercased()) across \(result.points.count) issue\(result.points.count == 1 ? "" : "s")"
        }
    }
}
