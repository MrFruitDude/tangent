import SwiftUI
import TangentKit

// MARK: Team initiatives in the sidebar

/// Under a team in the sidebar, when pinned: "Initiatives", opening the overview on the
/// initiatives the team leads.
struct TeamInitiativesSidebarItem: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        if InitiativeUI.showsInSidebar(ws), ws.showsInitiativesInSidebar(team: team.id) {
            let on = app.destination == .initiatives && InitiativeTreeUI.shared.teamFilter == team.id
            SidebarItem(title: "Initiatives", glyph: "target", selected: on, count: ws.initiatives(ledBy: team.id).filter { $0.status.section == .active }.count) {
                InitiativeTreeUI.shared.teamFilter = team.id
                app.go(.initiatives)
            }
            .padding(.leading, 17)
        }
    }
}

/// The team menu's switch for the sidebar entry above (mine, synced).
struct TeamInitiativesMenuItem: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        if InitiativeUI.showsInSidebar(ws) {
            let on = ws.showsInitiativesInSidebar(team: team.id)
            Button {
                InitiativeTreeUI.shared.teamFilter = team.id
                app.go(.initiatives)
            } label: { Text("Initiatives") }
            Button(on ? "Hide initiatives in sidebar" : "Show initiatives in sidebar") { ws.setShowsInitiativesInSidebar(team: team.id, !on) }
        }
    }
}
