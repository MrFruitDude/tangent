#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Partial-row sweep verbs (issues, views, documents). Each calls what the control calls.
///
///     psum open|close                 the project view summary sidebar (⌘I on a project view tab)
///     psum kind lead|team|health      its breakdown
///     psum rows                       the rows as shown: "title count | …"
///     psum pick <row title>           a row's click: narrows the page's filter to it
///     projects-view <view name>|all   open a Projects page view tab
extension Automation {
    func sweepIssuesDocsVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        switch command {
        case "psum":
            let p = arg.split(separator: " ", maxSplits: 1).map(String.init)
            let ui = ProjectSummaryUI.shared
            switch p.first {
            case "open": ui.open = true
            case "close": ui.open = false
            case "kind":
                guard p.count == 2, let k = Workspace.ProjectSummaryKind(rawValue: p[1]) else { return "error psum kind lead|team|health" }
                ui.kind = k
            case "rows":
                return ws.projectSummary(app.listedProjects, by: ui.kind).map { "\($0.title) \($0.count)" }.joined(separator: " | ")
            case "pick":
                guard p.count == 2, let r = ws.projectSummary(app.listedProjects, by: ui.kind).first(where: { $0.title.lowercased() == p[1].lowercased() }) else { return "error no such row" }
                app.pickProjectSummary(ui.kind, r.value)
                try? await Task.sleep(for: .milliseconds(200))
                return "ok listed=" + app.listedProjects.map(\.name).joined(separator: ",")
            default: return "error psum open|close|kind|rows|pick"
            }
            return "ok supports=\(ProjectSummaryUI.supports(app)) open=\(ui.open)"
        case "projects-view":
            if arg.lowercased() == "all" { app.openProjectTab(nil); return "ok" }
            guard let v = ws.pinnedProjectViews.first(where: { $0.name.lowercased() == arg.lowercased() }) else {
                return "error no tab '\(arg)' (tabs: \(ws.pinnedProjectViews.map(\.name).joined(separator: ", ")))"
            }
            app.openProjectTab(v.id)
            return "ok"
        default:
            return nil
        }
    }
}
#endif
