#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Saved views, empty groups, list-row label tooltips and the "New label…" prompt, driven through
/// the calls the menus and views make. One verb, `fixlabels <sub> <args>`.
///
///     fixlabels views                         saved views in the replica: name, owner, shared
///     fixlabels view-delete <name>            a view's "Delete view" (header menu when it is open)
///     fixlabels empty-groups on|off           the display panel's "Show empty groups"
///     fixlabels row-tips <ISSUE-ID>           the tooltip areas the visible list row draws (due chip,
///                                             label chips), as the list's own hover card shows them
///                                             (not AppKit tooltips): "x,y,w,h text", read back through
///                                             the row's tooltip callback. VoiceOver reads the same
///                                             texts as the row's accessibility help (see
///                                             `label help-texts <text>`); a last line prints
///                                             that help, the row's role and its accessibility parent.
///     fixlabels team-projects <KEY>           what the team's Projects page lists
///     fixlabels prompt open <ISSUE-ID>|composer   the labels menu's "New label…" prompt
///     fixlabels prompt text <text>            type in the prompt
///     fixlabels prompt create <KEY or ->      the prompt's "Create in KEY" or "Create workspace label"
///     fixlabels prompt state                  open target, typed text, last refusal
///     fixlabels composer-labels               the new-issue composer's labels
extension Automation {
    func fixLabelsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "fixlabels" else { return nil }
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: fixlabels <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        func issue(_ ident: String) -> Issue? { ws.issues.values.first { ws.identifier($0).lowercased() == ident.lowercased() } }

        switch sub {
        case "views":
            return ws.views.values.sorted { $0.name < $1.name }
                .map { "\($0.name) owner=\($0.ownerId.flatMap { ws.users[$0]?.name } ?? "-") \($0.shared ? "shared" : "personal")\($0.ownerId == ws.meId ? " mine" : "")" }
                .joined(separator: "\n")
        case "view-delete":
            guard let v = ws.views.values.first(where: { $0.name.lowercased() == rest.lowercased() }) else { return "error unknown view" }
            guard v.ownerId == ws.meId else { return "refused only the owner can delete a view" }
            ws.lastError = nil
            let open: Bool = if case .view(let id) = app.destination { id == v.id } else { false }
            ws.deleteView(v.id)
            if open { app.go(.views(v.teamId)) }
            try? await Task.sleep(for: .milliseconds(400))
            return ws.lastError.map { "refused-by-server \($0)" } ?? "ok"
        case "empty-groups":
            app.display.showEmptyGroups = rest == "on"
            return "ok"
        case "row-tips":
            guard let i = issue(rest) else { return "error unknown issue" }
            guard let c = IssueTableView.Coordinator.latest, let table = c.table else { return "error no list" }
            guard let row = c.rows.firstIndex(where: { if case .issue(let m) = $0 { m.id == i.id } else { false } }) else { return "error issue not in the list" }
            table.scrollRowToVisible(row)
            table.displayIfNeeded()
            guard let rv = table.rowView(atRow: row, makeIfNecessary: false) as? DrawnRowView else { return "error row not drawn" }
            rv.display()
            let areas = rv.tips.indices.map { n in
                let r = rv.tips[n].0
                let text = rv.view(rv, stringForToolTip: 0, point: CGPoint(x: r.midX, y: r.midY), userData: UnsafeMutableRawPointer(bitPattern: n + 1))
                return "\(Int(r.minX)),\(Int(r.minY)),\(Int(r.width)),\(Int(r.height)) \(text)"
            }
            // What VoiceOver reads for the row: its accessibility help, role and parent.
            let parent = rv.accessibilityParent().map { String(describing: type(of: $0)) } ?? "-"
            return (areas + ["help=\(rv.accessibilityHelp() ?? "-") role=\(rv.accessibilityRole()?.rawValue ?? "-") parent=\(parent)"]).joined(separator: "\n")
        case "team-projects":
            guard let t = ws.team(forKey: rest.uppercased()) else { return "error unknown team" }
            return ws.projects(team: t.id).map(\.name).joined(separator: ",")
        case "prompt":
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            let ui = app.labelUI
            switch p.first ?? "" {
            case "open":
                let target = p.count > 1 ? p[1] : ""
                if target == LabelCreatePrompt.composer {
                    guard app.newIssue != nil else { return "error no new-issue dialog" }
                    ui.promptFor = LabelCreatePrompt.composer
                } else {
                    guard let i = issue(target) else { return "error unknown issue" }
                    ui.promptFor = i.id
                }
                ui.promptText = ""
                ui.promptProblem = nil
                return "ok"
            case "text":
                ui.promptText = p.count > 1 ? p[1] : ""
                return "ok"
            case "create":
                guard let target = ui.promptFor else { return "error no prompt open" }
                let key = p.count > 1 ? p[1] : "-"
                let scope: String? = key == "-" ? nil : ws.team(forKey: key.uppercased())?.id
                if key != "-" && scope == nil { return "error unknown team" }
                ws.lastError = nil
                let id: String?
                if target == LabelCreatePrompt.composer {
                    let current = app.newIssue?.labelIds ?? []
                    id = LabelCreatePrompt.create(app, text: ui.promptText, scope: scope, issueId: nil, labelIds: current) { id in
                        if let now = self.app.newIssue?.labelIds { self.app.newIssue?.labelIds = ws.labelsAfterToggle(now, id) }
                    }
                } else {
                    id = LabelCreatePrompt.create(app, text: ui.promptText, scope: scope, issueId: target, labelIds: ws.issues[target]?.labelIds ?? []) { _ in }
                }
                try? await Task.sleep(for: .milliseconds(400))
                if let e = ws.lastError { return "refused-by-server \(e)" }
                return id.flatMap { ws.labels[$0] }.map { "ok \(ws.labelPath($0))@\($0.teamId.flatMap { ws.teams[$0]?.key } ?? "ws")" } ?? "refused \(ui.promptProblem ?? "-")"
            case "state":
                return "open=\(ui.promptFor ?? "-") text=\(ui.promptText) problem=\(ui.promptProblem ?? "-")"
            default:
                return "error usage: fixlabels prompt open|text|create|state"
            }
        case "composer-labels":
            guard let d = app.newIssue else { return "error no new-issue dialog" }
            return d.labelIds.compactMap { ws.labels[$0] }.map { "\(ws.labelPath($0))@\($0.teamId.flatMap { ws.teams[$0]?.key } ?? "ws")" }.joined(separator: ",")
        default:
            return "error unknown fixlabels command"
        }
    }
}
#endif
