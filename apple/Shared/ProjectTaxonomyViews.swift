import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#endif

// Project statuses (PROJ-23, PROJ-24), project label groups and team labels (PROJ-26..28),
// project dependencies on the overview, the sidebar and the timeline (PROJ-29..32) and
// milestones on the timeline (PROJ-45). The rules live in TangentKit (ProjectTaxonomy.swift)
// and on the server (server/src/project_taxonomy.rs).

let dependencyRed = "#EB5757"

// MARK: Status picker

/// The project's status from its set (the workspace's or its lead team's), grouped by type.
struct ProjectStatusPicker: View {
    @Environment(AppModel.self) private var app
    let project: Project

    var body: some View {
        let ws = app.workspace
        let set = ws.projectStatusSet(for: project)
        let current = ws.statusDef(of: project)
        Menu {
            ForEach(ProjectStatus.allCases, id: \.self) { type in
                let defs = set.filter { $0.type == type }
                if !defs.isEmpty {
                    Section(type.title) {
                        ForEach(defs) { d in
                            Button { ws.setProjectStatus(project.id, statusId: d.id) } label: {
                                if d.id == current?.id { Label(d.name, systemImage: "checkmark") } else { Text(d.name) }
                            }
                        }
                    }
                }
            }
        } label: {
            Chip { ProjectStatusIcon(status: project.status, size: 13, color: current?.color); Text(current?.name ?? project.status.title) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .accessibilityLabel("Status: \(current?.name ?? project.status.title)")
    }
}

/// The status as text with its icon (list rows, peeks).
struct ProjectStatusLabel: View {
    @Environment(AppModel.self) private var app
    let project: Project
    var body: some View {
        let def = app.workspace.statusDef(of: project)
        HStack(spacing: 6) {
            ProjectStatusIcon(status: project.status, size: 13, color: def?.color)
            Text(def?.name ?? project.status.title).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
        }
    }
}

/// The context-menu "Status" submenu for one or several projects: each project's own set when
/// they share one, else the six types.
struct ProjectStatusMenuItems: View {
    @Environment(AppModel.self) private var app
    let ids: [String]
    var body: some View {
        let ws = app.workspace
        let owners = Set(ids.compactMap { ws.projects[$0] }.map { ws.statusSetOwner(for: $0) ?? "" })
        if owners.count == 1, let first = ids.first.flatMap({ ws.projects[$0] }) {
            ForEach(ws.projectStatusSet(for: first)) { d in Button(d.name) { for id in ids { ws.setProjectStatus(id, statusId: d.id) } } }
        } else {
            ForEach(ProjectStatus.allCases, id: \.self) { s in Button(s.title) { for id in ids { ws.updateProject(id, ["status": .string(s.rawValue)]) } } }
        }
    }
}

// MARK: Settings › Projects

/// Settings › Projects: the workspace's project statuses and project labels.
struct ProjectSettingsPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text("Projects").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
            Text("Statuses and labels for projects across the workspace. Teams can keep their own in their settings.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.bottom, 22)
            if let e = app.workspace.lastError {
                Text(e).font(.inter(12.5)).foregroundStyle(Color(hexString: dependencyRed)).padding(.bottom, 12)
            }
            ProjectStatusesEditor(team: nil)
            ProjectLabelsEditor(team: nil).id("project-labels")
            InitiativeLabelsEditor().id("initiative-labels")  // INIT-07 (InitiativeTreeViews.swift)
        }
    }
}

/// A team's project settings: its own statuses (switch) and its project labels.
struct TeamProjectSettingsSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        if let team = ws.teams[teamId] {
            // A sub-team without its own set uses its nearest parent's (PROJ-24).
            let inherited = ws.inheritedProjectStatusOwner(team: teamId).flatMap { ws.teams[$0]?.name }.map { "\($0)'s" } ?? "the workspace's"
            SettingsSection(title: "Projects", detail: "Projects led by this team use its statuses. Its project labels can be used on any project that includes the team.") {
                SettingsRow(label: "Own project statuses", detail: team.projectStatusesCustom
                    ? "This team edits and orders its own set, and its sub-teams without their own use it. Switching off moves its projects back to \(inherited) statuses."
                    : "Off: this team uses \(inherited) statuses. Switching on starts from a copy of them.", last: true) {
                    Toggle("Own project statuses", isOn: Binding(get: { team.projectStatusesCustom }, set: { ws.setTeamProjectStatusesCustom(teamId, $0) }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                }
            }
            .id("projects")
            if team.projectStatusesCustom { ProjectStatusesEditor(team: teamId).id("project-statuses") }
            ProjectLabelsEditor(team: teamId).id("project-labels")
        }
    }
}

/// One status set: the six types, each with its statuses in order, editable in place.
struct ProjectStatusesEditor: View {
    @Environment(AppModel.self) private var app
    let team: String?

    var body: some View {
        let ws = app.workspace
        let set = ws.projectStatusSet(team: team)
        SettingsSection(title: team == nil ? "Project statuses" : "\(ws.teams[team!]?.name ?? "Team") project statuses",
                        detail: "Rename, describe, recolor and reorder statuses, or add more of a type. Each type keeps at least one status.") {
            ForEach(Array(ProjectStatus.allCases.enumerated()), id: \.element) { i, type in
                let defs = set.filter { $0.type == type }
                HStack(spacing: 8) {
                    Text(type.title).font(.inter(12, .semibold)).foregroundStyle(Color.cText3)
                    Spacer()
                    Button {
                        ws.createProjectStatus(team: team, name: uniqueName(type, set), type: type, color: defs.last?.color ?? type.color)
                    } label: { Glyph(name: "plus", size: 13).foregroundStyle(Color.cText3) }
                        .buttonStyle(.plain).help("Add a \(type.title) status").accessibilityLabel("Add a \(type.title) status")
                }
                .padding(.horizontal, 14).frame(height: 30)
                .background(Color.cGroupHeader.opacity(0.6))
                .clipShape(UnevenRoundedRectangle(topLeadingRadius: i == 0 ? 9 : 0, topTrailingRadius: i == 0 ? 9 : 0))
                ForEach(Array(defs.enumerated()), id: \.element.id) { j, d in
                    ProjectStatusRow(def: d, first: j == 0, last: j == defs.count - 1, peers: defs)
                }
            }
        }
    }

    private func uniqueName(_ type: ProjectStatus, _ set: [ProjectStatusDef]) -> String {
        var n = "New \(type.title.lowercased()) status"
        var k = 2
        while set.contains(where: { $0.name.caseInsensitiveCompare(n) == .orderedSame }) { n = "New \(type.title.lowercased()) status \(k)"; k += 1 }
        return n
    }
}

struct ProjectStatusRow: View {
    @Environment(AppModel.self) private var app
    let def: ProjectStatusDef
    let first: Bool
    let last: Bool
    let peers: [ProjectStatusDef]

    var body: some View {
        let ws = app.workspace
        HStack(spacing: 10) {
            Menu {
                ForEach(ProjectIconPicker.colors, id: \.self) { c in
                    Button { ws.updateProjectStatus(def.id, ["color": .string(c)]) } label: { Text(c) }
                }
            } label: { ProjectStatusIcon(status: def.type, size: 15, color: def.color) }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().help("Color")
            CommitField(placeholder: "Name", value: def.name, width: 170) { ws.updateProjectStatus(def.id, ["name": .string($0)]) }
            CommitField(placeholder: "Description", value: def.description ?? "", width: 230) { ws.updateProjectStatus(def.id, ["description": .string($0)]) }
            Spacer(minLength: 0)
            Button { if let i = peers.firstIndex(where: { $0.id == def.id }), i > 0 { ws.moveProjectStatus(def.id, before: peers[i - 1].id) } } label: {
                Image(systemName: "chevron.up").font(.system(size: 10, weight: .semibold)).foregroundStyle(first ? Color.cText3.opacity(0.4) : Color.cText3)
            }.buttonStyle(.plain).disabled(first).help("Move up")
            Button { if let i = peers.firstIndex(where: { $0.id == def.id }), i + 1 < peers.count { ws.moveProjectStatus(def.id, before: i + 2 < peers.count ? peers[i + 2].id : nil) } } label: {
                Image(systemName: "chevron.down").font(.system(size: 10, weight: .semibold)).foregroundStyle(last ? Color.cText3.opacity(0.4) : Color.cText3)
            }.buttonStyle(.plain).disabled(last).help("Move down")
            Button { ws.deleteProjectStatus(def.id) } label: { Glyph(name: "trash-2", size: 13).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain).disabled(!ws.canDeleteProjectStatus(def.id))
                .help(ws.canDeleteProjectStatus(def.id) ? "Delete status (its projects move to another \(def.type.title) status)" : "Each type keeps at least one status")
        }
        .padding(.horizontal, 14).frame(minHeight: SettingsMetrics.rowMinHeight)
        .overlay(alignment: .bottom) { SettingsDivider() }
    }
}

/// Project labels of one scope (the workspace's, or a team's): groups with their labels, and
/// ungrouped labels. A group is single- or multiple-choice.
struct ProjectLabelsEditor: View {
    @Environment(AppModel.self) private var app
    let team: String?

    var body: some View {
        let ws = app.workspace
        let scope = ws.projectLabels.values.filter { $0.teamId == team }
        let groups = scope.filter(\.isGroup).sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        let loose = scope.filter { !$0.isGroup && $0.parentId == nil }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        SettingsSection(title: team == nil ? "Project labels" : "\(ws.teams[team!]?.name ?? "Team") project labels",
                        detail: team == nil ? "Labels for any project. Groups hold labels; a single-choice group allows one of them per project."
                                            : "Labels for projects that include this team. Projects show same-named labels of their teams as one.") {
            ForEach(groups) { g in
                ProjectLabelRow(label: g)
                ForEach(ws.projectLabels(inGroup: g.id)) { ProjectLabelRow(label: $0, indent: true) }
                Button { ws.createProjectLabel(name: unique("New label", scope), color: g.color, teamId: team, parentId: g.id) } label: {
                    HStack(spacing: 6) { Glyph(name: "plus", size: 12); Text("Add label to \(g.name)").font(.inter(12.5)) }
                        .foregroundStyle(Color.cText3).padding(.leading, 40).frame(maxWidth: .infinity, minHeight: 32, alignment: .leading).contentShape(Rectangle())
                }.buttonStyle(.plain)
            }
            ForEach(loose) { ProjectLabelRow(label: $0) }
            HStack(spacing: 8) {
                BarButton(title: "New label", glyph: "plus") { ws.createProjectLabel(name: unique("New label", scope), color: ProjectIconPicker.colors[scope.count % 10], teamId: team) }
                BarButton(title: "New group", glyph: "layers") { ws.createProjectLabel(name: unique("New group", scope), color: "#8A8F98", teamId: team, isGroup: true) }
                Spacer()
            }
            .padding(14)
        }
    }

    private func unique(_ base: String, _ scope: [ProjectLabel]) -> String {
        var n = base, k = 2
        while scope.contains(where: { $0.name.caseInsensitiveCompare(n) == .orderedSame }) { n = "\(base) \(k)"; k += 1 }
        return n
    }
}

struct ProjectLabelRow: View {
    @Environment(AppModel.self) private var app
    let label: ProjectLabel
    var indent = false

    var body: some View {
        let ws = app.workspace
        HStack(spacing: 10) {
            Menu {
                ForEach(ProjectIconPicker.colors, id: \.self) { c in Button(c) { ws.updateProjectLabel(label.id, ["color": .string(c)]) } }
            } label: {
                if label.isGroup { Glyph(name: "layers", size: 14).foregroundStyle(Color(hexString: label.color)) }
                else { Circle().fill(Color(hexString: label.color)).frame(width: 9, height: 9).frame(width: 14) }
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().help("Color")
            CommitField(placeholder: "Name", value: label.name, width: indent ? 186 : 210) { ws.updateProjectLabel(label.id, ["name": .string($0)]) }
            if label.isGroup {
                Picker("Group type", selection: Binding(get: { label.exclusive }, set: { ws.updateProjectLabel(label.id, ["exclusive": .bool($0)]) })) {
                    Text("Single choice").tag(true)
                    Text("Multiple choice").tag(false)
                }
                .labelsHidden().pickerStyle(.menu).fixedSize()
            } else {
                let count = ws.projects.values.filter { $0.labelIds.contains(label.id) && $0.isLive }.count
                Text(count == 1 ? "1 project" : "\(count) projects").font(.inter(12)).foregroundStyle(Color.cText3)
            }
            Spacer(minLength: 0)
            Button { ws.deleteProjectLabel(label.id) } label: { Glyph(name: "trash-2", size: 13).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain).help(label.isGroup ? "Delete group (its labels stay, ungrouped)" : "Delete label")
        }
        .padding(.leading, indent ? 40 : 14).padding(.trailing, 14).frame(minHeight: SettingsMetrics.rowMinHeight)
        .overlay(alignment: .bottom) { SettingsDivider() }
    }
}

// MARK: Project labels picker

/// The project's labels: workspace and its teams' labels (same names merged), groups as
/// submenus; a single-choice group swaps its label.
struct ProjectLabelPicker: View {
    @Environment(AppModel.self) private var app
    let project: Project
    @State private var naming = false
    @State private var newName = ""

    var body: some View {
        let ws = app.workspace
        let merged = ws.mergedProjectLabels(ws.availableProjectLabels(for: project))
        let loose = merged.filter { $0.groupId == nil }
        let mine = ws.mergedProjectLabels(project.labelIds.compactMap { ws.projectLabels[$0] })
        Menu {
            ForEach(ws.projectLabelGroups.filter { g in merged.contains { $0.groupId == g.id } }) { g in
                Menu("\(g.name)\(g.exclusive ? "" : " (any)")") {
                    ForEach(merged.filter { $0.groupId == g.id }) { m in item(m) }
                }
            }
            ForEach(loose) { m in item(m) }
            if !merged.isEmpty { Divider() }
            Button("New label…") { naming = true }
        } label: {
            Chip {
                if mine.isEmpty {
                    Glyph(name: "tag", size: 13); Text("Labels")
                } else {
                    // Two labels, then a count, so a long list never widens the sidebar.
                    ForEach(mine.prefix(2)) { l in
                        HStack(spacing: 5) {
                            Circle().fill(Color(hexString: l.color)).frame(width: 7, height: 7)
                            Text(l.groupId.flatMap { ws.projectLabels[$0]?.name }.map { "\($0): \(l.name)" } ?? l.name).lineLimit(1)
                        }
                    }
                    if mine.count > 2 { Text("+\(mine.count - 2)").foregroundStyle(Color.cText3) }
                }
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .alert("New project label", isPresented: $naming) {
            TextField("Name", text: $newName)
            Button("Create") {
                let n = newName.trimmingCharacters(in: .whitespaces)
                if !n.isEmpty {
                    let id = ws.createProjectLabel(name: n, color: ProjectIconPicker.colors[ws.projectLabels.count % ProjectIconPicker.colors.count])
                    ws.toggleProjectLabel(project.id, id)
                }
                newName = ""
            }
            Button("Cancel", role: .cancel) { newName = "" }
        }
    }

    private func item(_ m: MergedProjectLabel) -> some View {
        let on = project.labelIds.contains(where: m.ids.contains)
        return Button { app.workspace.toggleMergedProjectLabel(project.id, m) } label: {
            if on { Label(m.name, systemImage: "checkmark") } else { Text(m.name) }
        }
    }
}

// MARK: Label group columns

/// The list header's label group columns.
struct ProjectLabelGroupHeaders: View {
    @Environment(AppModel.self) private var app
    var body: some View {
        let ws = app.workspace
        ForEach(app.projectUI.labelGroupColumns.filter { ws.projectLabels[$0] != nil }, id: \.self) { g in
            Text(ws.projectLabels[g]?.name ?? "").font(.inter(12, .medium)).foregroundStyle(Color.cText3).lineLimit(1)
                .frame(width: 110, alignment: .leading)
        }
    }
}

/// A list row's label group cells: the project's labels in each group shown as a column.
struct ProjectLabelGroupCells: View {
    @Environment(AppModel.self) private var app
    let project: Project
    var body: some View {
        let ws = app.workspace
        ForEach(app.projectUI.labelGroupColumns.filter { ws.projectLabels[$0] != nil }, id: \.self) { g in
            let labels = ws.labels(of: project, inGroup: g)
            HStack(spacing: 5) {
                if let l = labels.first { Circle().fill(Color(hexString: l.color)).frame(width: 7, height: 7) }
                Text(labels.isEmpty ? "—" : labels.map(\.name).joined(separator: ", ")).font(.inter(12.5))
                    .foregroundStyle(labels.isEmpty ? Color.cText3 : Color.cText2).lineLimit(1)
            }
            .frame(width: 110, alignment: .leading)
        }
    }
}

/// Display menu items: group by label or one label group, and label group columns.
struct ProjectLabelDisplayItems: View {
    @Environment(AppModel.self) private var app
    var body: some View {
        let ws = app.workspace
        let ui = app.projectUI
        let groups = ws.projectLabelGroups
        if !groups.isEmpty {
            Menu("Group by label group") {
                ForEach(groups) { g in
                    Button { ui.labelGroupId = g.id; ui.grouping = .labelGroup } label: {
                        if ui.grouping == .labelGroup && ui.labelGroupId == g.id { Label(g.name, systemImage: "checkmark") } else { Text(g.name) }
                    }
                }
            }
            Menu("Label group columns") {
                ForEach(groups) { g in
                    Toggle(g.name, isOn: Binding(get: { ui.labelGroupColumns.contains(g.id) }, set: { on in
                        ui.labelGroupColumns.removeAll { $0 == g.id }
                        if on { ui.labelGroupColumns.append(g.id) }
                    }))
                }
            }
        }
    }
}

// MARK: Dependencies

enum DependencySide { case blockedBy, blocking }

/// "Blocked by" or "Blocking" chips for a project, each opening or removing the dependency,
/// and a menu to add one. A violated dependency shows in red.
struct ProjectDependencyChips: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    let side: DependencySide

    var body: some View {
        let ws = app.workspace
        let rels = side == .blockedBy ? ws.blockedBy(projectId) : ws.blocking(projectId)
        FlowLayout(spacing: 6) {
            ForEach(rels) { r in
                let otherId = side == .blockedBy ? r.projectId : r.relatedProjectId
                if let other = ws.projects[otherId] {
                    let bad = ws.isViolated(r)
                    Menu {
                        Button("Open \(other.name)") { app.go(.project(other.id)) }
                        Button("Remove dependency", role: .destructive) { ws.removeDependency(r.id) }
                    } label: {
                        Chip {
                            ProjectIcon(project: other, size: 13)
                            Text(other.name).foregroundStyle(bad ? Color(hexString: dependencyRed) : Color.cText)
                            if bad { Image(systemName: "exclamationmark.triangle.fill").font(.system(size: 10)).foregroundStyle(Color(hexString: dependencyRed)) }
                        }
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                    .help(bad ? "Violated: \(side == .blockedBy ? other.name : ws.projects[projectId]?.name ?? "") ends after \(side == .blockedBy ? ws.projects[projectId]?.name ?? "" : other.name) starts" : other.name)
                }
            }
            DependencyAddMenu(projectId: projectId, side: side, empty: rels.isEmpty)
        }
    }
}

/// "Blocked by…" / "Blocking…": pick another project.
struct DependencyAddMenu: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    let side: DependencySide
    var empty = false

    var body: some View {
        let ws = app.workspace
        let candidates = ws.sortedProjects.filter { p in
            p.id != projectId && p.isLive
                && !ws.projectRelations.values.contains { Set([$0.projectId, $0.relatedProjectId]) == Set([p.id, projectId]) }
                && !(side == .blockedBy ? ws.dependencyWouldLoop(blocker: p.id, blocked: projectId) : ws.dependencyWouldLoop(blocker: projectId, blocked: p.id))
        }
        Menu {
            ForEach(candidates) { p in
                Button(p.name) {
                    if side == .blockedBy { ws.addDependency(blocker: p.id, blocked: projectId) } else { ws.addDependency(blocker: projectId, blocked: p.id) }
                }
            }
        } label: {
            if empty {
                Chip { Glyph(name: side == .blockedBy ? "octagon-x" : "flag", size: 13); Text(side == .blockedBy ? "Blocked by" : "Blocking").foregroundStyle(Color.cText3) }
            } else {
                Chip { Glyph(name: "plus", size: 12) }
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help(side == .blockedBy ? "Blocked by…" : "Blocking…")
    }
}

/// The overview's dependency rows.
struct ProjectDependenciesSection: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .top, spacing: 10) {
                Text("Blocked by").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 78, alignment: .leading).padding(.top, 5)
                ProjectDependencyChips(projectId: projectId, side: .blockedBy)
            }
            HStack(alignment: .top, spacing: 10) {
                Text("Blocking").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(width: 78, alignment: .leading).padding(.top, 5)
                ProjectDependencyChips(projectId: projectId, side: .blocking)
            }
        }
    }
}

// MARK: Timeline interaction

/// Drags in progress on the timeline (a bar, a link, milestones) and selected milestones.
@MainActor
@Observable
final class TimelineInteraction {
    static let shared = TimelineInteraction()
    /// The dragged bar and the projects moving with it, and how far (points).
    var barDrag: (id: String, moving: Set<String>, dx: CGFloat)?
    /// A link being drawn from a bar's end, and where the pointer is (chart coordinates).
    var linkFrom: String?
    var linkPoint: CGPoint = .zero
    /// Milestones being dragged, and how far.
    var milestoneDrag: (ids: Set<String>, dx: CGFloat)?
    /// Milestones selected with ⇧- or ⌘-click (dragging one moves them all; ⌘⌫ deletes them).
    var selectedMilestones: Set<String> = []
    /// What the last drag on a bar started as (TimelineHit), for automation.
    var lastHit = ""
    /// The bars as last laid out (chart coordinates), for automation.
    @ObservationIgnored var frames: [String: CGRect] = [:]
    /// The dependency line whose menu is open, and where it was clicked (chart coordinates).
    var lineMenu: (id: String, at: CGPoint)?
    /// The day under the pointer in each project's row (for "Add milestone").
    var hoverDay: [String: String] = [:]
    /// What the last timeline action did (automation readout).
    var last = ""

    static func mode() -> RescheduleMode {
        #if os(macOS)
        let f = NSEvent.modifierFlags
        if f.contains(.command) { return .hold }
        if f.contains(.shift) { return .all }
        #endif
        return .chain
    }

    static var shiftHeld: Bool {
        #if os(macOS)
        return NSEvent.modifierFlags.contains(.shift)
        #else
        return false
        #endif
    }

    /// ⇧ or ⌘ held: a click on a milestone adds it to the selection (or takes it out).
    static var extendSelection: Bool {
        #if os(macOS)
        return !NSEvent.modifierFlags.intersection([.shift, .command]).isEmpty
        #else
        return false
        #endif
    }
}

/// What the timeline's gestures do when they end; automation calls the same functions.
@MainActor
enum TimelineActions {
    static func days(_ dx: CGFloat, _ scale: TimelineScale) -> Int { Int((Double(dx) / scale.zoom.dayWidth).rounded()) }

    /// A bar dropped `days` later (earlier when negative): the project and, by `mode`, its chain.
    @discardableResult
    static func barDropped(_ ws: Workspace, _ id: String, days: Int, mode: RescheduleMode) -> [String] {
        let moved = ws.reschedule(id, byDays: days, mode: mode)
        TimelineInteraction.shared.last = "moved \(days)d \(mode.rawValue): " + moved.compactMap { ws.projects[$0]?.name }.joined(separator: ",")
        return moved
    }

    /// A link drawn from `from`'s end onto `to`: `from` blocks `to`.
    @discardableResult
    static func linkDropped(_ ws: Workspace, from: String, to: String?) -> String? {
        guard let to, to != from else { TimelineInteraction.shared.last = "no target"; return nil }
        let id = ws.addDependency(blocker: from, blocked: to)
        TimelineInteraction.shared.last = id == nil ? "refused" : "linked \(ws.projects[from]?.name ?? from) → \(ws.projects[to]?.name ?? to)"
        return id
    }

    /// Milestones dropped `days` away; the dragged one alone, or all of `all`.
    static func milestonesDropped(_ ws: Workspace, ids: [String], days: Int) {
        ws.moveMilestones(ids, byDays: days)
        TimelineInteraction.shared.last = "milestones moved \(days)d: " + ids.compactMap { ws.milestones[$0]?.name }.joined(separator: ",")
    }

    /// The milestones a drag of `m` moves: the selection when `m` is in it, every dated milestone
    /// of the project with ⇧, else `m` alone.
    static func milestoneDragSet(_ ws: Workspace, _ m: Milestone, shift: Bool) -> [String] {
        MilestoneSelection.dragSet(TimelineInteraction.shared.selectedMilestones, m.id,
                                   all: ws.milestones(of: m.projectId).filter { $0.targetDate != nil }.map(\.id), shift: shift)
    }

    /// Deletes milestones (a diamond's menu, or ⌘⌫ on the selection) as one step ⌘Z takes back.
    static func milestonesDeleted(_ ws: Workspace, ids: [String]) {
        let live = ids.filter { ws.milestones[$0] != nil }
        guard !live.isEmpty else { return }
        ws.deleteMilestones(live)
        let ti = TimelineInteraction.shared
        ti.selectedMilestones = MilestoneSelection.pruned(ti.selectedMilestones, existing: Set(ws.milestones.keys))
        ti.last = "milestones deleted: \(live.count)"
        LifecycleUI.shared.show(live.count == 1 ? "Milestone deleted" : "\(live.count) milestones deleted", undo: true)
    }
}

/// Dependency lines between bars: from the blocker's end to the blocked project's start, red
/// when violated. A line that would run back over the bars goes around them (DependencyRoute).
/// The whole line is the click target (a wide invisible stroke): a click opens either project
/// or removes the dependency.
struct TimelineDependencyLayer: View {
    @Environment(AppModel.self) private var app
    let frames: [String: CGRect]
    /// The chart's size: each line's hit shape spans it.
    let size: CGSize

    var body: some View {
        let ws = app.workspace
        let rels = ws.projectRelations.values.filter { frames[$0.projectId] != nil && frames[$0.relatedProjectId] != nil }.sorted { $0.createdAt < $1.createdAt }
        let ti = TimelineInteraction.shared
        ZStack(alignment: .topLeading) {
            ForEach(rels) { r in
                let route = DependencyRoute.route(from: shifted(r.projectId), to: shifted(r.relatedProjectId))
                let bad = ws.isViolated(r)
                let color = bad ? Color(hexString: dependencyRed) : Color.cAccent
                let open = ti.lineMenu?.id == r.id
                let line = Self.path(route)
                line.stroke(color, style: StrokeStyle(lineWidth: open ? 2.5 : 1.5, lineCap: .round, lineJoin: .round)).allowsHitTesting(false)
                Self.arrow(route.end).fill(color).allowsHitTesting(false)
                // The click target: the line, 12 points wide.
                Color.clear
                    .frame(width: size.width, height: size.height)
                    .contentShape(line.strokedPath(StrokeStyle(lineWidth: 12, lineCap: .round, lineJoin: .round)))
                    .onTapGesture(coordinateSpace: .local) { pt in ti.lineMenu = (r.id, pt) }
                    .help("\(ws.projects[r.projectId]?.name ?? "") blocks \(ws.projects[r.relatedProjectId]?.name ?? "")\(bad ? " (violated)" : "")")
                    .popover(isPresented: Binding(get: { ti.lineMenu?.id == r.id }, set: { if !$0, ti.lineMenu?.id == r.id { ti.lineMenu = nil } }),
                             attachmentAnchor: .point(UnitPoint(x: (ti.lineMenu?.at.x ?? 0) / max(size.width, 1), y: (ti.lineMenu?.at.y ?? 0) / max(size.height, 1))),
                             arrowEdge: .bottom) {
                        DependencyLineMenu(relation: r) { ti.lineMenu = nil }.environment(app)
                    }
            }
        }
        .frame(width: size.width, height: size.height, alignment: .topLeading)
    }

    /// A frame moved by a bar drag in progress.
    private func shifted(_ id: String) -> CGRect {
        let f = frames[id] ?? .zero
        guard let d = TimelineInteraction.shared.barDrag, d.moving.contains(id) else { return f }
        return f.offsetBy(dx: d.dx, dy: 0)
    }

    static func path(_ s: CGPoint, _ e: CGPoint) -> Path {
        Path { p in
            p.move(to: s)
            let bend = max(16, min(48, abs(e.x - s.x) / 2))
            p.addCurve(to: e, control1: CGPoint(x: s.x + bend, y: s.y), control2: CGPoint(x: e.x - bend, y: e.y))
        }
    }

    /// A route as drawn: a curve for a forward link, else its corners rounded.
    static func path(_ r: DependencyRoute) -> Path {
        if r.isCurve { return path(r.start, r.end) }
        return Path { p in
            p.move(to: r.points[0])
            for i in 1..<(r.points.count - 1) { p.addArc(tangent1End: r.points[i], tangent2End: r.points[i + 1], radius: 5) }
            p.addLine(to: r.end)
        }
    }

    static func arrow(_ e: CGPoint) -> Path {
        Path { p in
            p.move(to: e)
            p.addLine(to: CGPoint(x: e.x - 6, y: e.y - 3.5))
            p.addLine(to: CGPoint(x: e.x - 6, y: e.y + 3.5))
            p.closeSubpath()
        }
    }

    static func midpoint(_ s: CGPoint, _ e: CGPoint) -> CGPoint { CGPoint(x: (s.x + e.x) / 2, y: (s.y + e.y) / 2) }
}

/// A dependency line's menu: open either project, or remove the dependency.
struct DependencyLineMenu: View {
    @Environment(AppModel.self) private var app
    let relation: ProjectRelation
    let done: () -> Void

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 2) {
            if ws.isViolated(relation) {
                Text("\(ws.projects[relation.projectId]?.name ?? "") ends after \(ws.projects[relation.relatedProjectId]?.name ?? "") starts")
                    .font(.inter(11.5)).foregroundStyle(Color(hexString: dependencyRed)).padding(.horizontal, 8).padding(.bottom, 4)
            }
            ForEach([relation.projectId, relation.relatedProjectId], id: \.self) { id in
                if let p = ws.projects[id] {
                    item("Open \(p.name)") { done(); app.go(.project(p.id)) }
                }
            }
            Divider().padding(.vertical, 2)
            item("Remove dependency", destructive: true) { done(); ws.removeDependency(relation.id) }
        }
        .padding(6).frame(minWidth: 200, alignment: .leading)
    }

    private func item(_ title: String, destructive: Bool = false, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title).font(.inter(13)).foregroundStyle(destructive ? Color(hexString: dependencyRed) : Color.cText)
                .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 8).frame(height: 26).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

/// The Projects filter menu's labels: groups as submenus, same-named team labels as one entry.
struct ProjectLabelFilterItems: View {
    @Environment(AppModel.self) private var app
    /// The filter to edit (default: the Projects page's).
    var target: Binding<ProjectFilter>? = nil
    var body: some View {
        let ws = app.workspace
        let ui = app.projectUI
        let current = { target?.wrappedValue ?? ui.filter }
        let set = { (f: ProjectFilter) in if let target { target.wrappedValue = f } else { ui.filter = f } }
        let merged = ws.mergedProjectLabels(Array(ws.projectLabels.values))
        let item = { (m: MergedProjectLabel) in
            Button {
                var f = current()
                let on = m.ids.contains { f.values(.label).contains($0) }
                for id in m.ids where f.values(.label).contains(id) == on { f.toggle(.label, id) }
                set(f)
            } label: {
                if m.ids.contains(where: { current().values(.label).contains($0) }) { Label(m.name, systemImage: "checkmark") } else { Text(m.name) }
            }
        }
        ForEach(ws.projectLabelGroups.filter { g in merged.contains { $0.groupId == g.id } }) { g in
            Menu(g.name) { ForEach(merged.filter { $0.groupId == g.id }) { item($0) } }
        }
        ForEach(merged.filter { $0.groupId == nil }) { item($0) }
    }
}

/// A label grouping's header dot: the label's own colour.
enum ProjectLabelGroupColor {
    @MainActor
    static func of(_ g: ProjectGroup, _ grouping: ProjectGrouping, _ ws: Workspace) -> String {
        if grouping == .labelGroup { return g.value.flatMap { ws.projectLabels[$0]?.color } ?? "#8A8F98" }
        // `label` groups are keyed by name (and group): find a label of that name.
        let name = g.title.components(separatedBy: " / ").last?.lowercased()
        return ws.projectLabels.values.first { !$0.isGroup && $0.name.lowercased() == name }?.color ?? "#8A8F98"
    }
}
