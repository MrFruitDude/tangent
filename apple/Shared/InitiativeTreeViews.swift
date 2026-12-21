import SwiftUI
import TangentKit

// Sub-initiatives and what rolls up through them (init-advanced): the nested overview (drag one
// initiative onto another to nest it, chevrons to fold, greyed context parents, descendant
// project counts and health), the initiative page's sub-initiatives and project tabs (with the
// direct-only toggle and the milestone filter), initiative labels, the initiative graph, the
// changes an update carries, the combined update feed, and team initiatives in the sidebar.
// The rules live in TangentKit/InitiativeTree.swift and server/src/initiative_tree.rs.

/// State of these views that is not synced.
@MainActor @Observable
final class InitiativeTreeUI {
    static let shared = InitiativeTreeUI()

    /// The open project tab on each initiative's page (nil: All projects).
    var tab: [String: String] = [:]
    var milestoneText = ""
    var milestoneScope: MilestoneScope = .next
    /// The overview narrowed to the initiatives one team leads (the team sidebar's entry).
    var teamFilter: String?
    /// The project the initiative graph focuses on (the others fade).
    var graphFocus: String?
    /// The week the pointer is over in the initiative graph.
    var graphHover: Date?
    /// Naming a new tab on an initiative.
    var namingTab = false
    var tabName = ""
    /// The tab being renamed, and its draft name (INIT-14).
    var renamingTab: String?
    var draftTabName = ""
    /// The tab whose filters are being edited, and the draft (saved with Save).
    var editingTab: String?
    var draftFilter = ProjectFilter()
    /// The tab being dragged in the tab row.
    var draggingTab: String?
    /// A row is being dragged over the overview's top-level area.
    var droppingOnTop = false
    var lastError: String?
    /// A section of the initiative page to scroll to (`init-sub`, `init-graph`, `init-projects`).
    var scrollTarget: String?
}

// MARK: Overview: the nested list

struct InitiativeTreeList: View {
    @Environment(AppModel.self) private var app
    let section: InitiativeSection

    var body: some View {
        let ws = app.workspace
        let team = InitiativeTreeUI.shared.teamFilter
        let rows = ws.initiativeTree(in: section, matching: team.map { t in { $0.leadTeamId == t } })
        let ui = InitiativeTreeUI.shared
        // The disclosure gutter only when some row can fold: with none, "Name" and the rows
        // start on the 20 pt page edge like every other list (round 4; round 3 kept an empty
        // 26 pt gutter, so the table started at x 290).
        let folds = rows.contains { $0.hasChildren || $0.depth > 0 }
        ScrollView {
            LazyVStack(spacing: 0) {
                if let team, let t = ws.teams[team] {
                    HStack(spacing: 8) {
                        Glyph(name: "users", size: 13).foregroundStyle(Color.cText3)
                        Text("Led by \(t.name)").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        Button("Show all") { InitiativeTreeUI.shared.teamFilter = nil }
                            .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cAccent)
                        Spacer()
                    }
                    .padding(.horizontal, PageRow<EmptyView>.contentLeading).frame(height: 32)
                }
                InitiativeListHeader(gutter: folds ? InitiativeTreeRowView.gutter : 0)
                if rows.isEmpty {
                    Text("No \(section.title.lowercased()) initiatives\(team == nil ? "" : " led by this team").")
                        .font(.inter(13)).foregroundStyle(Color.cText3).padding(.vertical, 20)
                }
                ForEach(rows) { InitiativeTreeRowView(row: $0, gutter: folds) }
                // The empty area under the rows is the top level: a row dropped here leaves the
                // parent it was dragged out from (INIT-21).
                Color.clear.frame(height: 160).contentShape(Rectangle())
                    .overlay(alignment: .top) {
                        if ui.droppingOnTop {
                            Text("Move to the top level").font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                                .frame(maxWidth: .infinity).frame(height: 36)
                                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cAccent, style: StrokeStyle(lineWidth: 1.5, dash: [4, 3])))
                                .padding(.horizontal, Tokens.panelInset).padding(.top, 8)
                        }
                    }
                    .dropDestination(for: String.self) { items, _ in app.dropInitiatives(items, onto: nil) } isTargeted: { ui.droppingOnTop = $0 }
                    .accessibilityIdentifier("initiative-top-level")
            }
        }
    }
}

extension AppModel {
    /// The overview's one drop handler (INIT-21): a row's drop destination (nest under that
    /// row, leaving the parent it was dragged from), the empty area under the rows (back to the
    /// top level), and the automation's `itree drop`, which hands it a transferred payload.
    @discardableResult
    func dropInitiatives(_ items: [String], onto target: String?) -> Bool {
        workspace.lastError = nil
        let changed = workspace.dropInitiatives(items, onto: target)
        if !changed, let target, let (child, _) = items.lazy.compactMap(InitiativeDrag.parse).first {
            InitiativeTreeUI.shared.lastError = workspace.nestingProblem(child, under: target)
        } else {
            InitiativeTreeUI.shared.lastError = nil
        }
        return changed
    }

    /// T on the initiatives overview: the tree on or off (every initiative as its own row).
    func toggleInitiativeTree() {
        var o = workspace.initiativeTreeOptions
        o.flat.toggle()
        workspace.setInitiativeTreeOptions(o)
    }
}

/// One line of the nested overview: indented under its parent, a chevron when it has
/// sub-initiatives, greyed when it is only there to place a match. Drop another initiative on it
/// to nest that one here.
struct InitiativeTreeRowView: View {
    @Environment(AppModel.self) private var app
    let row: InitiativeTreeRow
    /// Whether the list keeps a disclosure gutter (some row of it can fold).
    var gutter = true
    @State private var dropping = false

    var body: some View {
        let ws = app.workspace
        if let i = ws.initiatives[row.initiativeId] {
            let projects = ws.rolledUpProjects(i.id)
            HStack(spacing: 0) {
                InitiativeListRow(initiative: i, indent: CGFloat(row.depth) * 22, disclosure: gutter ? disclosure : nil, projectCount: projects.count,
                                  health: ws.healthRollup(i.id))
                    .opacity(row.context ? 0.45 : 1)
            }
            .overlay { if dropping { RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cAccent, lineWidth: 1.5).padding(2) } }
            // The payload names the parent this row sits under, so a drop moves it from there.
            .draggable(InitiativeDrag.payload(i.id, from: parentInRow))
            .dropDestination(for: String.self) { items, _ in app.dropInitiatives(items, onto: i.id) } isTargeted: { dropping = $0 }
            .contextMenu { InitiativeNestingMenuItems(initiative: i, parentInRow: parentInRow) }
        }
    }

    /// The parent this row sits under (its path's previous step).
    private var parentInRow: String? {
        let parts = row.id.split(separator: "/").map(String.init)
        return parts.count > 1 ? parts[parts.count - 2] : nil
    }

    /// The disclosure column and the gap after it, on every row of the nested overview.
    static let gutter: CGFloat = 16 + 10

    private var disclosure: AnyView {
        AnyView(Group {
            if row.hasChildren {
                Button { app.workspace.toggleCollapsed(row.initiativeId) } label: {
                    Glyph(name: row.expanded ? "chevron-down" : "chevron-right", size: 12).foregroundStyle(Color.cText3)
                        .frame(width: 16, height: 16).contentShape(Rectangle())
                }
                .buttonStyle(.plain).help(row.expanded ? "Collapse" : "Expand")
            } else {
                Color.clear.frame(width: 16, height: 16)
            }
        })
    }
}

/// Nesting commands for one initiative (its row's context menu, and the page's "…" menu).
struct InitiativeNestingMenuItems: View {
    @Environment(AppModel.self) private var app
    let initiative: Initiative
    var parentInRow: String? = nil

    var body: some View {
        let ws = app.workspace
        let i = initiative
        Menu("Add sub-initiative") {
            let options = ws.initiatives.values.filter { ws.nestingProblem($0.id, under: i.id) == nil }
                .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
            if options.isEmpty { Text("No initiative can go here") }
            ForEach(options) { o in Button(o.name) { ws.addParent(i.id, to: o.id) } }
            Divider()
            Button("New sub-initiative…") { InitiativeUI.shared.createParentId = i.id; InitiativeUI.shared.creating = true }
        }
        Menu("Add parent initiative") {
            let options = ws.parentOptions(for: i.id)
            if options.isEmpty { Text("No initiative can hold this one") }
            ForEach(options) { o in Button(o.name) { ws.addParent(o.id, to: i.id) } }
        }
        let parents = ws.parentIds(of: i.id)
        if !parents.isEmpty {
            Menu("Remove parent") {
                ForEach(parents, id: \.self) { p in Button(ws.initiatives[p]?.name ?? "Parent") { ws.removeParent(p, from: i.id) } }
            }
        }
        if let p = parentInRow, let name = ws.initiatives[p]?.name {
            Button("Remove from \(name)") { ws.removeParent(p, from: i.id) }
        }
    }
}

/// The overview's Projects cell: every project through the sub-initiatives too, and the active
/// ones' health as colored counts.
struct InitiativeRollupTally: View {
    let count: Int
    let health: [ProjectHealth?: Int]

    var body: some View {
        HStack(spacing: 6) {
            Glyph(name: "box", size: 13).foregroundStyle(Color.cText3)
            Text("\(count)").font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit()
            ForEach(ProjectHealth.allCases, id: \.self) { h in
                if let n = health[h], n > 0 {
                    HStack(spacing: 2) {
                        Circle().fill(h.color).frame(width: 6, height: 6)
                        Text("\(n)").font(.inter(11.5)).foregroundStyle(Color.cText3).monospacedDigit()
                    }
                    .help("\(n) \(h.title.lowercased())")
                }
            }
        }
    }
}

// MARK: Labels

/// The initiative's labels chip: groups as submenus, picking one of a single-choice group swaps it.
struct InitiativeLabelPicker: View {
    @Environment(AppModel.self) private var app
    let initiative: Initiative
    @State private var naming = false
    @State private var newName = ""

    var body: some View {
        let ws = app.workspace
        let mine = initiative.labelIds.compactMap { ws.initiativeLabels[$0] }
        Menu {
            ForEach(ws.initiativeLabelGroups) { g in
                Menu("\(g.name)\(g.exclusive ? "" : " (any)")") { ForEach(ws.initiativeLabels(inGroup: g.id)) { item($0) } }
            }
            ForEach(ws.initiativeLabels(inGroup: nil)) { item($0) }
            if !ws.initiativeLabels.isEmpty { Divider() }
            Button("New label…") { naming = true }
        } label: {
            Chip {
                if mine.isEmpty {
                    Glyph(name: "tag", size: 13); Text("Labels")
                } else {
                    ForEach(mine.prefix(2)) { l in
                        HStack(spacing: 5) {
                            Circle().fill(Color(hexString: l.color)).frame(width: 7, height: 7)
                            Text(l.parentId.flatMap { ws.initiativeLabels[$0]?.name }.map { "\($0): \(l.name)" } ?? l.name).lineLimit(1)
                        }
                    }
                    if mine.count > 2 { Text("+\(mine.count - 2)").foregroundStyle(Color.cText3) }
                }
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Labels")
        .alert("New initiative label", isPresented: $naming) {
            TextField("Name", text: $newName)
            Button("Create") {
                if let id = ws.createInitiativeLabel(name: newName, color: ProjectIconPicker.colors[ws.initiativeLabels.count % ProjectIconPicker.colors.count]) {
                    ws.toggleInitiativeLabel(initiative.id, id)
                }
                newName = ""
            }
            Button("Cancel", role: .cancel) { newName = "" }
        }
    }

    private func item(_ l: InitiativeLabel) -> some View {
        let on = initiative.labelIds.contains(l.id)
        return Button { app.workspace.toggleInitiativeLabel(initiative.id, l.id) } label: {
            if on { Label(l.name, systemImage: "checkmark") } else { Text(l.name) }
        }
    }
}

/// Small label dots after an initiative's name in lists.
struct InitiativeLabelDots: View {
    @Environment(AppModel.self) private var app
    let ids: [String]

    var body: some View {
        let ws = app.workspace
        HStack(spacing: 4) {
            ForEach(ids.compactMap { ws.initiativeLabels[$0] }.prefix(3)) { l in
                HStack(spacing: 4) {
                    Circle().fill(Color(hexString: l.color)).frame(width: 6, height: 6)
                    Text(l.name).font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(1)
                }
                .padding(.horizontal, 6).frame(height: 18)
                .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
            }
        }
    }
}

/// Settings: the workspace's initiative labels, groups with their labels and ungrouped ones.
struct InitiativeLabelsEditor: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let all = Array(ws.initiativeLabels.values)
        SettingsSection(title: "Initiative labels",
                        detail: "Labels for initiatives, across teams. Groups hold labels; a single-choice group allows one of them per initiative.") {
            ForEach(ws.initiativeLabelGroups) { g in
                InitiativeLabelRow(label: g)
                ForEach(ws.initiativeLabels(inGroup: g.id)) { InitiativeLabelRow(label: $0, indent: true) }
                Button { ws.createInitiativeLabel(name: unique("New label", all), color: g.color, groupId: g.id) } label: {
                    HStack(spacing: 6) { Glyph(name: "plus", size: 12); Text("Add label to \(g.name)").font(.inter(12.5)) }
                        .foregroundStyle(Color.cText3).padding(.leading, 40).frame(maxWidth: .infinity, minHeight: 32, alignment: .leading).contentShape(Rectangle())
                }.buttonStyle(.plain)
            }
            ForEach(ws.initiativeLabels(inGroup: nil)) { InitiativeLabelRow(label: $0) }
            HStack(spacing: 8) {
                BarButton(title: "New label", glyph: "plus") { ws.createInitiativeLabel(name: unique("New label", all), color: ProjectIconPicker.colors[all.count % 10]) }
                BarButton(title: "New group", glyph: "layers") { ws.createInitiativeLabelGroup(name: unique("New group", all)) }
                Spacer()
            }
            .padding(14)
        }
    }

    private func unique(_ base: String, _ all: [InitiativeLabel]) -> String {
        var n = base, k = 2
        while all.contains(where: { $0.name.caseInsensitiveCompare(n) == .orderedSame }) { n = "\(base) \(k)"; k += 1 }
        return n
    }
}

struct InitiativeLabelRow: View {
    @Environment(AppModel.self) private var app
    let label: InitiativeLabel
    var indent = false

    var body: some View {
        let ws = app.workspace
        HStack(spacing: 10) {
            Menu {
                ForEach(ProjectIconPicker.colors, id: \.self) { c in Button(c) { ws.updateInitiativeLabel(label.id, ["color": .string(c)]) } }
            } label: {
                if label.isGroup { Glyph(name: "layers", size: 14).foregroundStyle(Color(hexString: label.color)) }
                else { Circle().fill(Color(hexString: label.color)).frame(width: 9, height: 9).frame(width: 14) }
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().help("Color")
            CommitField(placeholder: "Name", value: label.name, width: indent ? 186 : 210) { ws.updateInitiativeLabel(label.id, ["name": .string($0)]) }
            if label.isGroup {
                Picker("Group type", selection: Binding(get: { label.exclusive }, set: { ws.updateInitiativeLabel(label.id, ["exclusive": .bool($0)]) })) {
                    Text("Single choice").tag(true)
                    Text("Multiple choice").tag(false)
                }
                .labelsHidden().pickerStyle(.menu).fixedSize()
            } else {
                let count = ws.initiatives.values.filter { $0.labelIds.contains(label.id) }.count
                Text(count == 1 ? "1 initiative" : "\(count) initiatives").font(.inter(12)).foregroundStyle(Color.cText3)
            }
            Spacer(minLength: 0)
            Button { ws.deleteInitiativeLabel(label.id) } label: { Glyph(name: "trash-2", size: 13).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain).help(label.isGroup ? "Delete group (its labels stay, ungrouped)" : "Delete label")
        }
        .padding(.leading, indent ? 40 : 14).padding(.trailing, 14).frame(minHeight: SettingsMetrics.rowMinHeight)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.leading, 14) }
    }
}

// MARK: Initiative page: sub-initiatives

struct SubInitiativesSection: View {
    @Environment(AppModel.self) private var app
    let initiative: Initiative

    var body: some View {
        let ws = app.workspace
        let i = initiative
        let kids = ws.childIds(of: i.id).compactMap { ws.initiatives[$0] }
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text("Sub-initiatives").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                Text("\(kids.count)").font(.inter(12.5)).foregroundStyle(Color.cText3)
                Spacer()
                Menu {
                    let options = ws.initiatives.values.filter { ws.nestingProblem($0.id, under: i.id) == nil }
                        .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
                    if options.isEmpty { Text("No initiative can go here") }
                    ForEach(options) { o in Button(o.name) { ws.addParent(i.id, to: o.id) } }
                    Divider()
                    Button("New sub-initiative…") { InitiativeUI.shared.createParentId = i.id; InitiativeUI.shared.creating = true }
                } label: {
                    Glyph(name: "plus", size: 14).foregroundStyle(Color.cText2).frame(width: 24, height: 24).contentShape(Rectangle())
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .help("Add sub-initiative")
            }
            .padding(.top, 26).padding(.bottom, 6)
            VStack(spacing: 0) {
                if kids.isEmpty {
                    Text("No sub-initiatives. Add one with +, or drag an initiative onto this one in the list.")
                        .font(.inter(13)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 12)
                }
                ForEach(kids) { k in
                    PageRow(height: Tokens.rowHeight, action: { app.go(.initiative(k.id)) }) {
                        HStack(spacing: 10) {
                            InitiativeStatusIcon(status: k.status, size: 14)
                            Text(k.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                            if let ident = k.identifier { Text(ident).font(.inter(12.5)).foregroundStyle(Color.cText3) }
                            let more = ws.descendantIds(of: k.id).count
                            if more > 0 { Text("+\(more) nested").font(.inter(12)).foregroundStyle(Color.cText3) }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        HStack(spacing: 6) {
                            HealthIcon(state: ProjectHealthState(initiative: k))
                            Text(ProjectHealthState(initiative: k).short).font(.inter(12.5)).foregroundStyle(Color.cText2)
                        }
                        .frame(width: 92, alignment: .leading)
                        InitiativeRollupTally(count: ws.rolledUpProjects(k.id).count, health: ws.healthRollup(k.id)).frame(width: 110, alignment: .leading)
                    }
                    .contextMenu {
                        Button("Open") { app.go(.initiative(k.id)) }
                        Button("Remove from \(i.name)", role: .destructive) { ws.removeParent(i.id, from: k.id) }
                    }
                }
            }
            .overlay(alignment: .top) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        }
    }
}

// MARK: Initiative page: projects with tabs, the direct-only toggle and the milestone filter

struct InitiativeProjectsSection: View {
    @Environment(AppModel.self) private var app
    let initiative: Initiative

    var body: some View {
        let ws = app.workspace
        let i = initiative
        let ui = InitiativeTreeUI.shared
        @Bindable var bui = ui
        let opts = ws.initiativeTreeOptions
        let tabs = ws.initiativeTabs(i.id)
        let tab = ui.tab[i.id].flatMap { id in tabs.contains { $0.id == id } ? id : nil }
        let list = app.initiativeProjectsShown(i.id, tab: tab)
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text("Projects").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                InitiativeRollupTally(count: ws.rolledUpProjects(i.id, directOnly: opts.directProjectsOnly).count, health: ws.healthRollup(i.id))
                Spacer()
                Menu {
                    Toggle("Show only direct projects", isOn: Binding(get: { opts.directProjectsOnly }, set: { v in
                        var o = ws.initiativeTreeOptions; o.directProjectsOnly = v; ws.setInitiativeTreeOptions(o)
                    }))
                } label: {
                    HStack(spacing: 5) { Glyph(name: "sliders-horizontal", size: 13); Text("Display").font(.inter(12.5, .medium)) }
                        .foregroundStyle(Color.cText2).padding(.horizontal, 8).frame(height: 26).contentShape(Rectangle())
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                Menu {
                    let candidates = ws.projectCandidates(forInitiative: i.id)
                    if candidates.isEmpty { Text("Every project is already here") }
                    ForEach(candidates) { p in Button(p.name) { ws.addProject(p.id, toInitiative: i.id) } }
                } label: {
                    HStack(spacing: 5) { Glyph(name: "plus", size: 13); Text("Add project").font(.inter(12.5, .medium)) }
                        .foregroundStyle(Color.cText2).padding(.horizontal, 8).frame(height: 26).contentShape(Rectangle())
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            .padding(.top, 26).padding(.bottom, 8)
            // Tabs: All projects and the initiative's saved views; drag a tab to reorder (INIT-14).
            HStack(spacing: 5) {
                InitiativePill(label: "All projects", on: tab == nil) { ui.tab[i.id] = nil; ui.editingTab = nil }
                ForEach(tabs) { v in
                    InitiativePill(label: v.name, on: tab == v.id) { ui.tab[i.id] = v.id; if ui.editingTab != v.id { ui.editingTab = nil } }
                        .contextMenu { InitiativeTabMenu(initiativeId: i.id, view: v) }
                        .onDrag { ui.draggingTab = v.id; return NSItemProvider(object: v.id as NSString) }
                        .onDrop(of: [.text], isTargeted: nil) { _ in
                            if let d = ui.draggingTab, d != v.id, ws.views[d]?.initiativeId == i.id { ws.moveTab(d, before: v.id) }
                            ui.draggingTab = nil
                            return true
                        }
                        .accessibilityIdentifier("initiative-tab-\(v.name)")
                }
                Menu {
                    InitiativeTabPresetItems(initiativeId: i.id)
                } label: {
                    Glyph(name: "plus", size: 13).foregroundStyle(Color.cText3).frame(width: 26, height: 26).contentShape(Rectangle())
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .help("Save a filtered view as a tab")
                Spacer(minLength: 12)
                // Milestone filter: the text of each project's next or completed milestones.
                Picker("Milestones", selection: $bui.milestoneScope) {
                    ForEach(MilestoneScope.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .labelsHidden().pickerStyle(.menu).fixedSize()
                TextField("Filter by milestone", text: $bui.milestoneText)
                    .textFieldStyle(.plain).font(.inter(12.5)).frame(width: 150)
                    .padding(.horizontal, 8).frame(height: 26)
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            .padding(.bottom, 8)
            .alert("Rename tab", isPresented: Binding(get: { ui.renamingTab != nil }, set: { if !$0 { ui.renamingTab = nil } })) {
                TextField("Name", text: $bui.draftTabName)
                Button("Rename") { if let id = ui.renamingTab { ws.renameInitiativeTab(id, ui.draftTabName) }; ui.renamingTab = nil }
                Button("Cancel", role: .cancel) { ui.renamingTab = nil }
            }
            // The open tab's filters: read-only chips, or the editor (the Projects page's filter menu).
            if let tab, let v = ws.views[tab] {
                InitiativeTabFilterBar(view: v)
            }
            VStack(spacing: 0) {
                if list.isEmpty {
                    Text(ws.rolledUpProjects(i.id).isEmpty ? "No projects yet. Add the projects that move this goal forward." : "No projects match.")
                        .font(.inter(13)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 12)
                }
                ForEach(list) { p in
                    InitiativeProjectRow(project: p, initiativeId: i.id, via: ws.isInherited(p.id, in: i.id) ? via(p.id) : nil,
                                         milestone: milestoneNote(p.id))
                }
            }
            .overlay(alignment: .top) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        }
    }

    /// The sub-initiative a project comes through.
    private func via(_ projectId: String) -> String? {
        let ws = app.workspace
        return ws.descendantIds(of: initiative.id).first { d in ws.projects(inInitiative: d).contains { $0.id == projectId } }
            .flatMap { ws.initiatives[$0]?.name }
    }

    private func milestoneNote(_ projectId: String) -> String? {
        let ws = app.workspace
        let ui = InitiativeTreeUI.shared
        guard !ui.milestoneText.isEmpty else { return ws.nextMilestone(of: projectId).map { "Next: \($0.name)" } }
        if ui.milestoneScope == .next { return ws.nextMilestone(of: projectId).map { "Next: \($0.name)" } }
        let done = ws.completedMilestones(of: projectId).map(\.name)
        return done.isEmpty ? nil : "Done: " + done.joined(separator: ", ")
    }
}

/// A tab's menu: rename, edit its filters, move it, delete it (INIT-14). Tabs are shared; the
/// server keeps them on their initiative (server/src/project_views.rs, project_page.rs).
struct InitiativeTabMenu: View {
    @Environment(AppModel.self) private var app
    let initiativeId: String
    let view: SavedView

    var body: some View {
        let ws = app.workspace
        let ui = InitiativeTreeUI.shared
        Button("Rename…") { ui.draftTabName = view.name; ui.renamingTab = view.id }
        Button("Edit filters") { app.editInitiativeTabFilters(initiativeId, view.id) }
        Divider()
        Button("Move left") { ws.moveInitiativeTab(view.id, by: -1) }.disabled(!ws.canMoveInitiativeTab(view.id, by: -1))
        Button("Move right") { ws.moveInitiativeTab(view.id, by: 1) }.disabled(!ws.canMoveInitiativeTab(view.id, by: 1))
        Divider()
        Button("Delete tab", role: .destructive) { app.deleteInitiativeTab(initiativeId, view.id) }
    }
}

/// Under the tabs: the open tab's conditions, or, while editing, the filter menu, removable
/// chips, Save and Cancel.
struct InitiativeTabFilterBar: View {
    @Environment(AppModel.self) private var app
    let view: SavedView

    var body: some View {
        let ui = InitiativeTreeUI.shared
        @Bindable var bui = ui
        let saved = ViewJSON.decode(ProjectFilter.self, view.filtersJSON) ?? ProjectFilter()
        if ui.editingTab == view.id {
            HStack(spacing: 8) {
                ProjectFilterMenu(target: $bui.draftFilter)
                ProjectFilterSummary(filter: ui.draftFilter, editable: true, target: $bui.draftFilter, bare: true)
                Button("Cancel") { ui.editingTab = nil }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
                Button("Save") { app.saveInitiativeTabFilters(view.id) }
                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                    .disabled(ui.draftFilter == saved)
            }
            .accessibilityIdentifier("initiative-tab-filter-editor")
        } else if !saved.isEmpty {
            ProjectFilterSummary(filter: saved, bare: true).padding(.bottom, 6)
        }
    }
}

extension AppModel {
    /// The projects an initiative page lists under its open tab; while that tab's filters are
    /// edited, the draft's matches (a live preview).
    func initiativeProjectsShown(_ initiativeId: String, tab: String?) -> [Project] {
        let ui = InitiativeTreeUI.shared
        let opts = workspace.initiativeTreeOptions
        let editing = tab != nil && ui.editingTab == tab
        let shown = workspace.initiativeProjectList(initiativeId, tab: editing ? nil : tab, directOnly: opts.directProjectsOnly,
                                                    milestoneText: ui.milestoneText, milestoneScope: ui.milestoneScope)
        return editing ? workspace.projects(shown, matching: ui.draftFilter) : shown
    }

    func editInitiativeTabFilters(_ initiativeId: String, _ viewId: String) {
        let ui = InitiativeTreeUI.shared
        ui.tab[initiativeId] = viewId
        ui.draftFilter = workspace.views[viewId].flatMap { ViewJSON.decode(ProjectFilter.self, $0.filtersJSON) } ?? ProjectFilter()
        ui.editingTab = viewId
    }

    func saveInitiativeTabFilters(_ viewId: String) {
        let ui = InitiativeTreeUI.shared
        workspace.setInitiativeTabFilter(viewId, ui.draftFilter)
        ui.editingTab = nil
    }

    func deleteInitiativeTab(_ initiativeId: String, _ viewId: String) {
        let ui = InitiativeTreeUI.shared
        if ui.tab[initiativeId] == viewId { ui.tab[initiativeId] = nil }
        if ui.editingTab == viewId { ui.editingTab = nil }
        workspace.deleteView(viewId)
    }
}

/// "Save a tab": common filters for the projects of this initiative.
struct InitiativeTabPresetItems: View {
    @Environment(AppModel.self) private var app
    let initiativeId: String

    var body: some View {
        let ws = app.workspace
        Button("In progress") { save("In progress", [ProjectCondition(.projectStatus, .in, ["started"])]) }
        Button("At risk or off track") { save("At risk", [ProjectCondition(.health, .in, ["at_risk", "off_track"])]) }
        Button("Planned") { save("Planned", [ProjectCondition(.projectStatus, .in, ["planned", "backlog"])]) }
        if let me = ws.meId { Button("Led by me") { save("Led by me", [ProjectCondition(.lead, .in, [me])]) } }
        Menu("By team") {
            ForEach(ws.sortedTeams) { t in Button(t.name) { save(t.name, [ProjectCondition(.team, .in, [t.id])]) } }
        }
    }

    private func save(_ name: String, _ conditions: [ProjectCondition]) {
        let id = app.workspace.createInitiativeTab(initiativeId, name: name, filter: ProjectFilter(conditions: conditions))
        InitiativeTreeUI.shared.tab[initiativeId] = id
    }
}

// MARK: The initiative graph

/// Each project's share of completed work over time, one line per project. Hover reads a week;
/// a click on a project in the legend focuses its line.
struct InitiativeGraphView: View {
    @Environment(AppModel.self) private var app
    let initiative: Initiative
    @State private var curves: [InitiativeCurve] = []
    @State private var loaded = false

    var body: some View {
        let ws = app.workspace
        let ui = InitiativeTreeUI.shared
        let projects = ws.rolledUpProjects(initiative.id)
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Progress").font(.inter(14, .semibold)).foregroundStyle(Color.cText)
                Text("Completed issues per project, by week").font(.inter(12)).foregroundStyle(Color.cText3)
                Spacer()
            }
            if curves.isEmpty {
                Text(loaded ? "No project work to chart yet." : "Loading…").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(height: 40)
            } else {
                chart(projects)
                    .frame(height: 170)
                legend(projects)
            }
        }
        .padding(14)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
        .task(id: "\(initiative.id)|\(projects.map(\.id).joined(separator: ","))") { await load(projects) }
    }

    private func load(_ projects: [Project]) async {
        var events: [String: [ProgressEvent]] = [:]
        for p in projects {
            if let e = try? await app.sync.projectProgress(p.id) { events[p.id] = e }
            else { events[p.id] = ProjectGraph.events(fromIssues: app.workspace.issues(inProject: p.id)) }
        }
        var cal = Calendar(identifier: .iso8601)
        cal.timeZone = .current
        curves = InitiativeGraph.curves(events, now: Date(), calendar: cal)
        loaded = true
    }

    private func color(_ pid: String) -> Color { Color(hexString: app.workspace.projects[pid]?.color ?? "#8A8F98") }

    @ViewBuilder private func chart(_ projects: [Project]) -> some View {
        let ui = InitiativeTreeUI.shared
        let weeks = curves.first?.points.map(\.week) ?? []
        GeometryReader { geo in
            let w = geo.size.width, h = geo.size.height
            let x = { (k: Int) -> CGFloat in weeks.count > 1 ? CGFloat(k) / CGFloat(weeks.count - 1) * w : w / 2 }
            // 100% sits 15 pt below the top, so its label fits above the line inside the chart
            // instead of riding up against the title row.
            let y = { (v: Double) -> CGFloat in h - CGFloat(v) * (h - 18) - 3 }
            ZStack(alignment: .topLeading) {
                ForEach([0.0, 0.5, 1.0], id: \.self) { g in
                    Path { p in p.move(to: CGPoint(x: 0, y: y(g))); p.addLine(to: CGPoint(x: w, y: y(g))) }
                        .stroke(Color.cSeparator, lineWidth: 1)
                    Text("\(Int(g * 100))%").font(.inter(10)).foregroundStyle(Color.cText3).position(x: 14, y: y(g) - 7)
                }
                ForEach(curves) { c in
                    let faded = ui.graphFocus != nil && ui.graphFocus != c.projectId
                    Path { p in
                        for (k, pt) in c.points.enumerated() {
                            let point = CGPoint(x: x(k), y: y(pt.completed))
                            if k == 0 { p.move(to: point) } else { p.addLine(to: point) }
                        }
                    }
                    .stroke(color(c.projectId).opacity(faded ? 0.18 : 1), style: StrokeStyle(lineWidth: ui.graphFocus == c.projectId ? 2.5 : 1.6, lineJoin: .round))
                }
                if let hover = ui.graphHover, let k = weeks.lastIndex(where: { $0 <= hover }) {
                    Path { p in p.move(to: CGPoint(x: x(k), y: 0)); p.addLine(to: CGPoint(x: x(k), y: h)) }
                        .stroke(Color.cText3.opacity(0.5), style: StrokeStyle(lineWidth: 1, dash: [3, 3]))
                    hoverCard(weeks[k]).position(x: min(max(x(k) + 90, 90), w - 90), y: 46)
                }
            }
            .contentShape(Rectangle())
            .onContinuousHover { phase in
                switch phase {
                case .active(let loc):
                    guard weeks.count > 0 else { return }
                    let k = weeks.count > 1 ? Int((loc.x / w * CGFloat(weeks.count - 1)).rounded()) : 0
                    ui.graphHover = weeks[min(max(k, 0), weeks.count - 1)]
                case .ended: ui.graphHover = nil
                }
            }
        }
    }

    private func hoverCard(_ week: Date) -> some View {
        let ws = app.workspace
        let values = InitiativeGraph.values(curves, at: week)
        return VStack(alignment: .leading, spacing: 4) {
            Text("Week of \(week.formatted(.dateTime.month(.abbreviated).day()))").font(.inter(11.5, .semibold)).foregroundStyle(Color.cText2)
            ForEach(values.prefix(6), id: \.projectId) { v in
                HStack(spacing: 6) {
                    Circle().fill(color(v.projectId)).frame(width: 6, height: 6)
                    Text(ws.projects[v.projectId]?.name ?? "Project").font(.inter(11.5)).foregroundStyle(Color.cText2).lineLimit(1)
                    Spacer(minLength: 8)
                    Text("\(Int((v.completed * 100).rounded()))%").font(.inter(11.5)).foregroundStyle(Color.cText3).monospacedDigit()
                }
            }
        }
        .padding(8).frame(width: 180)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func legend(_ projects: [Project]) -> some View {
        let ui = InitiativeTreeUI.shared
        return FlowLayout(spacing: 10) {
            ForEach(projects) { p in
                Button { ui.graphFocus = ui.graphFocus == p.id ? nil : p.id } label: {
                    HStack(spacing: 5) {
                        Circle().fill(color(p.id)).frame(width: 7, height: 7)
                        Text(p.name).font(.inter(12)).foregroundStyle(ui.graphFocus == nil || ui.graphFocus == p.id ? Color.cText2 : Color.cText3)
                        if let last = curves.first(where: { $0.projectId == p.id })?.points.last {
                            Text("\(Int((last.completed * 100).rounded()))%").font(.inter(12)).foregroundStyle(Color.cText3).monospacedDigit()
                        }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(ui.graphFocus == p.id ? "Show every project" : "Focus on \(p.name)")
            }
        }
    }
}

// MARK: Updates: changes they carry, and the combined feed

/// The changes an update carries (owner, target date, status since the previous update).
struct InitiativeChangeLines: View {
    @Environment(AppModel.self) private var app
    let changes: [InitiativeChange]
    var title: String? = nil

    var body: some View {
        if !changes.isEmpty {
            VStack(alignment: .leading, spacing: 5) {
                if let title { Text(title).font(.inter(12, .medium)).foregroundStyle(Color.cText3) }
                ForEach(changes, id: \.self) { c in
                    HStack(spacing: 7) {
                        Glyph(name: c.field == "status" ? "circle-dot" : c.field == "owner_id" ? "user-round" : "calendar", size: 12)
                            .foregroundStyle(Color.cText3)
                        Text(app.workspace.describe(c)).font(.inter(12.5)).foregroundStyle(Color.cText2)
                    }
                }
            }
            .padding(10).frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.cWindow.opacity(0.6), in: RoundedRectangle(cornerRadius: 7))
        }
    }
}

/// The Updates tab's display option: also list sub-initiatives' and projects' updates.
struct InitiativeFeedDisplayMenu: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let on = ws.initiativeTreeOptions.includeSubUpdates
        Menu {
            Toggle("Include sub-initiative and project updates", isOn: Binding(get: { on }, set: { v in
                var o = ws.initiativeTreeOptions; o.includeSubUpdates = v; ws.setInitiativeTreeOptions(o)
            }))
        } label: {
            HStack(spacing: 5) { Glyph(name: "sliders-horizontal", size: 13); Text("Display").font(.inter(12.5, .medium)) }
                .foregroundStyle(Color.cText2).padding(.horizontal, 8).frame(height: 26).contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Display options")
    }
}

/// A report from a sub-initiative or a project, in the combined feed: where it comes from, then
/// the card itself.
struct InitiativeFeedSourceLabel: View {
    @Environment(AppModel.self) private var app
    let update: InitiativeFeedUpdate

    var body: some View {
        let ws = app.workspace
        HStack(spacing: 6) {
            switch update {
            case .initiative(let u):
                Glyph(name: "target", size: 12).foregroundStyle(Color.cText3)
                Text(ws.initiatives[u.initiativeId]?.name ?? "Sub-initiative").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                Button("Open") { app.go(.initiative(u.initiativeId)) }.buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cAccent)
            case .project(let u):
                if let p = ws.projects[u.projectId] { ProjectIcon(project: p, size: 12) }
                Text(ws.projects[u.projectId]?.name ?? "Project").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                Button("Open") { app.go(.project(u.projectId)) }.buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cAccent)
            }
            Spacer()
        }
        .padding(.leading, 4).padding(.bottom, 6)
    }
}


// MARK: Commands

extension CommandPalette {
    /// On an initiative's page: add or remove a parent, add a sub-initiative (INIT-21).
    static func initiativeTreeCommands(_ app: AppModel) -> [Item] {
        guard case .initiative(let id) = app.destination, let i = app.workspace.initiatives[id] else { return [] }
        let ws = app.workspace
        func icon(_ system: String) -> AnyView { CommandPalette.icon(system) }
        var items: [Item] = []
        for p in ws.parentOptions(for: id) {
            items.append(Item(id: "init-parent-\(p.id)", title: "Add parent initiative: \(p.name)", subtitle: i.name, icon: icon("arrow.up.right")) {
                ws.addParent(p.id, to: id); return true
            })
        }
        for p in ws.parentIds(of: id).compactMap({ ws.initiatives[$0] }) {
            items.append(Item(id: "init-unparent-\(p.id)", title: "Remove parent initiative: \(p.name)", subtitle: i.name, icon: icon("arrow.uturn.left")) {
                ws.removeParent(p.id, from: id); return true
            })
        }
        for c in ws.initiatives.values where ws.nestingProblem(c.id, under: id) == nil {
            items.append(Item(id: "init-child-\(c.id)", title: "Add sub-initiative: \(c.name)", subtitle: i.name, icon: icon("arrow.down.right")) {
                ws.addParent(id, to: c.id); return true
            })
        }
        return items
    }
}
