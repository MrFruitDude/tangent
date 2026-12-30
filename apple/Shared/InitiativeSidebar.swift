import SwiftUI
import TangentKit

// The right sidebar of an initiative (⌘I): properties, who is on it, the progress of all its
// projects together, how those projects stand, and the latest changes. The cards are the
// project's (ProjectSidebar.swift).

struct InitiativeDetailsSidebar: View {
    @Environment(AppModel.self) private var app
    let initiativeId: String

    var body: some View {
        let ws = app.workspace
        if let i = ws.initiatives[initiativeId] {
            SideColumn(label: "Initiative details") {
                SideCard(id: "properties", title: "Properties") {
                    VStack(alignment: .leading, spacing: 2) {
                        SideRow(title: "Status") { InitiativeStatusMenu(status: i.status) { ws.setInitiativeStatus(i.id, $0) } }
                        SideRow(title: "Priority") { ProjectPriorityMenu(priority: i.priority) { ws.setInitiativePriority(i.id, $0) } }
                        SideRow(title: "Owner") { InitiativeOwnerMenu(userId: i.ownerId) { ws.setInitiativeOwner(i.id, $0) } }
                        PlaceMemberRows(place: .initiative(i.id), leadId: i.ownerId)
                        SideRow(title: "Lead team") { InitiativeTeamMenu(teamId: i.leadTeamId) { ws.setInitiativeLeadTeam(i.id, $0) } }
                        SideRow(title: "Target") {
                            FuzzyDateChip(placeholder: "Target date", day: i.targetDate, resolution: i.targetResolution) { d, r in
                                ws.setInitiativeTarget(i.id, day: d.map { FuzzyDate.snap($0, r, end: true) }, resolution: r)
                            }
                        }
                        SideRow(title: "Part of") { InitiativeParentMenu(initiativeId: i.id, parentId: i.parentId) { ws.updateInitiative(i.id, ["parent_id": .from($0)]) } }
                        SideRow(title: "Labels") { InitiativeLabelPicker(initiative: i) }
                    }
                }
                InitiativeProgressCard(initiative: i)
                InitiativeActivityCard(initiative: i)
            }
        }
    }
}

/// Scope, started and completed over every project in the initiative, and its projects by health,
/// status or lead.
struct InitiativeProgressCard: View {
    @Environment(AppModel.self) private var app
    let initiative: Initiative
    @State private var kind: Kind = .health
    @State private var all = false

    enum Kind: String, CaseIterable { case health, status, leads; var title: String { rawValue.capitalized } }
    private struct Share: Identifiable { let id: String; let title: String; let count: Int; let face: AnyView }

    var body: some View {
        let ws = app.workspace
        let projects = ws.rolledUpProjects(initiative.id)
        SideCard(id: "progress", title: "Progress") {
            VStack(alignment: .leading, spacing: 10) {
                ProgressFigures(data: ProjectGraphData(ws, id: initiative.id, projects: projects.map(\.id), start: nil, target: initiative.targetDate),
                                empty: projects.isEmpty ? "Add projects to see their progress together." : "Progress shows here once the projects have issues.")
                if !projects.isEmpty {
                    let list = shares(projects)
                    let shown = ShortList.shown(list.count, limit: 6, all: all)
                    VStack(alignment: .leading, spacing: 2) {
                        SideTabs(kinds: Kind.allCases, title: \.title, picked: $kind).padding(.vertical, 4)
                        ForEach(list.prefix(shown)) { s in
                            HStack(spacing: 8) {
                                s.face.frame(width: 16)
                                Text(s.title).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1)
                                Spacer(minLength: 6)
                                Text(s.count == 1 ? "1 project" : "\(s.count) projects").font(.inter(12)).foregroundStyle(Color.cText2).monospacedDigit()
                            }
                            .padding(.horizontal, 6).frame(height: 30).accessibilityElement(children: .combine)
                        }
                        ShowAllButton(total: list.count, shown: shown, all: $all)
                    }
                }
            }
        }
        .task(id: projects.map { p in "\(p.id)|\(ws.graphStamp(ws.issues(inProject: p.id)))" }) {
            try? await Task.sleep(for: .milliseconds(250))
            for p in projects where !Task.isCancelled { await ProjectPageUI.shared.load(p.id, app) }
        }
        .onChange(of: kind) { all = false }
    }

    private func shares(_ projects: [Project]) -> [Share] {
        let ws = app.workspace
        switch kind {
        case .health:
            return ws.projectSummary(projects, by: .health).map { r in
                let health = r.value.flatMap(ProjectHealth.init(rawValue:))
                return Share(id: r.value ?? "-", title: health?.title ?? "No update yet", count: r.count, face: AnyView(HealthIcon(state: ProjectHealthState(health: health))))
            }
        case .leads:
            return ws.projectSummary(projects, by: .lead).map { r in
                Share(id: r.value ?? "-", title: r.value.flatMap { ws.users[$0]?.name } ?? "No lead", count: r.count, face: AnyView(Avatar(user: r.value.flatMap { ws.users[$0] }, size: 16)))
            }
        case .status:
            return ProjectStatus.allCases.compactMap { s in
                let n = projects.filter { $0.status == s }.count
                return n == 0 ? nil : Share(id: s.rawValue, title: s.title, count: n, face: AnyView(ProjectStatusIcon(status: s, size: 13)))
            }
        }
    }
}

private struct InitiativeActivityCard: View {
    @Environment(AppModel.self) private var app
    let initiative: Initiative

    var body: some View {
        let ws = app.workspace
        let place = ProjectPlace.initiative(initiative.id)
        ActivityCard(place: place) { InitiativeUI.shared.tab = .updates }
            .task(id: "\(initiative.id)|\(initiative.updatedAt?.timeIntervalSince1970 ?? 0)|\(ws.projects(inInitiative: initiative.id).count)") {
                if let a = try? await app.sync.initiativeActivity(initiative.id) { ProjectPageUI.shared.recent[place] = app.workspace.recent(a) }
            }
    }
}
