import SwiftUI
import TangentKit

/// A project's saved issue views, as tabs after Overview, Updates and Issues. Drag a tab onto
/// another to reorder (the order is shared); the context menu copies a link, favorites,
/// renames, edits filters or deletes. Filter the Issues tab and choose Save view to add one.
struct ProjectViewTabs: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    @State private var dragging: String?

    var body: some View {
        let ws = app.workspace
        let page = ProjectPageUI.shared
        ForEach(ws.projectTabs(projectId)) { v in
            Pill(label: v.name, on: app.projectTab == .issues && app.projectViewId == v.id) {
                app.projectTab = .issues
                app.projectViewId = v.id
            }
            .contextMenu { ViewTabMenu(view: v) }
            .onDrag { dragging = v.id; return NSItemProvider(object: v.id as NSString) }
            .onDrop(of: [.text], isTargeted: nil) { _ in
                if let d = dragging, d != v.id { ws.moveTab(d, before: v.id) }
                dragging = nil
                return true
            }
        }
        Color.clear.frame(width: 0, height: 0)
        .alert("Rename view", isPresented: Binding(get: { page.renaming != nil && app.workspace.views[page.renaming ?? ""]?.projectId == projectId },
                                                  set: { if !$0 { page.renaming = nil } })) {
            TextField("Name", text: Binding(get: { page.draftName }, set: { page.draftName = $0 }))
            Button("Rename") { app.renameTab() }
            Button("Cancel", role: .cancel) { page.renaming = nil }
        }
    }
}
