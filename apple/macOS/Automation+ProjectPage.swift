#if DEBUG
import AppKit
import Foundation
import TangentKit

/// The project page's details sidebar, progress graph, breakdown and view tabs, and the
/// Projects page's view tabs, driven through the same calls the views make. One verb,
/// `ppage <sub> <args>`:
///
///     ppage sidebar on|off|state            the details sidebar (⌘I toggles it: `key cmd+i`)
///     ppage scroll progress                 scroll the sidebar to its progress section
///     ppage graph                           the open project's weekly series and prediction
///     ppage load                            fetch the server's replay for the open project now
///     ppage hover <week index>|none         the values card for one week (what the pointer shows)
///     ppage breakdown assignees|labels      switch the breakdown; lists its rows
///     ppage breakdown-pick <name>           click a breakdown row (opens the filtered Issues tab)
///     ppage status <status> | ppage lead <name>|none | ppage target <YYYY-MM-DD>|<resolution>
///                                           the sidebar's property menus
///     ppage resource <url>|<label>          the sidebar's Add link
///     ppage tabs                            the open project's view tabs, in order
///     ppage tab <name>|overview|updates|issues   click a tab
///     ppage tab-move <name>|<before name or ->   drop a tab onto another
///     ppage tab-rename <name>|<new name>  ppage tab-delete <name>  ppage tab-fav <name>
///     ppage tab-link <name>                 "Copy link" (automated runs never touch the clipboard)
///     ppage pfilter <field> <value>|clear   the Projects page filter menu (toggles a value)
///     ppage pview-save <name>               the Projects page's Save view
///     ppage ptabs                           Projects page tabs, in order, and the listed projects
///     ppage ptab <name>|all                 click a Projects page tab
///     ppage ptab-move <name>|<before name or ->  ppage ptab-unpin <name>
///     ppage ptab-pin <name>                 the filter menu's "Add saved view to Projects page"
///     ppage ptab-answer cancel|share        press the button in the private pin confirmation
///     ppage ptab-offers                     what that submenu lists
///
/// `selfshot <out.png>` draws the main window's own views into a PNG from inside the app, for
/// sessions whose shell has no Screen Recording permission (where `tangentctl shot` fails with
/// "could not create image from window"). Popovers and menus are separate windows and are not in it.
extension Automation {
    func projectPageVerb(_ command: String, _ arg: String) async -> String? {
        if command == "selfshot" { return selfshot(arg) }
        guard command == "ppage" else { return nil }
        let ws = app.workspace
        let page = ProjectPageUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: ppage <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")
        let pid: String? = if case .project(let id) = app.destination { id } else { nil }

        func tab(_ name: String) -> SavedView? {
            guard let pid else { return nil }
            return ws.projectTabs(pid).first { $0.name.lowercased() == name.lowercased() }
        }
        func ptab(_ name: String) -> SavedView? { ws.projectListTabs(teamId: app.projectUI.pageTeamId).first { $0.name.lowercased() == name.lowercased() } }
        func anyTab(_ name: String) -> SavedView? { tab(name) ?? ptab(name) }

        switch sub {
        case "sidebar":
            switch rest {
            case "on": page.sidebar = true
            case "off": page.sidebar = false
            default: break
            }
            return "sidebar=\(page.sidebar ? "on" : "off")"
        case "scroll":
            page.scrollTo = rest.isEmpty ? "progress" : rest
            return "ok"
        case "load":
            guard let pid else { return "error open a project first" }
            await page.load(pid, app)
            return page.fromServer.contains(pid) ? "ok server events=\(page.events[pid]?.count ?? 0)" : "error replay not loaded"
        case "graph":
            guard let pid else { return "error open a project first" }
            let d = ProjectGraphData(ws, projectId: pid)
            let fmt = { (x: Double) in x == x.rounded() ? String(Int(x)) : String(format: "%.1f", x) }
            let weeks = d.weeks.map { "\(Self.day($0.start)):\(fmt($0.scope))/\(fmt($0.started))/\(fmt($0.completed))" }.joined(separator: " ")
            let pred = d.prediction.map { "likely=\(Self.day($0.likely)) optimistic=\(Self.day($0.optimistic)) pessimistic=\(Self.day($0.pessimistic)) velocity=\(fmt(($0.velocity * 10).rounded() / 10))/wk over=\($0.weeks)wk" } ?? "prediction=none"
            return "source=\(page.fromServer.contains(pid) ? "server" : "issues") unit=\(d.points ? "points" : "issues") target=\(d.target.map(Self.day) ?? "-") weeks[scope/started/completed]=\(weeks) \(pred)"
        case "hover":
            guard let pid else { return "error open a project first" }
            if rest == "none" { page.hover[pid] = nil; return "ok" }
            let weeks = ProjectGraphData(ws, projectId: pid).weeks
            guard let i = Int(rest), weeks.indices.contains(i) else { return "error week index 0..<\(weeks.count)" }
            page.hover[pid] = weeks[i].start
            return "ok week of \(Self.day(weeks[i].start))"
        case "breakdown":
            guard let pid else { return "error open a project first" }
            if let k = ProgressBreakdown(rawValue: rest) { page.breakdown = k }
            return ws.progressBreakdown(project: pid, by: page.breakdown).map { s in
                let name = page.breakdown == .assignees ? (s.key.flatMap { ws.users[$0]?.name } ?? "No assignee") : (s.key.flatMap { ws.labels[$0]?.name } ?? "No label")
                return "\(name) \(Int(s.done))/\(Int(s.total))"
            }.joined(separator: ", ")
        case "breakdown-pick":
            guard let pid else { return "error open a project first" }
            let shares = ws.progressBreakdown(project: pid, by: page.breakdown)
            let match = shares.first { s in
                let name = page.breakdown == .assignees ? (s.key.flatMap { ws.users[$0]?.name } ?? "No assignee") : (s.key.flatMap { ws.labels[$0]?.name } ?? "No label")
                return name.lowercased() == rest.lowercased()
            }
            guard let s = match else { return "error no row '\(rest)'" }
            app.showProjectIssues(pid, page.breakdown, s.key)
            return "ok tab=\(app.projectTab.rawValue) visible=\(app.visibleIssueIds.compactMap { ws.issues[$0] }.map(ws.identifier).joined(separator: ","))"
        case "status":
            guard let pid, let s = ProjectStatus(rawValue: rest) else { return "error usage: ppage status <status>" }
            ws.updateProject(pid, ["status": .string(s.rawValue)]); return "ok"
        case "lead":
            guard let pid else { return "error open a project first" }
            let user = rest == "none" ? nil : ws.users.values.first { $0.name.lowercased() == rest.lowercased() }?.id
            if rest != "none", user == nil { return "error unknown person" }
            ws.updateProject(pid, ["lead_id": .from(user)]); return "ok"
        case "target":
            guard let pid, f.count == 2, let r = DateResolution(rawValue: f[1]) else { return "error usage: ppage target <YYYY-MM-DD>|<resolution>" }
            ws.setProjectDate(pid, target: true, day: f[0], resolution: r); return "ok"
        case "resource":
            guard let pid, !f[0].isEmpty else { return "error usage: ppage resource <url>|<label>" }
            ws.addProjectLink(projectId: pid, url: f[0], label: f.count > 1 ? f[1] : "")
            return "ok"
        case "tabs":
            guard let pid else { return "error open a project first" }
            let open = app.projectViewId.flatMap { ws.views[$0]?.name } ?? app.projectTab.rawValue
            return "open=\(open) tabs=" + ws.projectTabs(pid).map { "\($0.name)(\($0.sortOrder.map { String($0) } ?? "-"))" }.joined(separator: ",")
        case "tab":
            switch rest.lowercased() {
            case "overview", "updates", "issues":
                app.projectTab = ProjectTab(rawValue: rest.lowercased())!; app.projectViewId = nil
            default:
                guard let v = tab(rest) else { return "error no tab '\(rest)'" }
                app.projectTab = .issues; app.projectViewId = v.id
            }
            return "ok"
        case "tab-move", "ptab-move":
            guard f.count == 2, let v = sub == "tab-move" ? tab(f[0]) : ptab(f[0]) else { return "error usage: \(sub) <name>|<before or ->" }
            let before = f[1] == "-" ? nil : (sub == "tab-move" ? tab(f[1]) : ptab(f[1]))?.id
            ws.moveTab(v.id, before: before)
            return "ok"
        case "tab-rename":
            guard f.count == 2, let v = anyTab(f[0]) else { return "error usage: ppage tab-rename <name>|<new name>" }
            page.renaming = v.id; page.draftName = f[1]; app.renameTab()
            return "ok"
        case "tab-delete":
            guard let v = anyTab(rest) else { return "error no tab '\(rest)'" }
            app.deleteTab(v.id); return "ok"
        case "tab-fav":
            guard let v = anyTab(rest) else { return "error no tab '\(rest)'" }
            ws.toggleFavorite(.view, v.id)
            return ws.favorite(.view, v.id) == nil ? "ok unfavorited" : "ok favorited"
        case "tab-link":
            guard let v = anyTab(rest) else { return "error no tab '\(rest)'" }
            app.copy("tangent://view/\(v.id)")
            return app.lastCopied ?? "-"
        case "pfilter":
            if rest == "clear" { app.projectUI.filter = ProjectFilter(); return "ok" }
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, let field = ProjectCondition.Field(rawValue: p[0]) else { return "error usage: ppage pfilter <field> <value>" }
            let value: String? = switch field {
            case .lead, .member: p[1] == "none" ? nil : ws.users.values.first { $0.name.lowercased() == p[1].lowercased() }?.id
            case .team: ws.team(forKey: p[1])?.id
            case .label: ws.projectLabels.values.first { $0.name.lowercased() == p[1].lowercased() }?.id
            case .customer: p[1] == "none" ? nil : ws.customers.values.first { $0.name.lowercased() == p[1].lowercased() }?.id
            default: p[1] == "none" ? nil : p[1]
            }
            app.projectUI.filter.toggle(field, value)
            return "ok"
        case "pview-save":
            app.saveProjectView(name: rest); return "ok"
        case "ptabs":
            let open = app.projectUI.viewTab.flatMap { ws.views[$0]?.name } ?? "All projects"
            let listed = app.listedProjects.map(\.name).joined(separator: ",")
            return "open=\(open) tabs=" + ws.projectListTabs(teamId: app.projectUI.pageTeamId).map(\.name).joined(separator: ",") + " listed=\(listed)"
        case "ptab":
            if rest.lowercased() == "all" { app.openProjectTab(nil); return "ok" }
            guard let v = ptab(rest) else { return "error no tab '\(rest)'" }
            app.openProjectTab(v.id); return "ok grouping=\(app.projectUI.grouping.rawValue) layout=\(app.projectLayout.rawValue)"
        case "ptab-offers":
            // The filter menu's "Add saved view to Projects page" submenu, in order.
            return "offers=[" + app.projectViewsToPin.map(\.name).joined(separator: ", ") + "]"
        case "ptab-pin":
            guard let v = app.projectViewsToPin.first(where: { $0.name.lowercased() == rest.lowercased() }) else { return "error no unpinned view '\(rest)'" }
            app.requestProjectPin(v)
            return app.projectUI.pendingPin == v.id ? "confirm sharing" : "ok"
        case "ptab-answer":
            guard app.projectUI.pendingPin != nil, ["cancel","share"].contains(rest),
                  let sheet = NSApp.windows.compactMap(\.attachedSheet).first(where: \.isVisible),
                  let content = sheet.contentView else { return "error missing pin confirmation" }
            // Exercise the actual SwiftUI alert action rather than changing view state here.
            let title = rest == "cancel" ? "Cancel" : "Share and pin"
            func button(_ root: NSView) -> NSButton? {
                if let b = root as? NSButton, b.title == title { return b }
                for child in root.subviews {
                    if let b = button(child) { return b }
                }
                return nil
            }
            guard let b = button(content) else { return "error no pin confirmation button " + title }
            b.performClick(nil)
            return "pressed " + title
        case "ptab-unpin":
            guard let v = ptab(rest) else { return "error no tab '\(rest)'" }
            ws.setPinned(v.id, false)
            if app.projectUI.viewTab == v.id { app.openProjectTab(nil) }
            return "ok"
        default:
            return "error unknown ppage command '\(sub)'"
        }
    }

    private func selfshot(_ path: String) -> String {
        guard !path.isEmpty else { return "error usage: selfshot <out.png>" }
        let windows = NSApp.windows.filter { $0.isVisible && $0.contentView != nil && $0.level == .normal }
        guard let win = windows.max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }),
              let view = win.contentView?.superview ?? win.contentView,
              let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return "error no window" }
        view.cacheDisplay(in: view.bounds, to: rep)
        guard let png = rep.representation(using: .png, properties: [:]) else { return "error encode" }
        let url = URL(fileURLWithPath: (path as NSString).expandingTildeInPath)
        do { try png.write(to: url) } catch { return "error \(error.localizedDescription)" }
        return "ok \(rep.pixelsWide)x\(rep.pixelsHigh)"
    }

    private static func day(_ d: Date) -> String {
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd"
        return f.string(from: d)
    }
}
#endif
