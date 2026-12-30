#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Saved views beyond their filters (`Shared/SavedViewsUI.swift`), driven through the same calls
/// the menus, buttons and palette make. One verb, `sv <sub> <args>`:
///
///     sv directory [KEY]                    open the Views page (workspace or a team's) and list
///                                           its rows: name|shared with|owner|badges
///     sv picker <query>                     open the quick view picker (O then V) with a query; lists rows
///     sv menu <view>                        what the view's menu offers, in order
///     sv dup <view>                         Duplicate (opens the copy)
///     sv owner <view>|<person>              Change owner
///     sv move <view>|<KEY or workspace>     Move to (a team tab goes last on the new team's tabs)
///     sv move <view>|project:<name>         Move to › Project (the project's last tab)
///     sv move <view>|initiative:<name>      Move to › Initiative
///     sv tab <view>|on|off                  Show next to team tabs / Remove from team tabs
///     sv follow <view>|on|off               Subscribe to view / Unsubscribe
///     sv share <view>|on|off                Share / Make personal
///     sv link [<view>]                      Copy link for a view, or for the list on screen
///                                           (automated runs never touch the clipboard)
///     sv issues-link TNG-1,TNG-4            Copy link to these issues
///     sv summary on|off|assignee|label|project   the summary sidebar (⌘I on a view) and its rows
///     sv summary-pick <row title>           click a summary row (filters the view)
///     sv display                            mine / workspace default / shown, for this page
///     sv display-default | sv display-reset the display panel's Save as default / Reset
///     sv notice                             the link notice over the list, if any
///     sv tabs <KEY>                         a team's pinned view tabs, in order
extension Automation {
    func savedViewsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "sv" else { return nil }
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: sv <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")
        func view(_ name: String) -> SavedView? {
            ws.views.values.first { $0.name.lowercased() == name.lowercased() && $0.kind == .issues }
        }
        func row(_ v: SavedView) -> String {
            var badges: [String] = []
            if !v.shared { badges.append("personal") }
            if v.isTeamTab || v.projectId != nil { badges.append("tab") }
            if ws.isFollowingView(v.id) { badges.append("following") }
            return "\(v.name)|\(ws.scopeName(v))|\(v.ownerId.flatMap { ws.users[$0]?.name } ?? "-")|\(badges.joined(separator: ","))"
        }
        func onOff(_ s: String) -> Bool? { s == "on" ? true : s == "off" ? false : nil }

        switch sub {
        case "directory":
            let team = rest.isEmpty ? nil : ws.team(forKey: rest)
            if !rest.isEmpty, team == nil { return "error unknown team" }
            app.go(.views(team?.id))
            return ws.viewDirectory(team: team?.id).map(row).joined(separator: " ; ")
        case "picker":
            app.palette = .openView
            app.paletteCommand = .type(rest)
            return app.viewPickerItems(rest).map { "\($0.name) (\(ws.scopeName($0)))" }.joined(separator: " ; ")
        case "menu":
            guard let v = view(rest) else { return "error unknown view" }
            let mine = v.ownerId == ws.meId
            var items = v.projectId == nil && v.initiativeId == nil ? ["Edit view…" + (ws.mayEditView(v) ? "" : " (locked)")] : []
            items += ["Duplicate", "Copy link", ws.favorite(.view, v.id) == nil ? "Add to favorites" : "Remove from favorites", ws.isFollowingView(v.id) ? "Unsubscribe" : "Subscribe to view"]
            let lock = ws.teamViewLock(v) != nil ? " (locked)" : ""
            if v.teamId != nil, v.projectId == nil { items.append((v.isTeamTab ? "Remove from team tabs" : "Show next to team tabs") + lock) }
            if mine { items.append("Move to") }
            if (mine || ws.me?.isAdmin == true), v.shared { items.append("Change owner") }
            if mine { items.append("Delete view") }
            return items.joined(separator: ", ")
        case "dup":
            guard let v = view(rest), let id = ws.duplicateView(v.id) else { return "error unknown view" }
            app.go(.view(id))
            return "ok \(ws.views[id]?.name ?? id)"
        case "owner":
            guard f.count == 2, let v = view(f[0]) else { return "error usage: sv owner <view>|<person>" }
            guard let u = ws.sortedUsers.first(where: { $0.name.lowercased() == f[1].lowercased() }) else { return "error unknown person" }
            ws.setViewOwner(v.id, u.id)
            return "ok"
        case "move":
            guard f.count == 2, let v = view(f[0]) else { return "error usage: sv move <view>|<KEY, workspace, project:<name> or initiative:<name>>" }
            if f[1].lowercased() == "workspace" { ws.moveView(v.id, toTeam: nil); return "ok" }
            // The menu's Project and Initiative entries.
            if f[1].lowercased().hasPrefix("project:") {
                let name = String(f[1].dropFirst("project:".count)).lowercased()
                guard let p = ws.sortedProjects.first(where: { $0.name.lowercased() == name }) else { return "error unknown project" }
                ws.moveView(v.id, toProject: p.id)
                return "ok"
            }
            if f[1].lowercased().hasPrefix("initiative:") {
                let name = String(f[1].dropFirst("initiative:".count)).lowercased()
                guard let i = ws.initiatives.values.first(where: { $0.name.lowercased() == name }) else { return "error unknown initiative" }
                ws.moveView(v.id, toInitiative: i.id)
                return "ok"
            }
            guard let t = ws.team(forKey: f[1]) else { return "error unknown team" }
            ws.moveView(v.id, toTeam: t.id)
            return "ok"
        case "personal-tab":
            guard f.count == 2, let v = ws.views.values.first(where: { $0.name == f[0] && ws.canSetPersonalTeamTab($0) }),
                  let on = onOff(f[1]) else { return "error usage: sv personal-tab <view>|on|off" }
            if v.isPersonalTeamTab != on { app.togglePersonalTeamTab(v) }
            return "ok"
        case "tab":
            guard f.count == 2, let v = view(f[0]), let on = onOff(f[1]) else { return "error usage: sv tab <view>|on|off" }
            if let lock = ws.teamViewLock(v) { return "locked \(lock)" }
            ws.setTeamTab(v.id, on)
            return "ok"
        case "share":
            guard f.count == 2, let v = view(f[0]), let on = onOff(f[1]) else { return "error usage: sv share <view>|on|off" }
            ws.updateView(v.id, shared: on)
            return "ok"
        case "follow":
            guard f.count == 2, let v = view(f[0]), let on = onOff(f[1]) else { return "error usage: sv follow <view>|on|off" }
            ws.followView(v.id, on)
            return "ok"
        case "link":
            if rest.isEmpty { return app.copyListLink() ?? "error no list on screen" }
            guard let v = view(rest) else { return "error unknown view" }
            return app.copyViewLink(v.id)
        case "issues-link":
            let ids = rest.split(separator: ",").compactMap { ws.issue(forKey: String($0))?.id }
            return app.copyIssueListLink(ids) ?? "error no such issues"
        case "summary":
            switch rest {
            case "on": app.viewSummaryOpen = true
            case "off": app.viewSummaryOpen = false
            case "": break
            default:
                guard let k = Workspace.SummaryKind(rawValue: rest) else { return "error summary on|off|assignee|label|project" }
                app.viewSummaryKind = k
                app.viewSummaryOpen = true
            }
            guard case .view = app.destination else { return "error open a saved view first" }
            return "open=\(app.viewSummaryOpen) kind=\(app.viewSummaryKind.rawValue) " + ws.summary(app.listedIssues, by: app.viewSummaryKind).map { "\($0.title) \($0.count)" }.joined(separator: ", ")
        case "summary-pick":
            guard let r = ws.summary(app.listedIssues, by: app.viewSummaryKind).first(where: { $0.title.lowercased() == rest.lowercased() }) else { return "error no row '\(rest)'" }
            app.pickSummary(app.viewSummaryKind, r.value)
            return "ok"
        case "display":
            let key = app.viewKey
            func d(_ o: DisplayOptions?) -> String { o.map { "\($0.layout.rawValue)/\($0.grouping.rawValue)/\($0.ordering.rawValue)" } ?? "-" }
            return "key=\(key) mine=\(d(ws.personalDisplay(key))) default=\(d(ws.workspaceDisplay(key))) shown=\(d(app.display)) personal=\(app.displayIsPersonal)"
        case "display-default": app.saveDisplayAsDefault(); return "ok"
        case "display-reset": app.resetDisplay(); return "ok"
        case "notice": return app.linkNotice ?? "none"
        case "tabs":
            guard let t = ws.team(forKey: rest) else { return "error unknown team" }
            return ws.teamTabs(t.id).map { "\($0.name)(\($0.sortOrder ?? 0))" }.joined(separator: ",")
        default: return "error unknown sv command '\(sub)'"
        }
    }
}
#endif
