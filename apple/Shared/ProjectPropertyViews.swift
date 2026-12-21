import SwiftUI
import TangentKit

// Project properties on the overview (identifier, priority, lead team, members, fuzzy dates,
// the deleted banner), the project list's grouping, date filter, drag ordering and bulk
// priority, "Recently deleted", the milestone rail on a project's issues, per-team issue
// tabs and milestone suggestions in the composer. Shared by the Mac and iOS apps.

/// Project list and page state that outlives a view (`AppModel.projectUI`).
@MainActor
@Observable
final class ProjectUIState {
    /// How project lists are grouped.
    var grouping: ProjectGrouping = .none
    /// Only projects whose target date falls in this period.
    var period: ProjectPeriod?
    /// Only projects whose latest update matches (`Workspace+Updates.swift`).
    var latestUpdate: LatestUpdateFilter?
    /// The project list shows "Recently deleted" instead.
    var showDeleted = false
    /// Projects selected in a list (⌘-click), for bulk changes.
    var selection: Set<String> = []
    /// The group a drag is over.
    var dropTarget: String?
    /// The team tab of a multi-team project's issues (`nil`: all teams), per project.
    var teamTab: [String: String] = [:]
    /// The milestone whose target date is being changed.
    var editingMilestoneDate: String?
    /// A nil team is the workspace Projects page.
    var pageTeamId: String?
    /// The current Projects page's open view tab (`nil`: All projects), `ProjectPageViews.swift`.
    var viewTab: String?
    /// Pinning shares a private view with the workspace. Wait for consent.
    var pendingPin: String?
    /// Filters typed into the Projects page's filter menu (saved as a view tab from there).
    var filter = ProjectFilter()
    // Display options of project views (VIEW-53, VIEW-54) and the timeline (VIEW-29..31);
    // `ProjectViewsUI.swift` saves and restores them with a view.
    var ordering: ProjectOrdering = .manual
    var reverse = false
    var completed: CompletedProjects = .all
    var zoom: TimelineZoom = .month
    var timelineProperties: [TimelineProperty] = TimelineProperty.defaults
    /// The team whose cycles show behind the timeline (`nil`: none).
    var cycleTeamId: String?
    /// The label group a `labelGroup` grouping uses, and label groups shown as list columns (PROJ-28).
    var labelGroupId: String?
    var labelGroupColumns: [String] = []
    /// A day the timeline should scroll to (automation and the Today button set it).
    var timelineScrollTo: Date?
    /// The timeline's horizontal scroll offset and its first visible day, as last drawn.
    var timelineOffset: CGFloat = 0
    /// How wide the timeline's visible part is (to keep its middle day in place on zoom).
    var timelineVisibleWidth: CGFloat = 0
    var timelineFirstDay: Date?

    /// What a drop of projects onto a group (before a project in it, or at its end) does:
    /// each keeps its order and takes the group's priority.
    func drop(_ ws: Workspace, ids: [String], into group: ProjectGroup, before: String?) -> Bool {
        guard let priority = group.priority else { return false }
        let ids = ids.filter { ws.projects[$0] != nil && $0 != before }
        for id in ids { ws.moveProject(id, priority: priority, before: before) }
        return !ids.isEmpty
    }

    /// The projects a context-menu action on `id` applies to: the selection when `id` is in it.
    func targets(_ id: String) -> [String] { selection.contains(id) ? Array(selection) : [id] }
}

// MARK: Chips

struct ProjectPriorityMenu: View {
    let priority: Priority
    let onPick: (Priority) -> Void

    var body: some View {
        Menu {
            ForEach(Priority.menuOrder, id: \.self) { p in
                Button { onPick(p) } label: {
                    if p == priority { Label(p.title, systemImage: "checkmark") } else { Text(p.title) }
                }
            }
        } label: {
            Chip { PriorityIcon(priority: priority, size: 14); Text(priority == .none ? "Priority" : priority.title) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Project priority")
    }
}

/// People on the project besides the lead.
struct ProjectMembersMenu: View {
    @Environment(AppModel.self) private var app
    let project: Project

    var body: some View {
        let ws = app.workspace
        let members = project.memberIds.compactMap { ws.users[$0] }
        Menu {
            ForEach(ws.sortedUsers) { u in
                Button { ws.toggleProjectMember(project.id, u.id) } label: {
                    if project.memberIds.contains(u.id) { Label(u.name, systemImage: "checkmark") } else { Text(u.name) }
                }
            }
        } label: {
            Chip {
                if members.isEmpty {
                    Glyph(name: "users", size: 13); Text("Members")
                } else {
                    HStack(spacing: -5) { ForEach(members.prefix(4)) { Avatar(user: $0, size: 16).overlay(Circle().strokeBorder(Color.cPanel, lineWidth: 1.5)) } }
                    Text(members.count == 1 ? members[0].name : "\(members.count) members")
                }
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Members")
    }
}

/// The project's teams, and which one leads it.
struct ProjectTeamsMenu: View {
    @Environment(AppModel.self) private var app
    let project: Project

    var body: some View {
        let ws = app.workspace
        let teams = ws.projectTeams(project.id)
        Menu {
            Section("Teams") {
                // Teams in use, plus any out of use the project still lists so it can be taken off.
                ForEach(ws.allTeamsSorted.filter { $0.isActive || project.teamIds.contains($0.id) }) { t in
                    Button {
                        var ids = project.teamIds
                        if let i = ids.firstIndex(of: t.id) { ids.remove(at: i) } else { ids.append(t.id) }
                        ws.updateProject(project.id, ["team_ids": .from(ids)])
                    } label: {
                        if project.teamIds.contains(t.id) { Label(t.name, systemImage: "checkmark") } else { Text(t.name) }
                    }
                }
            }
            if teams.count > 1 {
                Section("Lead team") {
                    ForEach(teams) { t in
                        Button { ws.setLeadTeam(project.id, t.id) } label: {
                            if t.id == project.leadTeamId { Label(t.name, systemImage: "checkmark") } else { Text(t.name) }
                        }
                    }
                }
            }
        } label: {
            Chip {
                Glyph(name: "users", size: 13)
                if teams.isEmpty {
                    Text("Teams")
                } else {
                    Text(teams.map(\.key).joined(separator: ", "))
                    if teams.count > 1, let lead = project.leadTeamId.flatMap({ ws.teams[$0] }) {
                        Text("· \(lead.key) leads").foregroundStyle(Color.cText3)
                    }
                }
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Teams and lead team")
    }
}

/// A project date that may be a whole year, half, quarter or month, or one day.
struct FuzzyDateChip: View {
    let placeholder: String
    let day: String?
    let resolution: DateResolution
    let onPick: (String?, DateResolution) -> Void
    @State private var open = false
    @State private var res: DateResolution = .day
    @State private var year = Calendar(identifier: .gregorian).component(.year, from: Date())

    var body: some View {
        Button {
            res = day == nil ? .day : resolution
            year = day.flatMap { FuzzyDate.fiscalYear(of: $0) } ?? year
            open.toggle()
        } label: {
            Chip {
                Glyph(name: "calendar", size: 13)
                Text(Self.text(day, resolution) ?? placeholder)
            }
        }
        .buttonStyle(.plain)
        .popover(isPresented: $open) { picker.padding(12) }
    }

    static func text(_ day: String?, _ r: DateResolution) -> String? {
        guard let day else { return nil }
        return FuzzyDate.label(day, r) ?? RelativeDate.dayFormatter.date(from: day).map(DateText.short) ?? day
    }

    private var picker: some View {
        VStack(alignment: .leading, spacing: 10) {
            Picker("", selection: $res) {
                ForEach([DateResolution.day, .month, .quarter, .half, .year], id: \.self) { Text($0.title).tag($0) }
            }
            .pickerStyle(.segmented).labelsHidden()
            if res == .day {
                DatePicker("", selection: Binding(
                    get: { day.flatMap { RelativeDate.dayFormatter.date(from: $0) } ?? Date() },
                    set: { onPick(RelativeDate.dayFormatter.string(from: $0), .day) }
                ), displayedComponents: .date)
                .datePickerStyle(.graphical).labelsHidden()
            } else {
                HStack {
                    Button { year -= 1 } label: { Image(systemName: "chevron.left").frame(width: 24, height: 24).contentShape(Rectangle()) }.buttonStyle(.plain)
                    Text(FuzzyDate.fiscalStartMonth == 1 ? String(year) : "FY\(year)").font(.inter(13, .medium)).monospacedDigit().frame(maxWidth: .infinity)
                    Button { year += 1 } label: { Image(systemName: "chevron.right").frame(width: 24, height: 24).contentShape(Rectangle()) }.buttonStyle(.plain)
                }
                .foregroundStyle(Color.cText2)
                LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 6), count: res == .month ? 4 : 2), spacing: 6) {
                    ForEach(periods, id: \.self) { start in
                        let chosen = resolution == res && day.map { FuzzyDate.snap($0, res, end: false) == start } == true
                        Button { onPick(start, res); open = false } label: {
                            Text(res == .month ? String(FuzzyDate.label(start, .month)?.prefix(3) ?? "") : FuzzyDate.label(start, res) ?? start)
                                .font(.inter(12.5, .medium)).foregroundStyle(chosen ? Color.white : Color.cText2)
                                .frame(maxWidth: .infinity).frame(height: 28)
                                .background(chosen ? Color.cAccent : Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(chosen ? Color.clear : Color.cBorder, lineWidth: 1))
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
            if day != nil {
                Button("Clear \(placeholder.lowercased())") { onPick(nil, .day); open = false }.font(.inter(12.5))
            }
        }
        .frame(width: 280)
    }

    /// First days of the periods offered for `year` at the chosen resolution: the fiscal
    /// year's quarters and halves when it does not start in January (TEAM-03).
    private var periods: [String] {
        FuzzyDate.periodStarts(fiscalYear: year, res)
    }
}

/// On a project in "Recently deleted": when it goes for good, and Restore.
struct DeletedProjectBanner: View {
    @Environment(AppModel.self) private var app
    let project: Project

    var body: some View {
        let ws = app.workspace
        let days = ws.daysUntilPurge(project)
        HStack(spacing: 10) {
            Glyph(name: "trash-2", size: 14).foregroundStyle(Color.cText2)
            Text("This project is in Recently deleted. It will be removed for good in \(days) day\(days == 1 ? "" : "s").")
                .font(.inter(13)).foregroundStyle(Color.cText2)
            Spacer(minLength: 8)
            BarButton(title: "Restore", prominent: true) { ws.restoreProject(project.id) }
        }
        .padding(.horizontal, 12).frame(minHeight: 40)
        .background(Color.cGroupHeader, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

/// Shown on an archived project's page (opened by link or from search): it left the project
/// lists when the server archived it, and Restore brings it back.
struct ArchivedProjectBanner: View {
    @Environment(AppModel.self) private var app
    let project: Project

    var body: some View {
        HStack(spacing: 10) {
            Glyph(name: "archive", size: 14).foregroundStyle(Color.cText2)
            Text(project.autoArchivedAt != nil
                 ? "This project was archived automatically \(DateText.relative(project.archivedAt ?? Date())) after it closed."
                 : "This project is archived.")
                .font(.inter(13)).foregroundStyle(Color.cText2)
            Spacer(minLength: 8)
            BarButton(title: "Restore", prominent: true) { app.workspace.unarchiveProject(project.id) }
        }
        .padding(.horizontal, 12).frame(minHeight: 40)
        .background(Color.cGroupHeader, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

// MARK: Project list

/// The project list's options: grouping, a target-date filter and "Recently deleted".
struct ProjectListOptions: View {
    @Environment(AppModel.self) private var app
    let projects: [Project]
    let deletedCount: Int

    var body: some View {
        let ui = app.projectUI
        let ws = app.workspace
        Menu {
            // Grouping, ordering, completed projects and the timeline (ProjectViewsUI.swift).
            ProjectDisplayMenuItems()
            Divider()
            Menu("Target date") {
                Button { ui.period = nil } label: { if ui.period == nil { Label("Any time", systemImage: "checkmark") } else { Text("Any time") } }
                ForEach(ws.targetPeriods(projects), id: \.self) { p in
                    Button { ui.period = p } label: { if ui.period == p { Label(p.title, systemImage: "checkmark") } else { Text(p.title) } }
                }
            }
            Menu("Latest update") {
                Button { ui.latestUpdate = nil } label: { if ui.latestUpdate == nil { Label("Any time", systemImage: "checkmark") } else { Text("Any time") } }
                ForEach(LatestUpdateFilter.presets, id: \.self) { f in
                    Button { ui.latestUpdate = f } label: { if ui.latestUpdate == f { Label(f.title, systemImage: "checkmark") } else { Text(f.title) } }
                }
                Divider()
                LatestUpdateDateButtons()
            }
            Divider()
            Button(ui.showDeleted ? "Back to projects" : "Recently deleted (\(deletedCount))") { ui.showDeleted.toggle() }
        } label: {
            RoundFace(glyph: "sliders-horizontal", on: ui.grouping != .none || ui.ordering != .manual || ui.completed != .all || ui.period != nil || ui.latestUpdate != nil || ui.showDeleted)
        }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .help("Display options, target date, latest update and recently deleted")
    }
}

/// Projects in groups. With priority grouping, rows can be dragged within a group to reorder,
/// or into another group to change their priority.
struct ProjectGroupedList: View {
    @Environment(AppModel.self) private var app
    let projects: [Project]

    var body: some View {
        let ws = app.workspace
        let ui = app.projectUI
        let groups = ws.projectGroups(projects, by: ui.grouping, labelGroupId: ui.labelGroupId)
        ScrollView {
            LazyVStack(spacing: 0) {
                if let period = ui.period {
                    HStack(spacing: 8) {
                        Text("Target date in \(period.title)").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        Button { ui.period = nil } label: { Image(systemName: "xmark").font(.system(size: 10, weight: .semibold)).foregroundStyle(Color.cText3) }
                            .buttonStyle(.plain).accessibilityLabel("Clear the date filter")
                        Spacer()
                    }
                    .padding(.horizontal, Tokens.pageEdge).frame(height: 32)
                }
                if !ui.selection.isEmpty { ProjectSelectionBar() }
                ProjectListHeader()
                ForEach(groups) { g in
                    if ui.grouping != .none { groupHeader(g) }
                    ForEach(g.projects) { p in row(p, in: g) }
                }
            }
        }
    }

    private func groupHeader(_ g: ProjectGroup) -> some View {
        let ui = app.projectUI
        // The issue list's band (`PageSectionHeader`), its icon and title on the rows' edge.
        return HStack(spacing: 8) {
            ProjectGroupIcon(group: g, grouping: ui.grouping)
            Text(g.title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
            Text("\(g.projects.count)").font(.inter(13)).foregroundStyle(Color.cText3)
            Spacer()
        }
        .padding(.horizontal, CGFloat(SharedLook.bandTitlePadding)).frame(height: Tokens.groupBandHeight)
        .background(ui.dropTarget == g.id ? Color.cSelected : Color.cGroupHeader, in: RoundedRectangle(cornerRadius: 6))
        .padding(.horizontal, Tokens.panelInset).padding(.top, 2)
        .dropDestination(for: String.self) { ids, _ in
            ui.drop(app.workspace, ids: ids, into: g, before: nil)
        } isTargeted: { on in ui.dropTarget = on ? g.id : (ui.dropTarget == g.id ? nil : ui.dropTarget) }
    }

    @ViewBuilder private func row(_ p: Project, in g: ProjectGroup) -> some View {
        let ui = app.projectUI
        let r = ProjectListRow(project: p, selected: ui.selection.contains(p.id))
        if g.priority != nil {
            r.draggable(p.id)
                .dropDestination(for: String.self) { ids, _ in
                    ui.drop(app.workspace, ids: ids, into: g, before: p.id)
                }
        } else {
            r
        }
    }
}

/// Above a project list with selected projects: how many, priority for all, clear.
struct ProjectSelectionBar: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = app.projectUI
        let ws = app.workspace
        HStack(spacing: 8) {
            Text("\(ui.selection.count) selected").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
            ProjectPriorityMenu(priority: .none) { ws.setProjectPriority(Array(ui.selection), $0) }
            Spacer()
            Button("Clear") { ui.selection = [] }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText3)
        }
        .padding(.horizontal, Tokens.pageEdge).frame(height: 38)
        .background(Color.cSelected.opacity(0.6))
    }
}

/// "Recently deleted": projects waiting to be purged, with Restore.
struct DeletedProjectsList: View {
    @Environment(AppModel.self) private var app
    let teamId: String?

    var body: some View {
        let ws = app.workspace
        let list = ws.deletedProjects(team: teamId)
        if list.isEmpty {
            PageEmpty(glyph: "trash-2", title: "Nothing recently deleted",
                      detail: "Deleted projects wait here for 30 days, then they are removed for good. Their issues stay.")
        } else {
            ScrollView {
                LazyVStack(spacing: 0) {
                    PageSectionHeader(title: "Recently deleted", count: list.count, band: true)
                    ForEach(list) { p in
                        let days = ws.daysUntilPurge(p)
                        PageRow(height: Tokens.rowHeight, action: { app.go(.project(p.id)) }) {
                            ProjectIcon(project: p, size: 14).opacity(0.6)
                            Text(p.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText2).lineLimit(1)
                            if let ident = p.identifier { Text(ident).font(.inter(12.5)).foregroundStyle(Color.cText3) }
                            Spacer()
                            Text("Removed for good in \(days) day\(days == 1 ? "" : "s")").font(.inter(12.5)).foregroundStyle(Color.cText3)
                            BarButton(title: "Restore") { ws.restoreProject(p.id) }
                        }
                        .contextMenu {
                            Button("Restore") { ws.restoreProject(p.id) }
                            Button("Delete for good", role: .destructive) { ws.deleteProjectForever(p.id) }
                        }
                    }
                }
            }
        }
    }
}

// MARK: Project issues

/// Team tabs on the issues of a project shared by several teams.
struct ProjectTeamTabs: View {
    @Environment(AppModel.self) private var app
    let projectId: String

    var body: some View {
        let ws = app.workspace
        let teams = ws.projectTeams(projectId)
        let ui = app.projectUI
        if teams.count > 1 {
            HStack(spacing: 6) {
                tab("All teams", count: ws.issues(inProject: projectId).count, on: ui.teamTab[projectId] == nil) { ui.teamTab[projectId] = nil }
                ForEach(teams) { t in
                    tab(t.name, count: ws.issues(inProject: projectId).filter { $0.teamId == t.id }.count, lead: t.id == ws.projects[projectId]?.leadTeamId,
                        on: ui.teamTab[projectId] == t.id) { ui.teamTab[projectId] = t.id }
                }
                Spacer()
            }
            .padding(.horizontal, Tokens.panelInset).frame(height: 38)
            .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        }
    }

    private func tab(_ title: String, count: Int, lead: Bool = false, on: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Text(title).font(.inter(12.5, .medium)).foregroundStyle(on ? Color.cText : Color.cText2)
                if lead { Text("Lead").font(.inter(11, .medium)).foregroundStyle(Color.cText3) }
                Text("\(count)").font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
            }
            .padding(.horizontal, 10).frame(height: 26)
            .background(on ? Color.cSidebarSelected : Color.clear, in: Capsule())
            .overlay(Capsule().strokeBorder(on ? Color.cBorderStrong : Color.cBorder, lineWidth: 1))
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
    }
}

/// Beside a project's issues: its milestones with progress. Click one to see its issues;
/// drop issues on one to put them in it.
struct ProjectMilestoneRail: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    @State private var target: String?

    var body: some View {
        let ws = app.workspace
        let list = ws.milestones(of: projectId)
        let picked = app.viewFilter.conditions.first { $0.field == .milestone && $0.op == .in && $0.values.count == 1 }?.values.first ?? nil
        let focus = ws.focusMilestone(of: projectId)?.id
        VStack(alignment: .leading, spacing: 4) {
            Text("Milestones").font(.inter(12, .medium)).foregroundStyle(Color.cText3).padding(.horizontal, 8).padding(.bottom, 4)
            ForEach(list) { m in
                let pct = ws.milestonePercent(m.id)
                let (done, total) = ws.milestoneProgress(m.id)
                Button {
                    if picked == m.id { var f = app.viewFilter; f.remove(.milestone); app.viewFilter = f } else { app.showMilestone(m.id) }
                } label: {
                    HStack(spacing: 8) {
                        MilestoneGlyph(fraction: total == 0 ? 0 : Double(done) / Double(total), size: 13, focus: m.id == focus)
                        Text(m.name).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                        Spacer(minLength: 4)
                        Text("\(pct)%").font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
                    }
                    .padding(.horizontal, 8).frame(height: 30)
                    .background(target == m.id || picked == m.id ? Color.cSelected : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(target == m.id ? Color.cAccent : Color.clear, lineWidth: 1))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .pointTarget("milestone|" + m.name)
                .dropDestination(for: String.self) { items, _ in
                    Self.drop(ws, items: items, onto: m.id)
                } isTargeted: { on in target = on ? m.id : (target == m.id ? nil : target) }
                .help(m.id == focus ? "\(m.name): in focus, \(done) of \(total) done" : "\(m.name): \(done) of \(total) done")
            }
        }
        .padding(10)
        .frame(width: 220, alignment: .topLeading)
        .frame(maxHeight: .infinity, alignment: .top)
        .overlay(alignment: .leading) { Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline) }
    }

    /// Issues dragged from a list arrive as "tangent-issues:id,id"; plain ids work too.
    static func drop(_ ws: Workspace, items: [String], onto milestoneId: String) -> Bool {
        #if DEBUG
        DropTrace.note("milestone \(ws.milestones[milestoneId]?.name ?? "?"):" + items.joined(separator: ";"))
        #endif
        let ids = items.flatMap { s -> [String] in
            let body = s.hasPrefix("tangent-issues:") ? String(s.dropFirst("tangent-issues:".count)) : s
            return body.split(separator: ",").map(String.init)
        }.filter { ws.issues[$0] != nil }
        guard !ids.isEmpty else { return false }
        ws.setMilestone(ids, milestoneId)
        return true
    }
}

// MARK: Composer

/// In the new-issue composer of a project issue: the milestone chip.
struct ComposerMilestonePicker: View {
    @Environment(AppModel.self) private var app
    let draft: NewIssueDraft

    var body: some View {
        if let pid = draft.projectId, !app.workspace.milestones(of: pid).isEmpty {
            MilestoneMenu(projectId: pid, milestoneId: draft.milestoneId) { app.newIssue?.milestoneId = $0 }
        }
    }
}

/// Under the composer's properties: the milestones that fit, to pick with one click, while
/// none is picked.
struct ComposerMilestoneSuggestions: View {
    @Environment(AppModel.self) private var app
    let draft: NewIssueDraft

    var body: some View {
        let ws = app.workspace
        if let pid = draft.projectId, draft.milestoneId == nil {
            let list = Array(ws.suggestedMilestones(projectId: pid, title: draft.title).prefix(3))
            if !list.isEmpty {
                HStack(spacing: 6) {
                    Text("Suggested milestones").font(.inter(12)).foregroundStyle(Color.cText3)
                    ForEach(list) { m in
                        Button { app.newIssue?.milestoneId = m.id } label: {
                            HStack(spacing: 5) {
                                MilestoneGlyph(fraction: Double(ws.milestonePercent(m.id)) / 100, size: 12)
                                Text(m.name).font(.inter(12, .medium)).foregroundStyle(Color.cText2).lineLimit(1)
                            }
                            .padding(.horizontal, 8).frame(height: 22)
                            .overlay(Capsule().strokeBorder(Color.cBorder, style: StrokeStyle(lineWidth: 1, dash: [3, 2])))
                            .contentShape(Capsule())
                        }
                        .buttonStyle(.plain).help("Put the issue in \(m.name)")
                    }
                }
                .padding(.horizontal, 18).padding(.top, 10)
            }
        }
    }
}

// MARK: Command menu

extension CommandPalette {
    /// "Move to milestone…" (⇧M): the milestones of the issues' project, or of every project
    /// when they are in none or several (picking one moves the issues into its project).
    func milestoneItems(_ ids: [String]) -> [Item] {
        let ws = app.workspace
        let current = Set(ids.map { ws.issues[$0]?.milestoneId ?? "" })
        let projects = Set(ids.compactMap { ws.issues[$0]?.projectId })
        let glyph = { (m: Milestone) in AnyView(MilestoneGlyph(fraction: Double(ws.milestonePercent(m.id)) / 100, size: 13).frame(width: 16)) }
        var items = [Item(id: "none", title: "No milestone", checked: current == [""],
                          icon: AnyView(Image(systemName: "diamond").font(.system(size: 13)).foregroundStyle(Color.cText2).frame(width: 16))) {
            ws.setMilestone(ids, nil); return true
        }]
        let source: [Project] = projects.count == 1 ? projects.compactMap { ws.projects[$0] } : ws.rankedProjects()
        for p in source {
            for m in ws.milestones(of: p.id) {
                let subtitle = projects.count == 1 ? "\(ws.milestonePercent(m.id))%" : "\(p.name) · \(ws.milestonePercent(m.id))%"
                items.append(Item(id: m.id, title: m.name, subtitle: subtitle, checked: current == [m.id], icon: glyph(m)) {
                    ws.setMilestone(ids, m.id); return true
                })
            }
        }
        return items
    }
}
