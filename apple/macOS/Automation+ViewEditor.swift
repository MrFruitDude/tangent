#if DEBUG
import AppKit
import Foundation
import TangentKit

/// The view editor (`Shared/ViewEditor.swift`), driven through the calls its controls make. One
/// verb, `ve <sub> <args>`; every sub answers with the editor's state:
///
///     ve new [KEY] [projects]        New view, on the workspace's or a team's Views page
///     ve kind issues|projects        the switch above the preview
///     ve name <text>                 ve description <text>        ve icon <name>
///     ve place personal|workspace|<KEY>     Save to
///     ve layout list|board|timeline  the display panel's layout
///     ve edit <view>                 Edit view… on a saved view
///     ve save | ve cancel            Create view or Save, and Cancel
///     ve reset | ve store            Reset and Save on an open view with changes
///     ve state
extension Automation {
    func viewEditorVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "ve" else { return nil }
        let ws = app.workspace
        let ui = ViewEditorUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        let rest = words.count > 1 ? words[1] : ""
        func change(_ body: (inout ViewDraft) -> Void) {
            if case .newView = app.destination { body(&ui.draft) } else if var d = ui.editing { body(&d); ui.editing = d }
        }
        switch words.first ?? "state" {
        case "new":
            let parts = rest.split(separator: " ").map(String.init)
            let key = parts.first { $0 != "projects" }
            let team = key.flatMap { ws.team(forKey: $0) }
            if key != nil, team == nil { return "error unknown team" }
            app.newView(team: team?.id, kind: parts.contains("projects") ? .projects : .issues)
        case "kind":
            guard let k = SavedView.Kind(rawValue: rest), k != .initiatives, case .newView = app.destination else { return "error issues|projects, on a new view" }
            app.keepProjectDraft(); ui.draft.kind = k; app.loadProjectView()
        case "name": change { $0.name = rest }
        case "description": change { $0.description = rest }
        case "icon": change { $0.icon = rest.isEmpty ? nil : rest }
        case "place":
            guard let p: ViewDraft.Place = rest == "personal" ? .personal : rest == "workspace" ? .workspace : ws.team(forKey: rest).map({ .team($0.id) }) else { return "error personal|workspace|<KEY>" }
            change { $0.place = p }
        case "layout":
            if app.showsProjectView {
                guard let l = ProjectLayout(rawValue: rest) else { return "error list|board|timeline" }
                app.projectLayout = l
            } else {
                guard let l = ViewLayout(rawValue: rest) else { return "error list|board" }
                app.setLayout(l)
            }
        case "edit":
            guard let v = ws.views.values.first(where: { $0.name.lowercased() == rest.lowercased() }) else { return "error unknown view" }
            app.editView(v.id)
        case "save": if case .newView = app.destination { app.createDraftView() } else { app.saveEditedView() }
        case "cancel": app.cancelViewEditor()
        case "reset": app.resetOpenView()
        case "store": app.saveOpenView()
        case "state": break
        default: return "error usage: ve <sub> <args>"
        }
        try? await Task.sleep(for: .milliseconds(120))
        let d: ViewDraft? = if case .newView = app.destination { ui.draft } else { ui.editing }
        let place = d.map { d in switch d.place { case .personal: "personal"; case .workspace: "workspace"; case .team(let t): ws.teams[t]?.key ?? t } } ?? "-"
        let shown = app.showsProjectView ? "projects=\(app.projectUI.filtered(app.workspace.sortedProjects, in: ws).count) layout=\(app.projectLayout.rawValue)" : "issues=\(app.listedIssues.count) layout=\(app.display.layout.rawValue)"
        return "open=\(app.viewEditorOpen) name=\(d?.savedName ?? app.title) place=\(place) \(shown) changed=\(app.openViewHasChanges)"
    }
}
#endif
