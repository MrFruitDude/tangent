import SwiftUI
import TangentKit

// VIEW-15 for project views: beside an open project view tab, how its projects break down by
// lead, team or health (`Workspace.projectSummary`, ProjectSummary.swift). A row narrows the
// page's filter to that value, which then offers "Save view" like any filter change.

@MainActor @Observable
final class ProjectSummaryUI {
    static let shared = ProjectSummaryUI()
    var open = false
    var kind: Workspace.ProjectSummaryKind = .lead

    /// The sidebar applies on the current Projects page with a view tab open.
    static func supports(_ app: AppModel) -> Bool {
        if case .projects = app.destination, app.projectUI.viewTab != nil { return true }
        return false
    }
}

extension AppModel {
    /// The projects the current Projects page lists right now (view tab, filter, display).
    var listedProjects: [Project] {
        let all = projectUI.pageTeamId.map { workspace.projects(team: $0) } ?? workspace.sortedProjects
        return projectUI.arranged(projectUI.filtered(all, in: workspace, tabs: true), in: workspace)
    }

    /// A summary row's click: only projects with this value (nil: none).
    func pickProjectSummary(_ kind: Workspace.ProjectSummaryKind, _ value: String?) {
        projectUI.filter = projectUI.filter.narrowed(kind.field, to: value)
    }
}

/// The sidebar toggle on the Projects page's tab bar (⌘I does the same).
struct ProjectSummaryToggle: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        if ProjectSummaryUI.supports(app) {
            let ui = ProjectSummaryUI.shared
            Button { ui.open.toggle() } label: { RoundFace(glyph: "panel-right", on: ui.open) }
                .buttonStyle(.plain).help("Summary (⌘I)")
        }
    }
}

struct ProjectViewSummarySidebar: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = ProjectSummaryUI.shared
        let list = app.listedProjects
        let rows = ws.projectSummary(list, by: ui.kind)
        let top = max(rows.map(\.count).max() ?? 1, 1)
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("\(list.count) \(list.count == 1 ? "project" : "projects")").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Spacer()
            }
            .padding(.horizontal, 14).frame(height: 40)
            HStack(spacing: 4) {
                ForEach(Workspace.ProjectSummaryKind.allCases, id: \.self) { k in
                    Button { ui.kind = k } label: {
                        Text(k.title).font(.inter(12.5, ui.kind == k ? .medium : .regular))
                            .foregroundStyle(ui.kind == k ? Color.cText : Color.cText3)
                            .padding(.horizontal, 8).frame(height: 24)
                            .background(ui.kind == k ? Color.cSelected : Color.clear, in: RoundedRectangle(cornerRadius: 6))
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
                    ForEach(rows, id: \.self) { r in ProjectSummaryRowView(row: r, kind: ui.kind, fraction: Double(r.count) / Double(top)) }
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

private struct ProjectSummaryRowView: View {
    @Environment(AppModel.self) private var app
    let row: Workspace.SummaryRow
    let kind: Workspace.ProjectSummaryKind
    let fraction: Double
    @State private var hover = false

    var body: some View {
        let ws = app.workspace
        Button { app.pickProjectSummary(kind, row.value) } label: {
            HStack(spacing: 8) {
                switch kind {
                case .lead: Avatar(user: row.value.flatMap { ws.users[$0] }, size: 16)
                case .team:
                    if let t = row.value.flatMap({ ws.teams[$0] }) { TeamIconView(team: t).frame(width: 16) } else { Glyph(name: "users", size: 13).foregroundStyle(Color.cText3).frame(width: 16) }
                case .health: HealthIcon(state: ProjectHealthState(health: row.value.flatMap(ProjectHealth.init(rawValue:)))).frame(width: 16)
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
        .help("Show only these projects")
    }
}
