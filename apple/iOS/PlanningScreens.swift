import SwiftUI
import TangentKit

/// The Projects and Views pages on iOS (workspace-wide or one team's). The shared pages open a
/// project or a view by switching the app's destination, as the Mac window does; here that
/// switch pushes the issue list for it instead.
struct PlanningScreen: View {
    @Environment(AppModel.self) private var app
    let destination: Destination
    @Binding var path: [Route]

    var body: some View {
        Group {
            switch destination {
            case .projects(let teamId): ProjectsPage(teamId: teamId)
            case .views(let teamId): ViewsPage(teamId: teamId)
            case .drafts: DraftsPage(compact: true)
            case .initiatives: InitiativesPage()
            case .initiative(let id): InitiativePage(initiativeId: id, compact: true)
            case .pulse: PulsePage()  // the update feed (PulseViews.swift)
            case .activity: AgentActivityScreen()
            case .agentActivity(let id): AgentActivityScreen(agent: id)
            default: EmptyView()
            }
        }
        .background(Color.cPanel)
        .navigationTitle(app.title(for: destination))
        .navigationBarTitleDisplayMode(.inline)
        .onAppear { if app.destination != destination { app.go(destination) } }
        .onChange(of: app.destination) { _, d in
            switch d {
            case .project, .view: path.append(.list(d))
            case .initiative where destination == .initiatives || destination.place.place == .activity: path.append(.page(d))
            default: break
            }
        }
    }
}

/// Home rows for the Projects and Views pages.
struct PlanningLinks: View {
    @Environment(AppModel.self) private var app
    let teamId: String?

    var body: some View {
        if teamId == nil, InitiativeUI.showsInSidebar(app.workspace) {
            NavigationLink(value: Route.page(.initiatives)) { link("Initiatives", icon: "scope") }
        }
        if teamId == nil, PulseUI.showsInSidebar(app.workspace) {
            NavigationLink(value: Route.page(.pulse)) { link("Updates", icon: "waveform.path.ecg") }
        }
        if teamId == nil, MemberRules.seesWorkspaceWide(app.workspace.me) {
            NavigationLink(value: Route.page(.activity)) { link("Agent activity", icon: "clock.arrow.circlepath") }
        }
        NavigationLink(value: Route.page(.projects(teamId))) { link(teamId == nil ? "Projects" : "Team projects", icon: "cube") }
            .task { if teamId == nil { await InitiativeUI.shared.refresh(app); await PulseUI.shared.refresh(app) } }
        NavigationLink(value: Route.page(.views(teamId))) { link(teamId == nil ? "Views" : "Team views", icon: "square.stack.3d.up") }
    }

    private func link(_ title: String, icon: String) -> some View {
        HStack(spacing: 12) {
            Image(systemName: icon).frame(width: 22).foregroundStyle(Color.cText2)
            Text(title).font(.inter(15, .medium))
        }
    }
}
