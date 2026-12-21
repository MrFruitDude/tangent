import Charts
import SwiftUI
import TangentKit

// The project page beyond its overview: the details sidebar (properties, resources and the
// progress graph), the weekly graph with its prediction and hover values, the completion
// breakdown that filters the Issues tab, and the Projects page's view tabs and filter menu.
// Kit side: `ProjectGraph.swift`, `ProjectViews.swift`; server: `server/src/project_page.rs`.

/// Project page state that outlives a view.
@MainActor
@Observable
final class ProjectPageUI {
    static let shared = ProjectPageUI()
    static let sidebarKey = "tangent.projectSidebar"

    /// The details sidebar beside a project's overview and issues (⌘I).
    var sidebar: Bool {
        didSet { if !AppModel.automated { UserDefaults.standard.set(sidebar, forKey: Self.sidebarKey) } }
    }
    /// The server's replay per project, and whether it came from there (else from issues alone).
    var events: [String: [ProgressEvent]] = [:]
    var fromServer: Set<String> = []
    /// The week under the pointer, per project (automation sets it too).
    var hover: [String: Date] = [:]
    var breakdown: ProgressBreakdown = .assignees
    /// The tab being renamed (project tabs and Projects page tabs).
    var renaming: String?
    var draftName = ""
    /// A section of the sidebar to scroll to ("progress"), then cleared.
    var scrollTo: String?

    private init() {
        sidebar = AppModel.automated ? true : (UserDefaults.standard.object(forKey: Self.sidebarKey) as? Bool ?? true)
    }

    /// Fetches a project's replay; offline it falls back to the issues' own timestamps.
    func load(_ projectId: String, _ app: AppModel) async {
        if let e = try? await app.sync.projectProgress(projectId) {
            events[projectId] = e
            fromServer.insert(projectId)
        }
    }
}

/// Everything the graph shows for one project at one moment.
struct ProjectGraphData {
    let weeks: [ProjectWeek]
    let prediction: ProjectPrediction?
    let target: Date?
    let now: Date
    let points: Bool

    @MainActor
    init(_ ws: Workspace, projectId: String, now: Date = Date()) {
        let issues = ws.issues(inProject: projectId)
        let p = ws.projects[projectId]
        let events = ProjectPageUI.shared.events[projectId] ?? ProjectGraph.events(fromIssues: issues)
        let cal = Self.calendar
        let start = p?.startDate.flatMap { Self.day($0) }
        weeks = ProjectGraph.weekly(events, start: start, now: now, calendar: cal, weight: ws.graphWeight(issues))
        prediction = ProjectGraph.predict(weeks, now: now)
        target = p?.targetDate.flatMap { Self.day($0) }
        self.now = now
        points = ws.usesEstimates(issues)
    }

    static let calendar: Calendar = {
        var c = Calendar(identifier: .iso8601)
        c.timeZone = .current
        return c
    }()

    static func day(_ s: String) -> Date? {
        let f = DateFormatter()
        f.calendar = calendar
        f.timeZone = calendar.timeZone
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd"
        return f.date(from: String(s.prefix(10)))
    }

    func amount(_ v: Double) -> String {
        let n = v == v.rounded() ? String(Int(v)) : String(format: "%.1f", v)
        return points ? "\(n) pt\(v == 1 ? "" : "s")" : "\(n) issue\(v == 1 ? "" : "s")"
    }

    static func shortDate(_ d: Date) -> String { d.formatted(.dateTime.month(.abbreviated).day()) }
}

// MARK: Details sidebar

/// The project details sidebar: properties, resources and progress.
struct ProjectDetailsSidebar: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    var compact = false

    var body: some View {
        let ws = app.workspace
        if let p = ws.projects[projectId] {
            ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 22) {
                    VStack(alignment: .leading, spacing: 4) {
                        SidebarHeading(title: "Properties")
                        row("Status") { ProjectStatusPicker(project: p) }
                        row("Priority") { ProjectPriorityMenu(priority: p.priority) { ws.setProjectPriority([p.id], $0) } }
                        row("Lead") {
                            PersonMenu(userId: p.leadId, pendingEmail: p.pendingLeadEmail, inviteTarget: .projectLead(p.id)) { ws.updateProject(p.id, ["lead_id": .from($0)]) }
                        }
                        row("Members") { ProjectMembersMenu(project: p) }
                        row("Start date") {
                            FuzzyDateChip(placeholder: "Start date", day: p.startDate, resolution: p.startResolution) { ws.setProjectDate(p.id, target: false, day: $0, resolution: $1) }
                        }
                        row("Target date") {
                            FuzzyDateChip(placeholder: "Target date", day: p.targetDate, resolution: p.targetResolution) { ws.setProjectDate(p.id, target: true, day: $0, resolution: $1) }
                        }
                        row("Teams") { ProjectTeamsMenu(project: p) }
                        row("Labels") { ProjectLabelPicker(project: p) }
                        row("Blocked by") { ProjectDependencyChips(projectId: p.id, side: .blockedBy) }  // PROJ-29
                        row("Blocking") { ProjectDependencyChips(projectId: p.id, side: .blocking) }
                    }
                    .id("properties").disabled(!p.isLive)
                    ProjectResources(projectId: p.id, compact: true)
                    ProjectProgressPanel(projectId: p.id).id("progress")
                }
                .padding(16)
            }
            .onChange(of: ProjectPageUI.shared.scrollTo, initial: true) { _, target in
                guard let target else { return }
                proxy.scrollTo(target, anchor: .top)
                ProjectPageUI.shared.scrollTo = nil
            }
            }
            .frame(width: compact ? nil : 320)
            .frame(maxWidth: compact ? .infinity : nil, maxHeight: .infinity, alignment: .top)
            .overlay(alignment: .leading) { if !compact { Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline) } }
            .accessibilityLabel("Project details")
        }
    }

    private func row<C: View>(_ title: String, @ViewBuilder _ control: () -> C) -> some View {
        HStack(spacing: 10) {
            Text(title).font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 78, alignment: .leading)
            control()
            Spacer(minLength: 0)
        }
        .frame(minHeight: 30)
    }
}

struct SidebarHeading: View {
    let title: String
    var body: some View {
        Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).padding(.bottom, 4)
    }
}

/// The toolbar button that shows or hides the details sidebar.
struct ProjectSidebarToggle: View {
    var body: some View {
        let ui = ProjectPageUI.shared
        Button { ui.sidebar.toggle() } label: {
            RoundFace(glyph: "panel-right", on: ui.sidebar)
        }
        .buttonStyle(.plain).help("Project details (⌘I)").accessibilityLabel("Project details")
    }
}

// MARK: Progress

/// Scope, started and completed now, the weekly graph, the prediction and the breakdown.
struct ProjectProgressPanel: View {
    @Environment(AppModel.self) private var app
    let projectId: String

    var body: some View {
        let ws = app.workspace
        let data = ProjectGraphData(ws, projectId: projectId)
        let last = data.weeks.last
        VStack(alignment: .leading, spacing: 12) {
            SidebarHeading(title: "Progress")
            if let last, last.scope > 0 {
                VStack(spacing: 0) {
                    legend("Scope", ProjectGraphColor.scope, data.amount(last.scope), nil)
                    legend("Started", ProjectGraphColor.started, data.amount(last.started), last.started / last.scope)
                    legend("Completed", ProjectGraphColor.completed, data.amount(last.completed), last.completed / last.scope)
                }
                ProjectProgressChart(projectId: projectId, data: data)
                predictionText(data)
                ProgressBreakdownList(projectId: projectId)
            } else {
                Text("No issues in this project yet. Progress shows here once work is added.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            }
        }
        // Reload the replay when anything changes (debounced: typing saves often).
        .task(id: "\(projectId)|\(ws.revision)") {
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled else { return }
            await ProjectPageUI.shared.load(projectId, app)
        }
    }

    @ViewBuilder private func predictionText(_ d: ProjectGraphData) -> some View {
        if let p = d.prediction {
            VStack(alignment: .leading, spacing: 2) {
                Text("Likely done around \(ProjectGraphData.shortDate(p.likely))")
                    .font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text("Between \(ProjectGraphData.shortDate(p.optimistic)) and \(ProjectGraphData.shortDate(p.pessimistic)), at \(d.amount((p.velocity * 10).rounded() / 10)) a week over the last \(p.weeks) weeks.")
                    .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                if let t = d.target {
                    Text(p.likely > t.addingTimeInterval(86_400) ? "Later than the target date." : "On pace for the target date.")
                        .font(.inter(11.5, .medium)).foregroundStyle(p.likely > t.addingTimeInterval(86_400) ? ProjectGraphColor.late : Color.cText3)
                }
            }
            .accessibilityElement(children: .combine)
        } else if let w = d.weeks.last, w.completed >= w.scope {
            Text("All work in scope is done.").font(.inter(11.5)).foregroundStyle(Color.cText3)
        } else {
            Text("A completion date shows after two full weeks of completed work.")
                .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
        }
    }

    private func legend(_ title: String, _ color: Color, _ amount: String, _ fraction: Double?) -> some View {
        HStack(spacing: 8) {
            RoundedRectangle(cornerRadius: 1.5).fill(color).frame(width: 8, height: 8)
            Text(title).font(.inter(12.5)).foregroundStyle(Color.cText2)
            Spacer()
            Text(amount).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).monospacedDigit()
            Text(fraction.map { "\(Int(($0 * 100).rounded()))%" } ?? "").font(.inter(12.5)).foregroundStyle(Color.cText3).monospacedDigit()
                .frame(width: 40, alignment: .trailing)
        }
        .frame(height: 24)
    }
}

enum ProjectGraphColor {
    static let scope = Color.cText3
    static let started = Color(hexString: "#F0BF00")
    static let completed = Color.cAccent
    static let late = Color(hexString: "#FC7840")
}

/// The weekly graph: scope, started and completed lines, the target date, the predicted
/// completion with its optimistic-to-pessimistic range, and values for the week under the pointer.
struct ProjectProgressChart: View {
    let projectId: String
    let data: ProjectGraphData

    private struct Mark: Identifiable {
        let id: String
        let series: String
        let date: Date
        let value: Double
    }

    var body: some View {
        let weeks = data.weeks
        let ui = ProjectPageUI.shared
        let marks = weeks.flatMap { w in
            [Mark(id: "s\(w.start)", series: "Scope", date: w.at, value: w.scope),
             Mark(id: "t\(w.start)", series: "Started", date: w.at, value: w.started),
             Mark(id: "c\(w.start)", series: "Completed", date: w.at, value: w.completed)]
        }
        // History keeps at least about half the width; a distant target or prediction is
        // clamped to the edge (the target then shows as a label there).
        let axis = ProjectGraphAxis(start: weeks.first?.start ?? data.now, now: data.now, target: data.target, prediction: data.prediction)
        let start = axis.start
        let end = axis.end
        let top = max(1, (weeks.map(\.scope).max() ?? 1) * 1.15)
        let hovered = ui.hover[projectId].flatMap { h in weeks.first { $0.start == h } }
        let last = weeks.last
        Chart {
            ForEach(marks.filter { $0.series == "Completed" }) { m in
                AreaMark(x: .value("Week", m.date), y: .value("Amount", m.value))
                    .foregroundStyle(ProjectGraphColor.completed.opacity(0.12))
            }
            ForEach(marks) { m in
                LineMark(x: .value("Week", m.date), y: .value("Amount", m.value), series: .value("Series", m.series))
                    .foregroundStyle(color(m.series))
                    .lineStyle(StrokeStyle(lineWidth: 1.6))
            }
            if let p = data.prediction, let last {
                RectangleMark(xStart: .value("Optimistic", axis.clamp(p.optimistic)), xEnd: .value("Pessimistic", axis.clamp(p.pessimistic)),
                              yStart: .value("Amount", 0), yEnd: .value("Amount", last.scope))
                    .foregroundStyle(ProjectGraphColor.completed.opacity(0.07))
                LineMark(x: .value("Week", data.now), y: .value("Amount", last.completed), series: .value("Series", "Prediction"))
                    .foregroundStyle(ProjectGraphColor.completed.opacity(0.8))
                    .lineStyle(StrokeStyle(lineWidth: 1.2, dash: [3, 3]))
                LineMark(x: .value("Week", axis.clamp(p.likely)), y: .value("Amount", last.scope), series: .value("Series", "Prediction"))
                    .foregroundStyle(ProjectGraphColor.completed.opacity(0.8))
                    .lineStyle(StrokeStyle(lineWidth: 1.2, dash: [3, 3]))
                PointMark(x: .value("Week", axis.clamp(p.likely)), y: .value("Amount", last.scope))
                    .foregroundStyle(ProjectGraphColor.completed)
                    .symbolSize(22)
            }
            if let t = data.target, !axis.targetBeyond {
                RuleMark(x: .value("Target", t))
                    .foregroundStyle(Color.cText2.opacity(0.7))
                    .lineStyle(StrokeStyle(lineWidth: 1, dash: [2, 2]))
                    .annotation(position: .top, alignment: .center, spacing: 2) {
                        Text("Target").font(.inter(10, .medium)).foregroundStyle(Color.cText2)
                    }
            }
            if let h = hovered {
                RuleMark(x: .value("Hover", h.at))
                    .foregroundStyle(Color.cText3.opacity(0.5))
                    .lineStyle(StrokeStyle(lineWidth: 1))
                    .annotation(position: h.at > start.addingTimeInterval((end.timeIntervalSince(start)) / 2) ? .leading : .trailing, alignment: .top, spacing: 6) {
                        HoverCard(week: h, data: data)
                    }
            }
        }
        .chartXScale(domain: start...end)
        .chartYScale(domain: 0...top)
        .chartLegend(.hidden)
        .chartXAxis {
            AxisMarks(values: [start]) { _ in
                AxisValueLabel(anchor: .topLeading) { Text(ProjectGraphData.shortDate(start)).font(.inter(10.5)).foregroundStyle(Color.cText3) }
            }
            AxisMarks(values: [end]) { _ in
                AxisValueLabel(anchor: .topTrailing) { Text(ProjectGraphData.shortDate(end)).font(.inter(10.5)).foregroundStyle(Color.cText3) }
            }
        }
        .chartYAxis {
            AxisMarks(position: .leading, values: .automatic(desiredCount: 3)) { _ in
                AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5)).foregroundStyle(Color.cSeparator)
                AxisValueLabel().font(.inter(10.5)).foregroundStyle(Color.cText3)
            }
        }
        .chartOverlay { proxy in
            GeometryReader { geo in
                Rectangle().fill(.clear).contentShape(Rectangle())
                    .onContinuousHover { phase in
                        switch phase {
                        case .active(let point):
                            guard let frame = proxy.plotFrame.map({ geo[$0] }),
                                  let date: Date = proxy.value(atX: point.x - frame.origin.x) else { return }
                            // The nearest measured week.
                            let near = weeks.min { abs($0.at.timeIntervalSince(date)) < abs($1.at.timeIntervalSince(date)) }
                            ui.hover[projectId] = near?.start
                        case .ended:
                            ui.hover[projectId] = nil
                        }
                    }
            }
        }
        .overlay(alignment: .topTrailing) {
            // A target past the axis: a marker at the edge instead of squeezing the history.
            if axis.targetBeyond, let t = data.target {
                Text("Target \(ProjectGraphData.shortDate(t)) →").font(.inter(10, .medium)).foregroundStyle(Color.cText2)
                    .offset(y: -12)
            }
        }
        .frame(height: 170)
        .padding(.top, 12)
        .accessibilityLabel("Project progress graph")
    }

    private func color(_ series: String) -> Color {
        switch series {
        case "Started": ProjectGraphColor.started
        case "Completed": ProjectGraphColor.completed
        default: ProjectGraphColor.scope
        }
    }
}

/// The values of the week under the pointer.
private struct HoverCard: View {
    let week: ProjectWeek
    let data: ProjectGraphData

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text("Week of \(ProjectGraphData.shortDate(week.start))").font(.inter(11, .medium)).foregroundStyle(Color.cText)
            line("Scope", ProjectGraphColor.scope, week.scope)
            line("Started", ProjectGraphColor.started, week.started)
            line("Completed", ProjectGraphColor.completed, week.completed)
        }
        .padding(8)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
        .fixedSize()
    }

    private func line(_ title: String, _ color: Color, _ v: Double) -> some View {
        HStack(spacing: 6) {
            Circle().fill(color).frame(width: 6, height: 6)
            Text(title).font(.inter(11)).foregroundStyle(Color.cText2)
            Spacer(minLength: 10)
            Text(data.amount(v)).font(.inter(11, .medium)).foregroundStyle(Color.cText).monospacedDigit()
        }
    }
}

/// Completion per assignee or per label; a row opens the Issues tab filtered to it.
struct ProgressBreakdownList: View {
    @Environment(AppModel.self) private var app
    let projectId: String

    var body: some View {
        let ws = app.workspace
        let ui = ProjectPageUI.shared
        let shares = ws.progressBreakdown(project: projectId, by: ui.breakdown)
        let points = ws.usesEstimates(ws.issues(inProject: projectId))
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 4) {
                ForEach(ProgressBreakdown.allCases, id: \.self) { kind in
                    Button { ui.breakdown = kind } label: {
                        Text(kind.title).font(.inter(12, .medium)).foregroundStyle(ui.breakdown == kind ? Color.cText : Color.cText3)
                            .padding(.horizontal, 8).frame(height: 24)
                            .background(ui.breakdown == kind ? Color.cSidebarSelected : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.top, 6).padding(.bottom, 2)
            ForEach(shares) { s in
                Button { app.showProjectIssues(projectId, ui.breakdown, s.key) } label: {
                    HStack(spacing: 8) {
                        lead(s, ws)
                        Text(title(s, ws)).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1)
                        Spacer(minLength: 6)
                        Text("\(fmt(s.done)) of \(fmt(s.total))\(points ? " pts" : "")").font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
                        Text("\(Int((s.fraction * 100).rounded()))%").font(.inter(12, .medium)).foregroundStyle(Color.cText2).monospacedDigit()
                            .frame(width: 36, alignment: .trailing)
                    }
                    .padding(.horizontal, 6).frame(height: 28)
                    .contentShape(Rectangle())
                }
                .buttonStyle(HoverRowStyle())
                .help("Show these issues")
            }
        }
    }

    private func fmt(_ v: Double) -> String { v == v.rounded() ? String(Int(v)) : String(format: "%.1f", v) }

    @ViewBuilder private func lead(_ s: ProgressShare, _ ws: Workspace) -> some View {
        if ProjectPageUI.shared.breakdown == .assignees {
            Avatar(user: s.key.flatMap { ws.users[$0] }, size: 16)
        } else {
            Circle().fill(s.key.flatMap { ws.labels[$0] }.map { Color(hexString: $0.color) } ?? Color.cText3.opacity(0.4)).frame(width: 9, height: 9)
                .frame(width: 16)
        }
    }

    private func title(_ s: ProgressShare, _ ws: Workspace) -> String {
        if ProjectPageUI.shared.breakdown == .assignees { return s.key.flatMap { ws.users[$0]?.name } ?? "No assignee" }
        return s.key.flatMap { ws.labels[$0] }.map(ws.labelPath) ?? "No label"
    }
}

extension AppModel {
    /// The project's Issues tab filtered to exactly one assignee or label (the breakdown's
    /// rows): the row's condition replaces the tab's filters.
    func showProjectIssues(_ projectId: String, _ kind: ProgressBreakdown, _ value: String?) {
        go(.project(projectId))
        projectTab = .issues
        projectViewId = nil
        viewFilter = kind.filter(value)
    }
}

// MARK: Projects page tabs and filter

/// Each Projects page lists only the tabs pinned to that scope.
struct ProjectViewTabsBar: View {
    let teamId: String?
    /// The page's own controls after the filter menu (list options, layout, New project): the
    /// Projects page keeps one view bar, as the issue list does, instead of a second toolbar row.
    var trailing: AnyView? = nil
    @Environment(AppModel.self) private var app
    @State private var naming = false
    @State private var name = ""
    @State private var dragging: String?

    var body: some View {
        let ws = app.workspace
        let ui = app.projectUI
        let tabs = ws.projectListTabs(teamId: teamId)
        let page = ProjectPageUI.shared
        HStack(spacing: 5) {
            TabPill(title: "All projects", on: ui.viewTab == nil) { app.openProjectTab(nil) }
                .pointTarget("automation|project-tab|all")
            // A directory or import link can open a saved view without
            // pinning it for everyone. Keep its name visible while selected.
            if let id = ui.viewTab, let active = ws.views[id], active.kind == .projects, !active.pinned, !active.isPersonalTeamTab {
                TabPill(title: active.name, on: true) { app.openProjectTab(id) }
                    .contextMenu {
                        if ws.mayManageTeamView(active) {
                            Button(active.shared ? "Pin to Projects" : "Share and pin to Projects…") { app.requestProjectPin(active) }
                        }
                        ViewTabMenu(view: active)
                    }
            }
            if let id = ui.viewTab, let active = ws.views[id], !active.shared {
                Label("Only you", systemImage: "lock").font(.inter(12)).foregroundStyle(Color.cText3)
            }
            ForEach(tabs) { v in
                TabPill(title: v.name, on: ui.viewTab == v.id) { app.openProjectTab(v.id) }
                    .pointTarget("automation|project-tab|\(v.name)")
                    .contextMenu { ViewTabMenu(view: v) }
                    .onDrag { dragging = v.id; return NSItemProvider(object: v.id as NSString) }
                    .onDrop(of: [.text], isTargeted: nil) { _ in
                        if let d = dragging, d != v.id, ws.mayManageTeamView(v) { ws.moveTab(d, before: v.id) }
                        dragging = nil
                        return true
                    }
            }
            if let teamId {
                ForEach(ws.personalTeamTabs(teamId, kind: .projects)) { v in
                    TabPill(title: v.name, on: ui.viewTab == v.id, personal: true) { app.openProjectTab(v.id) }
                        .pointTarget("automation|project-tab|\(v.name)")
                        .contextMenu { ViewTabMenu(view: v) }
                }
            }
            Spacer()
            if let id = ui.viewTab, let view = ws.views[id], view.teamId != nil {
                Label(ws.scopeName(view), systemImage: "person.2")
                    .font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            if !ui.filter.isEmpty && app.maySaveProjectTab {
                Button { name = ""; naming = true } label: {
                    Text("Save view").font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                }
                .buttonStyle(.plain)
            }
            ProjectSummaryToggle()  // VIEW-15 (ProjectSummaryViews.swift)
            ProjectFilterMenu()
            if let trailing { trailing }
        }
        .padding(.leading, Tokens.panelInset).padding(.trailing, 10).frame(height: Tokens.headerHeight)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        .alert("Share and pin this view?", isPresented: Binding(
            get: { ui.pendingPin != nil }, set: { if !$0 { ui.pendingPin = nil } }
        ), presenting: ui.pendingPin.flatMap { ws.views[$0] }) { view in
            Button("Cancel", role: .cancel) {}
            Button("Share and pin") { app.pinProjectView(view.id) }
        } message: { view in
            if view.teamId != nil {
                Text("People with access to \(ws.scopeName(view)) will see “\(view.name)” and its filters on the Projects page. Project access stays the same.")
            } else {
                Text("Everyone in the workspace will see “\(view.name)” and its filters on the Projects page. Project access stays the same.")
            }
        }
        .alert("Save project view", isPresented: $naming) {
            TextField("View name", text: $name)
            Button("Save") { app.saveProjectView(name: name) }
            Button("Cancel", role: .cancel) {}
        } message: {
            if let team = teamId.flatMap({ ws.teams[$0] }) {
                Text("People with access to \(team.name) will see this tab and its filters on the team’s Projects page.")
            } else {
                Text("Keeps these filters as a tab on the Projects page, shared with the workspace.")
            }
        }
        .alert("Rename view", isPresented: Binding(get: { page.renaming.flatMap { ws.views[$0] }?.kind == .projects }, set: { if !$0 { page.renaming = nil } })) {
            TextField("Name", text: Binding(get: { page.draftName }, set: { page.draftName = $0 }))
            Button("Rename") { app.renameTab() }
            Button("Cancel", role: .cancel) { page.renaming = nil }
        }
        // The open tab's filter conditions, read-only.
        if let v = ui.viewTab.flatMap({ ws.views[$0] }), let f = ViewJSON.decode(ProjectFilter.self, v.filtersJSON), !f.isEmpty {
            ProjectFilterSummary(filter: f)
        }
        if !ui.filter.isEmpty {
            ProjectFilterSummary(filter: ui.filter, editable: true)
        }
    }
}

/// Copy link, favorite, rename, unpin and delete: the same menu on every view tab.
struct ViewTabMenu: View {
    @Environment(AppModel.self) private var app
    let view: SavedView

    var body: some View {
        let ws = app.workspace
        Button("Copy link") { app.copy("tangent://view/\(view.id)") }
        Button(ws.favorite(.view, view.id) == nil ? "Add to favorites" : "Remove from favorites") { ws.toggleFavorite(.view, view.id) }
        Button("Rename…") { ProjectPageUI.shared.draftName = view.name; ProjectPageUI.shared.renaming = view.id }
        if view.projectId != nil {
            Button("Edit filters") { app.go(.view(view.id)); app.filterPanelOpen = true }
        }
        // INBOX-27: follow a project view (ProjectViewsUI.swift).
        if view.kind == .projects { FollowViewButton(view: view) }
        PersonalTeamTabButton(view: view)
        if view.kind == .projects && view.pinned && ws.mayManageTeamView(view) {
            Button("Remove from Projects page") { ws.setPinned(view.id, false); if app.projectUI.viewTab == view.id { app.openProjectTab(nil) } }
        }
        if view.ownerId == ws.meId {
            Divider()
            Button("Delete view", role: .destructive) { app.deleteTab(view.id) }
        }
    }
}

extension AppModel {
    /// What "Add saved view to Projects page" offers: project-list views that are not tabs (an
    /// initiative's tabs stay on their initiative, `Workspace.projectListViews`).
    var projectViewsToPin: [SavedView] {
        workspace.projectListViews.filter { view in
            !view.pinned && workspace.mayManageTeamView(view) &&
                (projectUI.pageTeamId == nil || projectUI.pageTeamId == view.teamId)
        }
    }

    var maySaveProjectTab: Bool {
        guard let id = projectUI.pageTeamId else { return true }
        guard let team = workspace.teams[id] else { return false }
        return TeamRules.mayEdit(workspace, team: team, area: .views)
    }

    func requestProjectPin(_ view: SavedView) {
        if view.shared {
            pinProjectView(view.id)
        } else if view.ownerId == workspace.meId {
            projectUI.pendingPin = view.id
        }
    }

    func pinProjectView(_ id: String) {
        guard let view = workspace.views[id], view.kind == .projects, !view.pinned,
              view.shared || view.ownerId == workspace.meId else { return }
        workspace.setPinned(id, true)
        guard workspace.views[id]?.pinned == true else { return }
        if projectUI.pageTeamId != view.teamId { go(.projects(view.teamId)) }
        openProjectTab(id)
    }

    /// Opens a Projects page tab with the display it was saved with; "All projects" (nil)
    /// goes back to the default display, not the last view's (`ProjectViewDisplay.forTab`).
    func openProjectTab(_ id: String?) {
        if let id {
            guard let view = workspace.views[id], view.kind == .projects, view.initiativeId == nil,
                  ((view.pinned || view.isPersonalTeamTab) ? view.teamId : nil) == projectUI.pageTeamId else { return }
        }
        projectUI.viewTab = id
        let d = ProjectViewDisplay.forTab(id, in: workspace)
        projectUI.apply(d)  // grouping, ordering, completed window, timeline (ProjectViewsUI.swift)
        projectLayout = d.layout.flatMap(ProjectLayout.init(rawValue:)) ?? .list
    }

    /// Saves the Projects page filter as a pinned view tab and opens it.
    func saveProjectView(name: String) {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !n.isEmpty, maySaveProjectTab else { return }
        let display = projectUI.display(layout: projectLayout)
        let id = workspace.createProjectView(name: n, teamId: projectUI.pageTeamId, filter: projectUI.filter, display: display)
        projectUI.filter = ProjectFilter()
        projectUI.viewTab = id
    }

    func renameTab() {
        let ui = ProjectPageUI.shared
        let n = ui.draftName.trimmingCharacters(in: .whitespacesAndNewlines)
        if let id = ui.renaming, !n.isEmpty { workspace.updateView(id, name: n) }
        ui.renaming = nil
    }

    func deleteTab(_ id: String) {
        if projectViewId == id { projectViewId = nil }
        if projectUI.viewTab == id { openProjectTab(nil) }
        workspace.deleteView(id)
    }
}

/// A page tab: a capsule, filled when selected.
struct TabPill: View {
    let title: String
    let on: Bool
    var personal = false
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 4) {
                if personal { Image(systemName: "lock").font(.system(size: 10)).accessibilityLabel("Only you") }
                Text(title)
            }.font(.inter(13)).foregroundStyle(on ? Color.cText : Color.cText2).lineLimit(1)
                .padding(.horizontal, 10).frame(height: 28)
                .background(on ? Color.cSidebarSelected : (hover ? Color.cHover : Color.cPanelRaised), in: Capsule())
                .overlay(Capsule().strokeBorder(on ? Color.clear : Color.cBorder, lineWidth: 1))
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}

/// The Projects page's filter menu: status, priority, lead, team, labels and health. With
/// `target` it edits that filter instead (an initiative tab's, INIT-14).
struct ProjectFilterMenu: View {
    @Environment(AppModel.self) private var app
    var target: Binding<ProjectFilter>? = nil

    private var filter: ProjectFilter {
        get { target?.wrappedValue ?? app.projectUI.filter }
        nonmutating set { if let target { target.wrappedValue = newValue } else { app.projectUI.filter = newValue } }
    }

    var body: some View {
        let ws = app.workspace
        Menu {
            Menu("Status") { ForEach(ProjectStatus.allCases, id: \.self) { s in item(.projectStatus, s.rawValue, s.title) } }
            Menu("Dependencies") { ForEach(DependencyFilter.allCases, id: \.self) { d in item(.dependency, d.rawValue, d.title) } }  // PROJ-32
            Menu("Priority") { ForEach(Priority.menuOrder, id: \.self) { p in item(.priority, String(p.rawValue), p.title) } }
            Menu("Lead") {
                item(.lead, nil, "No lead")
                ForEach(ws.users.values.sorted { $0.name < $1.name }) { u in item(.lead, u.id, u.name) }
            }
            Menu("Teams") { ForEach(ws.sortedTeams) { t in item(.team, t.id, t.name) } }
            Menu("Labels") { ProjectLabelFilterItems(target: target) }  // PROJ-28: groups and same-named team labels as one
            Menu("Health") {
                item(.health, nil, "No update")
                ForEach(ProjectHealth.allCases, id: \.self) { h in item(.health, h.rawValue, h.title) }
            }
            // Customers with a request on the project or its issues (CUST-17), while customers are on.
            if ws.customersEnabled {
                Menu("Customers") {
                    item(.customer, nil, "No customer")
                    ForEach(ws.sortedCustomers) { c in item(.customer, c.id, c.name) }
                }
            }
            if !filter.isEmpty {
                Divider()
                Button("Clear filters") { filter = ProjectFilter() }
            }
            // Saved project views that are not tabs (taken off, or saved elsewhere): pin one back.
            let unpinned = app.projectViewsToPin
            if target == nil, !unpinned.isEmpty {
                Divider()
                Menu("Add saved view to Projects page") {
                    ForEach(unpinned) { v in
                        Button { app.requestProjectPin(v) } label: {
                            if v.shared { Text(v.name) } else { Label(v.name + "…", systemImage: "lock") }
                        }
                    }
                }
            }
        } label: {
            RoundFace(glyph: "list-filter", on: !filter.isEmpty)
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Filter projects")
    }

    private func item(_ field: ProjectCondition.Field, _ value: String?, _ title: String) -> some View {
        Button { var f = filter; f.toggle(field, value); filter = f } label: {
            if filter.values(field).contains(value) { Label(title, systemImage: "checkmark") } else { Text(title) }
        }
    }
}

/// The conditions of a project filter as chips ("Status is Started").
struct ProjectFilterSummary: View {
    @Environment(AppModel.self) private var app
    let filter: ProjectFilter
    var editable = false
    /// The filter the chips' x buttons edit (default: the Projects page's).
    var target: Binding<ProjectFilter>? = nil
    /// Inside a page section (an initiative's tabs): no page inset or separator.
    var bare = false

    var body: some View {
        let ws = app.workspace
        HStack(spacing: 6) {
            ForEach(Array(filter.conditions.enumerated()), id: \.offset) { i, c in
                HStack(spacing: 5) {
                    Text(c.field.title).foregroundStyle(Color.cText3)
                    Text(PlanningFilterText.op(c.op, count: c.values.count, plural: PlanningFilterText.plural(c.field))).foregroundStyle(Color.cText3)
                    Text(c.values.map { PlanningFilterText.label(c.field, $0, ws) }.joined(separator: ", ")).foregroundStyle(Color.cText)
                    if editable {
                        Button { if let target { target.wrappedValue.conditions.remove(at: i) } else { app.projectUI.filter.conditions.remove(at: i) } } label: { Glyph(name: "x", size: 11).foregroundStyle(Color.cText3) }
                            .buttonStyle(.plain)
                    }
                }
                .font(.inter(12, .medium))
                .padding(.horizontal, 8).frame(height: 24)
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            Spacer()
        }
        .padding(.horizontal, bare ? 0 : Tokens.panelInset).frame(height: bare ? 30 : 38)
        .overlay(alignment: .bottom) { if !bare { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) } }
    }

}

/// The same operators and names appear on chips and in the Views directory.
@MainActor
enum PlanningFilterText {
    static func plural(_ field: ProjectCondition.Field) -> Bool {
        [.team, .label, .member, .customer, .dependency].contains(field)
    }

    static func op(_ op: ProjectCondition.Op, count: Int, plural: Bool) -> String {
        switch op {
        case .in where plural: count > 1 ? "include any of" : "include"
        case .in: count > 1 ? "is any of" : "is"
        case .notIn: plural ? "exclude" : "is not"
        case .empty: plural ? "are empty" : "is empty"
        case .notEmpty: plural ? "are set" : "is set"
        case .before: "before"
        case .after: "on or after"
        case .contains: "contains"
        }
    }

    static func label(_ field: ProjectCondition.Field, _ v: String?, _ ws: Workspace) -> String {
        guard let v else { return field == .lead ? "No lead" : field == .health ? "No update" : field == .customer ? "No customer" : "None" }
        switch field {
        case .projectStatus: return ProjectStatus(rawValue: v)?.title ?? v
        case .priority: return Int(v).flatMap(Priority.init(rawValue:))?.title ?? v
        case .lead, .member: return ws.users[v]?.name ?? "Unavailable member"
        case .team: return ws.teams[v]?.name ?? "Unavailable team"
        case .initiative: return ws.initiatives[v]?.name ?? "Unavailable initiative"
        case .label: return ws.projectLabels[v]?.name ?? "Unavailable label"
        case .health: return ProjectHealth(rawValue: v)?.title ?? v
        case .dependency: return DependencyFilter(rawValue: v)?.title ?? v
        case .customer: return ws.customers[v]?.name ?? "Unavailable customer"
        default: return v
        }
    }

    private static func initiativeLabel(_ field: InitiativeCondition.Field, _ v: String?, _ ws: Workspace) -> String {
        switch field {
        case .initiativeStatus: v.flatMap(InitiativeStatus.init(rawValue:))?.title ?? "Unknown status"
        case .owner: v == nil ? "No owner" : label(.lead, v, ws)
        case .team: label(.team, v, ws)
        case .priority: label(.priority, v, ws)
        case .health: label(.health, v, ws)
        case .targetDate: label(.targetDate, v, ws)
        case .customer: label(.customer, v, ws)
        case .name: label(.name, v, ws)
        }
    }

    private static func term(_ field: String, _ operation: ProjectCondition.Op, _ values: [String], plural: Bool) -> String {
        let verb = op(operation, count: values.count, plural: plural)
        return [field, verb, values.joined(separator: ", ")].filter { !$0.isEmpty }.joined(separator: " ")
    }

    static func summary(_ view: SavedView, in ws: Workspace) -> String {
        if view.kind == .initiatives {
            guard let f = ViewJSON.decode(InitiativeFilter.self, view.filtersJSON), !f.isEmpty else { return "Initiative view" }
            return f.conditions.map { c in
                term(c.field.title, c.op, c.values.map { initiativeLabel(c.field, $0, ws) }, plural: c.field == .customer)
            }.joined(separator: f.match == .any ? " or " : " and ")
        }
        guard let f = ViewJSON.decode(ProjectFilter.self, view.filtersJSON), !f.isEmpty else { return "Projects page view" }
        return f.conditions.map { c in
            term(c.field.title, c.op, c.values.map { label(c.field, $0, ws) }, plural: plural(c.field))
        }.joined(separator: f.match == .any ? " or " : " and ")
    }
}
