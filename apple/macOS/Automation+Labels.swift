#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Labels, driven through the same calls the settings page, label page, menus and picker make.
/// One verb, `label <sub> <args>`. A label is named by its path ("Bug", "Area/iOS"), with
/// "@KEY" for a team's label or "@ws" for the workspace's ("Bug@TNG").
///
///     label settings                              open Settings › Labels
///     label search <text>|-   label all-teams on|off   the page's search and toggle
///     label new <name or Group/Name>|<KEY or ->   the page's "New label" row (Create)
///     label new-group <name>|<KEY or ->           the page's "New group" row
///     label edit <label>|-                        open a label's details under the list
///     label rename <label>|<name>   label color <label>|<#hex>   label describe <label>|<text or ->
///     label single <group>|on|off   label parent <label>|<group or ->   label convert <label>
///     label select <label,label>|none             tick rows for bulk actions
///     label merge <target>   label move <KEY or ->   label group <group or ->   label archive on|off
///     label delete   label delete-confirm         the bulk bar's Delete, then the dialog's Delete
///     label promote <name>                        "Make workspace label" for same-named team labels
///     label list                                  the settings rows as shown
///     label open <label>   label team-tab <KEY>|all   label visible   the label page
///     label menu <ISSUE-ID>                       the issue's labels menu, as offered
///     label apply <ISSUE-ID>|<label>              click a label in that menu
///     label picker <ISSUE-ID>                     the menu's "New label…" (then palette-type / palette-pick)
///     label pick-preview <ISSUE-ID>|<text>        what typing <text> in the picker would do
///     label tooltip <ISSUE-ID>                    hover text of the label chips on the issue's row
///     label issue <ISSUE-ID>                      the issue's labels
///     label filter-options                        the filter menu's label options, in order
///     label error                                 the last refusal shown on the page
///     label row-menu <label>                      what the row's context menu offers (for the ticked rows too)
///     label row-action <label>|convert|archive|delete|move <KEY or ->|merge <label>   pick it
///     label team-open <KEY>                       a team's settings, scrolled to its Labels section
///     label team-section <KEY>                    that section's rows: own, then inherited (read-only)
///     label team-new <KEY>                        the section's "New label" (the settings row, in that team)
///     label help-texts <text>                     hover help containing <text> in the window's accessibility tree
///     label offered <label,label>                 what the page offers for them (Jira components lock Group and Delete)
extension Automation {
    func labelsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "label" else { return nil }
        let ws = app.workspace
        let ui = app.labelUI
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: label <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")

        func team(_ key: String) -> String?? {
            if key == "-" || key.lowercased() == "ws" { return .some(nil) }
            guard let t = ws.team(forKey: key.uppercased()) else { return nil }
            return .some(t.id)
        }
        func label(_ s: String) -> TangentKit.Label? {
            let parts = s.components(separatedBy: "@")
            let path = parts[0].trimmingCharacters(in: .whitespaces).lowercased()
            let scope: String?? = parts.count > 1 ? team(parts[1]) : nil
            let found = ws.labels.values.filter { l in
                (l.isGroup ? l.name.lowercased() : ws.labelPath(l).lowercased()) == path && (scope == nil || l.teamId == scope!)
            }
            return found.sorted { ($0.teamId == nil ? 0 : 1, $0.id) < ($1.teamId == nil ? 0 : 1, $1.id) }.first
        }
        func issue(_ ident: String) -> Issue? { ws.issues.values.first { ws.identifier($0).lowercased() == ident.lowercased() } }
        func describe(_ l: TangentKit.Label) -> String {
            let scope = l.teamId.flatMap { ws.teams[$0]?.key } ?? "ws"
            let last = ui.lastUsed(l.id, ws).map { ISO8601DateFormatter().string(from: $0) } ?? "-"
            var s = "\(l.isGroup ? l.name + "/" : ws.labelPath(l))@\(scope) issues=\(ui.issueCount(l.id, ws)) last=\(last)"
            let refs = ws.labelReferences(l.id, intake: ui.intake)
            if !refs.isEmpty { s += " rules=[\(refs.joined(separator: "; "))]" }
            if l.isGroup { s += " labels=\(ws.labels(inGroup: l.id).count)\(l.exclusive ? " single" : "")" }
            if let d = l.description { s += " desc=\"\(d)\"" }
            if l.isArchived { s += " archived" }
            return s
        }
        func settle() async { try? await Task.sleep(for: .milliseconds(400)) }

        switch sub {
        case "settings":
            app.go(.settings(.labels))
            await ui.refresh(app)
            return "ok"
        case "search":
            ui.query = rest == "-" ? "" : rest
            return "ok"
        case "all-teams":
            ui.allTeams = rest == "on"
            return "ok"
        case "new", "new-group":
            guard f.count == 2, let scope = team(f[1]) else { return "error usage: label \(sub) <name>|<KEY or ->" }
            if sub == "new-group" {
                if let p = Workspace.labelNameProblem(f[0]) { return "refused \(p)" }
                ui.editing = ws.createLabel(name: f[0], teamId: scope, isGroup: true, exclusive: true)
            } else {
                switch ws.labelPick(f[0], teamId: scope) {
                case .invalid(let p)?: return "refused \(p)"
                case .existing(let id)?: return "refused “\(ws.labels[id].map(ws.labelPath) ?? f[0])” already exists"
                case nil: return "refused no name"
                default: ui.editing = ws.createLabelFromPicker(f[0], teamId: scope, applyTo: [])
                }
            }
            await settle()
            return ws.lastError.map { "refused-by-server \($0)" } ?? "ok"
        case "offered":
            await JiraUI.shared.load(app)
            let ids = rest.split(separator: ",").compactMap { label(String($0))?.id }
            let a = JiraRules.labelActions(ids, components: JiraUI.shared.overview?.componentLabelIds ?? [])
            return "group=\(a.group) delete=\(a.delete) rename=\(a.rename) move=\(a.move) components=\(ids.filter { JiraUI.shared.overview?.componentLabelIds.contains($0) == true }.count)"
        case "edit":
            if rest == "-" { ui.editing = nil; return "ok" }
            guard let l = label(rest) else { return "error unknown label" }
            ui.editing = l.id
            // Bring the details into view, as a click on the row leaves them under the list.
            try? await Task.sleep(for: .milliseconds(300))
            app.settingsScrollTarget = "label-editor"
            return "ok"
        case "rename", "color", "describe", "single", "parent":
            guard f.count == 2, let l = label(f[0]) else { return "error usage: label \(sub) <label>|<value>" }
            ws.lastError = nil
            switch sub {
            case "rename":
                if let p = Workspace.labelNameProblem(f[1]) { return "refused \(p)" }
                ws.updateLabel(l.id, ["name": .string(f[1])])
            case "color": ws.updateLabel(l.id, ["color": .string(f[1])])
            case "describe": ws.updateLabel(l.id, ["description": f[1] == "-" ? .null : .string(f[1])])
            case "single": ws.updateLabel(l.id, ["exclusive": .bool(f[1] == "on")])
            default:
                if f[1] == "-" { ws.updateLabel(l.id, ["parent_id": .null]) }
                else if let g = label(f[1]), g.isGroup { ws.updateLabel(l.id, ["parent_id": .string(g.id)]) }
                else { return "error unknown group" }
            }
            await settle()
            return ws.lastError.map { "refused-by-server \($0)" } ?? "ok"
        case "convert":
            guard let l = label(rest) else { return "error unknown label" }
            ws.lastError = nil
            ws.updateLabel(l.id, ["is_group": .bool(true)])
            await settle()
            return ws.lastError.map { "refused-by-server \($0)" } ?? "ok"
        case "select":
            if rest == "none" { ui.selection = []; return "ok" }
            let ids = rest.components(separatedBy: ",").map { label($0)?.id }
            guard !ids.contains(nil) else { return "error unknown label" }
            ui.selection = Set(ids.compactMap { $0 })
            return "ok"
        case "merge", "move", "group", "archive", "delete-confirm":
            let ids = Array(ui.selection)
            guard !ids.isEmpty else { return "error nothing selected" }
            ws.lastError = nil
            ui.notice = nil
            switch sub {
            case "merge":
                guard let t = label(rest) else { return "error unknown label" }
                if let teamId = t.teamId, let p = ws.moveProblem(ids, toTeam: teamId) { ui.notice = "Cannot merge into a team label: \(p)."; return "refused \(p)" }
                ws.mergeLabels(ids, into: t.id)
            case "move":
                guard let scope = team(rest) else { return "error unknown team" }
                if let p = ws.moveProblem(ids, toTeam: scope) { ui.notice = "Cannot move: \(p)."; return "refused \(p)" }
                ws.moveLabels(ids, toTeam: scope)
            case "group":
                let g = rest == "-" ? nil : label(rest)
                if rest != "-" && g?.isGroup != true { return "error unknown group" }
                // The same checks as the bulk Group action (scope, the 250-label limit).
                if let p = ws.setLabelsParent(ids, g?.id) { ui.notice = p; return "refused \(p)" }
            case "archive": ws.setLabelsArchived(ids, rest == "on")
            default:
                ws.deleteLabels(ids)
                ui.confirmDelete = false
                ui.editing = nil
            }
            ui.selection = []
            await settle()
            return ws.lastError.map { "refused-by-server \($0)" } ?? "ok"
        case "delete":
            guard !ui.selection.isEmpty else { return "error nothing selected" }
            ui.confirmDelete = true
            return "ok"
        case "promote":
            guard let set = ws.promotableLabels.first(where: { ws.labels[$0[0]]?.name.lowercased() == rest.lowercased() }) else { return "error nothing to promote" }
            ws.lastError = nil
            ws.promoteLabels(set)
            await settle()
            return ws.lastError.map { "refused-by-server \($0)" } ?? "ok"
        case "list":
            await ui.refresh(app)
            let shown = ws.labels.values.filter { ui.allTeams || $0.teamId == nil }
            let q = ui.query.lowercased()
            return shown.filter { q.isEmpty || $0.name.lowercased().contains(q) || ws.labels(inGroup: $0.id).contains { $0.name.lowercased().contains(q) } }
                .sorted { ($0.isGroup ? $0.name : ws.labelPath($0)).lowercased() < ($1.isGroup ? $1.name : ws.labelPath($1)).lowercased() }
                .map(describe).joined(separator: "\n")
        case "open":
            guard let l = label(rest) else { return "error unknown label" }
            app.go(.label(l.id))
            return "ok"
        case "team-tab":
            guard case .label(let id) = app.destination else { return "error not on a label page" }
            if rest == "all" { ui.teamTab[id] = nil; return "ok" }
            guard let t = ws.team(forKey: rest.uppercased()) else { return "error unknown team" }
            ui.teamTab[id] = t.id
            return "ok"
        case "visible":
            return app.sections.flatMap(\.issues).map { ws.identifier($0) }.joined(separator: ",")
        case "menu":
            guard let i = issue(rest) else { return "error unknown issue" }
            let usable = ws.applicableLabels(teams: [i.teamId])
            return usable.map { l in "\(i.labelIds.contains(l.id) ? "[x] " : "")\(ws.labelPath(l))@\(l.teamId.flatMap { ws.teams[$0]?.key } ?? "ws")\(l.parentId.flatMap { ws.labels[$0] }?.exclusive == true ? " (pick one)" : "")" }
                .joined(separator: "\n")
        case "apply":
            guard f.count == 2, let i = issue(f[0]), let l = label(f[1]) else { return "error usage: label apply <ISSUE-ID>|<label>" }
            ws.lastError = nil
            ws.toggleLabel([i.id], l.id)
            await settle()
            return ws.lastError.map { "refused-by-server \($0)" } ?? "ok"
        case "picker":
            guard let i = issue(rest) else { return "error unknown issue" }
            app.palette = .labels([i.id])
            return "ok"
        case "pick-preview":
            guard f.count == 2, let i = issue(f[0]) else { return "error usage: label pick-preview <ISSUE-ID>|<text>" }
            switch ws.labelPick(f[1], teamId: i.teamId) {
            case .existing(let id)?: return "existing \(ws.labels[id].map(ws.labelPath) ?? id)"
            case .create(let name, let g, let ng, let t)?:
                return "create \(name) group=\(g.flatMap { ws.labels[$0]?.name } ?? ng.map { "new:" + $0 } ?? "-") scope=\(t.flatMap { ws.teams[$0]?.key } ?? "ws")"
            case .invalid(let p)?: return "invalid \(p)"
            case nil: return "none"
            }
        case "tooltip":
            guard let i = issue(rest) else { return "error unknown issue" }
            return IssueRowModel(issue: i, in: ws).labels.map { $0.tip ?? $0.name }.joined(separator: "\n")
        case "issue":
            guard let i = issue(rest) else { return "error unknown issue" }
            return i.labelIds.compactMap { ws.labels[$0] }.map { "\(ws.labelPath($0))@\($0.teamId.flatMap { ws.teams[$0]?.key } ?? "ws")" }.joined(separator: ",")
        case "filter-options":
            return app.filterOptions(.label).map(\.title).joined(separator: ",")
        case "error":
            return ui.notice ?? ws.lastError ?? "-"
        case "row-menu":
            guard let l = label(rest) else { return "error unknown label" }
            await JiraUI.shared.load(app)
            let o = LabelRowMenu.offers(app, l)
            let items = ["Open issues"] + [(o.convert, "Convert to group"), (o.move, "Move to ›"), (o.merge, "Merge into ›"), (o.archive, l.isArchived ? "Unarchive" : "Archive"), (o.delete, "Delete…")].filter(\.0).map(\.1)
            return "targets=\(o.ids.count) " + items.joined(separator: ",")
        case "row-action":
            let g = rest.split(separator: "|", maxSplits: 1).map(String.init)
            guard g.count == 2, let l = label(g[0]) else { return "error usage: label row-action <label>|<action>" }
            await JiraUI.shared.load(app)
            let o = LabelRowMenu.offers(app, l)
            let act = g[1].split(separator: " ", maxSplits: 1).map(String.init)
            ws.lastError = nil
            ui.notice = nil
            switch act[0] {
            case "convert" where o.convert: ws.updateLabel(l.id, ["is_group": .bool(true)])
            case "archive" where o.archive: ws.setLabelsArchived(o.ids, !l.isArchived); ui.selection = []
            case "delete" where o.delete: ui.selection = Set(o.ids); ui.confirmDelete = true; return "ok confirm"
            case "move" where o.move:
                guard act.count == 2, let scope = team(act[1]) else { return "error unknown team" }
                LabelRowMenu.move(app, o.ids, to: scope)
            case "merge" where o.merge:
                guard act.count == 2, let t = label(act[1]) else { return "error unknown label" }
                LabelRowMenu.merge(app, o.plain, into: t)
            default: return "error not offered"
            }
            await settle()
            return ui.notice.map { "refused \($0)" } ?? ws.lastError.map { "refused-by-server \($0)" } ?? "ok"
        case "team-open":
            guard let t = ws.team(forKey: rest.uppercased()) else { return "error unknown team" }
            app.go(.settings(.team(t.id)))
            try? await Task.sleep(for: .milliseconds(300))
            app.settingsScrollTarget = "labels"
            return "ok"
        case "team-section":
            guard let t = ws.team(forKey: rest.uppercased()) else { return "error unknown team" }
            let list = ws.teamLabelList(t.id)
            var lines = list.own.map { "own \($0.isGroup ? $0.name + "/" : ws.labelPath($0)) editable=\(ws.mayEditLabel($0.id, from: t.id))" }
            for block in list.inherited {
                let key = ws.teams[block.teamId]?.key ?? "?"
                lines += block.labels.map { "from \(key) \($0.isGroup ? $0.name + "/" : ws.labelPath($0)) editable=\(ws.mayEditLabel($0.id, from: t.id))" }
            }
            return lines.isEmpty ? "-" : lines.joined(separator: "\n")
        case "help-texts":
            // The hover help SwiftUI's `.help` attaches, read from the window's accessibility
            // tree in process (AppKit shows the same string as the tooltip on hover). Only
            // strings containing <text> are listed, each with how many elements carry it and their role.
            guard let root = (NSApp.mainWindow ?? NSApp.windows.first { $0.isVisible && $0.contentView != nil })?.contentView else { return "error no window" }
            var seen: [String] = []
            var counts: [String: Int] = [:]
            // Through Objective-C getters: NSView, NSAccessibilityElement and SwiftUI's own
            // elements all answer these, and Swift sees them under clashing names.
            func get(_ o: NSObject, _ key: String) -> Any? { o.responds(to: NSSelectorFromString(key)) ? o.value(forKey: key) : nil }
            func walk(_ e: Any, _ depth: Int) {
                guard depth < 60, let o = e as? NSObject else { return }
                if let h = get(o, "accessibilityHelp") as? String, h.localizedCaseInsensitiveContains(rest) {
                    let role = (get(o, "accessibilityRole") as? String) ?? "?"
                    let line = "\(role) \(h.replacingOccurrences(of: "\n", with: " | "))"
                    if !seen.contains(line) { seen.append(line) }
                    counts[line, default: 0] += 1
                }
                for c in (get(o, "accessibilityChildren") as? [Any]) ?? [] { walk(c, depth + 1) }
            }
            walk(root, 0)
            return seen.isEmpty ? "-" : seen.map { "\(counts[$0] ?? 1)x \($0)" }.joined(separator: "\n")
        case "team-new":
            guard let t = ws.team(forKey: rest.uppercased()) else { return "error unknown team" }
            ui.creatingTeam = t.id; ui.creating = .label; ui.notice = nil
            app.go(.settings(.labels))
            return "ok"
        default:
            return "error unknown label command"
        }
    }
}
#endif
