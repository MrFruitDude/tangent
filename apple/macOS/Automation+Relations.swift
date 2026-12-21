#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Relations and the sub-issue tree, driven through the same calls the views make. One verb,
/// `rel <sub> <args>` (issues by identifier, lists comma-separated):
///
///     rel open <ID>                         open an issue (a row click)
///     rel issue <ID>                        status, parent, project, priority, assignee, labels, cycle
///     rel relations <ID>                    the issue's relations as the Relations section groups them
///     rel row <ID>                          what its list row draws: flag colour, blocked, blocking
///     rel sidebar <ID>                      the sidebar flag text
///     rel banner <ID>                       the duplicate banner's target
///     rel relate <ID>|blockedBy|blocking|related|duplicateOf|<OTHER>   the "+" menu's palette pick
///     rel unrelate <ID>|<OTHER>             remove a Related link with the row's × action
///     rel describe <ID>|<markdown>          the description editor's save
///     rel comment <ID>|<markdown>           post a comment
///     rel state <ID>|<status name>          the status menu
///     rel new-related <ID>                  Relations "+" › New related issue
///     rel sub <ID>                          "Add sub-issue" (opens the composer)
///     rel draft                             the composer's fields and its button title
///     rel paste <text>                      put text in the composer's title as a paste does (`\n` for new lines)
///     rel create-more on|off  rel keep on|off   the composer's footer switches
///     rel type-title <text>                 insert text into the focused title field's editor, the way
///                                           typing or a paste does (`\n` for line breaks); no key events
///     rel return                            send the focused field editor the command Return sends
///                                           (insertNewline:), as AppKit does for the Return key; no key event
///     rel dup <ID>[|children]               palette: Duplicate issue (with sub-issues)
///     rel attach <PARENT>|<ID,ID>           palette "Add existing issues as sub-issues…": pick each
///     rel detach <ID,ID>                    a sub-issue row's "Remove from parent"
///     rel promote <ID>                      palette: Convert to project
///     rel sublist <ID>                      the sub-issue list as shown, and how many finished are hidden
///     rel subopts hide on|off | order <manual|status|priority|updated|created> | field <name> on|off
///     rel legacy-subopts <json>             save sub-issue settings in this device's UserDefaults the way
///                                           builds before the synced row did, then run the move into the
///                                           synced row (what the sub-issue section does once sync is live)
///     rel sync <KEY>|parent|children|on|off Team settings › Sub-issues
///     rel settings-scroll                   scroll team settings to Sub-issues
extension Automation {
    func relationsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "rel" else { return nil }
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: rel <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")
        func issue(_ ident: String) -> Issue? {
            ws.issues.values.first { ws.identifier($0).lowercased() == ident.trimmingCharacters(in: .whitespaces).lowercased() }
        }
        func ident(_ id: String?) -> String { id.flatMap { ws.issues[$0] }.map { ws.identifier($0) } ?? "-" }
        func on(_ s: String) -> Bool { s.lowercased() == "on" || s.lowercased() == "true" }
        func settle() async { try? await Task.sleep(for: .milliseconds(250)) }

        switch sub {
        case "open":
            guard let i = issue(rest) else { return "error unknown issue" }
            app.open(i.id)
            await settle()
            return "ok"
        case "issue":
            guard let i = issue(rest) else { return "error unknown issue" }
            let labels = i.labelIds.compactMap { ws.labels[$0]?.name }.joined(separator: ",")
            return "state=\(ws.states[i.stateId]?.name ?? "-") parent=\(ident(i.parentId)) project=\(i.projectId.flatMap { ws.projects[$0]?.name } ?? "-") "
                + "priority=\(i.priority.title) assignee=\(i.assigneeId.flatMap { ws.users[$0]?.name } ?? "-") labels=\(labels.isEmpty ? "-" : labels) "
                + "cycle=\(i.cycleId.flatMap { ws.cycles[$0]?.displayName } ?? "-")"
        case "relations":
            guard let i = issue(rest) else { return "error unknown issue" }
            let l = ws.links(of: i.id)
            let groups: [(String, [IssueRelation])] = [("blocked-by", l.blockedBy), ("blocking", l.blocking), ("related", l.related),
                                                      ("duplicate-of", l.duplicateOf), ("duplicated-by", l.duplicates)]
            return groups.filter { !$0.1.isEmpty }.map { name, rels in
                "\(name): " + rels.compactMap { ws.other($0, from: i.id) }.map { ws.identifier($0) }.joined(separator: ",")
            }.joined(separator: " | ").ifEmpty("none")
        case "row":
            guard let i = issue(rest) else { return "error unknown issue" }
            let m = IssueRowModel(issue: i, in: ws)
            return "flag=\(m.flagColor ?? "-") blocked=\(m.blocked) blocking=\(m.blocking)"
        case "sidebar":
            guard let i = issue(rest) else { return "error unknown issue" }
            let flags = ws.relationFlags
            let l = ws.links(of: i.id)
            let open = { (x: Issue?) in x.map { ws.states[$0.stateId]?.type.isClosed == false } ?? false }
            let by = l.blockedBy.compactMap { ws.issues[$0.issueId] }.filter { open($0) }.map { ws.identifier($0) }
            let blocking = flags.blocking.contains(i.id) ? l.blocking.compactMap { ws.issues[$0.relatedIssueId] }.filter { open($0) }.map { ws.identifier($0) } : []
            return [by.isEmpty ? nil : "Blocked by " + by.joined(separator: ","), blocking.isEmpty ? nil : "Blocking " + blocking.joined(separator: ",")]
                .compactMap { $0 }.joined(separator: " | ").ifEmpty("none")
        case "banner":
            guard let i = issue(rest) else { return "error unknown issue" }
            return ws.canonical(of: i.id).map { "Duplicate of \(ws.identifier($0)) \($0.title)" } ?? "none"
        case "relate":
            guard f.count == 3, let i = issue(f[0]), let kind = RelationPick(rawValue: f[1]), let other = issue(f[2]) else {
                return "error usage: rel relate <ID>|blockedBy|blocking|related|duplicateOf|<OTHER>"
            }
            return kind.add(ws, issue: i.id, other: other.id) == nil ? "error already related" : "ok"
        case "unrelate":
            guard f.count == 2, let i = issue(f[0]), let other = issue(f[1]),
                  let relation = ws.links(of: i.id).related.first(where: { ws.other($0, from: i.id)?.id == other.id })
            else { return "error no such related link" }
            ws.removeRelation(relation.id)
            return "ok"
        case "describe":
            guard f.count >= 2, let i = issue(f[0]) else { return "error usage: rel describe <ID>|<markdown>" }
            ws.updateIssues([i.id], ["description": .string(f.dropFirst().joined(separator: "|"))])
            return "ok"
        case "comment":
            guard f.count >= 2, let i = issue(f[0]) else { return "error usage: rel comment <ID>|<markdown>" }
            ws.addComment(issueId: i.id, body: f.dropFirst().joined(separator: "|"))
            return "ok"
        case "state":
            guard f.count == 2, let i = issue(f[0]), let st = ws.teamStates(i.teamId).first(where: { $0.name.lowercased() == f[1].lowercased() }) else {
                return "error usage: rel state <ID>|<status name>"
            }
            ws.setState([i.id], st.id)
            return "ok"
        case "new-related":
            guard let i = issue(rest) else { return "error unknown issue" }
            app.startRelatedIssue(of: i.id)
            await settle()
            return "ok"
        case "sub":
            guard let i = issue(rest) else { return "error unknown issue" }
            app.startSubIssue(of: i.id)
            await settle()
            return "ok"
        case "draft":
            guard let d = app.newIssue else { return "none" }
            return "team=\(ws.teams[d.teamId]?.key ?? "-") parent=\(ident(d.parentId)) related=\(ident(d.relatedTo)) priority=\(d.priority.title) "
                + "assignee=\(d.assigneeId.flatMap { ws.users[$0]?.name } ?? "-") project=\(d.projectId.flatMap { ws.projects[$0]?.name } ?? "-") "
                + "cycle=\(d.cycleId.flatMap { ws.cycles[$0]?.displayName } ?? "-") labels=\(d.labelIds.count) "
                + "createMore=\(d.createMore) keep=\(d.reuseValues) created=\(d.created) button=\"\(ComposerCreateMore.buttonTitle(d))\""
        case "paste":
            guard app.newIssue != nil else { return "error no new-issue dialog" }
            app.newIssue?.title = rest.replacingOccurrences(of: "\\n", with: "\n")
            await settle()
            return "ok"
        case "type-title", "return":
            guard app.newIssue != nil else { return "error no new-issue dialog" }
            guard let editor = NSApp.windows.lazy.compactMap({ $0.firstResponder as? NSTextView }).first, editor.isFieldEditor else {
                return "error no focused text field"
            }
            if sub == "return" {
                editor.doCommand(by: #selector(NSResponder.insertNewline(_:)))
            } else {
                editor.insertText(rest.replacingOccurrences(of: "\\n", with: "\n"), replacementRange: editor.selectedRange())
            }
            await settle()
            guard let d = app.newIssue else { return "ok closed" }
            return "ok title=\"\(d.title.replacingOccurrences(of: "\n", with: "\\n"))\" created=\(d.created)"
        case "create-more":
            guard app.newIssue != nil else { return "error no new-issue dialog" }
            app.newIssue?.createMore = on(rest)
            return "ok"
        case "keep":
            guard app.newIssue != nil else { return "error no new-issue dialog" }
            app.newIssue?.reuseValues = on(rest)
            return "ok"
        case "dup", "promote":
            guard let i = issue(f[0]) else { return "error unknown issue" }
            let want = sub == "promote" ? "promote-project" : (f.count > 1 && f[1] == "children" ? "duplicate-with-children" : "duplicate-issue")
            guard let item = CommandPalette.hierarchyCommands(app, i.id).first(where: { $0.id == want }) else { return "error command not offered" }
            _ = item.run()
            await settle()
            if sub == "promote", case .project(let p) = app.destination { return "ok project=\(ws.projects[p]?.name ?? "-")" }
            return "ok open=\(ident(app.openIssueId))"
        case "attach":
            guard f.count == 2, let parent = issue(f[0]) else { return "error usage: rel attach <PARENT>|<ID,ID>" }
            app.palette = .attachChildren(parent.id)
            await settle()
            for id in f[1].split(separator: ",").map(String.init) {
                guard let item = CommandPalette.attachItems(app, parent.id).first(where: { $0.subtitle?.lowercased() == id.lowercased() && !$0.checked }) else {
                    return "error \(id) is not offered"
                }
                _ = item.run()
            }
            await settle()
            return "ok children=" + ws.subIssues(of: parent.id).map { ws.identifier($0) }.joined(separator: ",")
        case "detach":
            let ids = rest.split(separator: ",").compactMap { issue(String($0))?.id }
            ws.detachFromParent(ids)
            return "ok"
        case "sublist":
            guard let i = issue(rest) else { return "error unknown issue" }
            let o = app.subIssueOptions
            let l = ws.subIssueList(i.id, o)
            return "shown=" + l.shown.map { ws.identifier($0) }.joined(separator: ",") + " hidden=\(l.hiddenFinished) order=\(o.order.rawValue) fields="
                + o.fields.map(\.rawValue).sorted().joined(separator: ",")
        case "subopts":
            let p = rest.split(separator: " ").map(String.init)
            switch p.first {
            case "hide" where p.count == 2: app.updateSubIssueOptions { $0.hideFinished = on(p[1]) }
            case "order" where p.count == 2:
                guard let o = Workspace.SubIssueListOptions.Order(rawValue: p[1]) else { return "error unknown order" }
                app.updateSubIssueOptions { $0.order = o }
            case "field" where p.count == 3:
                guard let fld = Workspace.SubIssueListOptions.Field(rawValue: p[1]) else { return "error unknown field" }
                app.updateSubIssueOptions { if on(p[2]) { $0.fields.insert(fld) } else { $0.fields.remove(fld) } }
            case "reset": app.updateSubIssueOptions { $0 = .init() }
            default: return "error usage: rel subopts hide on|off | order <o> | field <f> on|off | reset"
            }
            await settle()
            return "ok"
        case "legacy-subopts":
            guard let key = ws.deviceSubIssueListKey() else { return "error not signed in" }
            UserDefaults.standard.set(Data(rest.utf8), forKey: key)
            app.adoptDeviceSubIssueOptions()
            await settle()
            let o = app.subIssueOptions
            return "device=\(UserDefaults.standard.data(forKey: key) == nil ? "gone" : "kept") hide=\(o.hideFinished) order=\(o.order.rawValue) fields="
                + o.fields.map(\.rawValue).sorted().joined(separator: ",")
        case "sync":
            guard f.count == 3, let team = ws.team(forKey: f[0]) else { return "error usage: rel sync <KEY>|parent|children|on|off" }
            if f[1] == "parent" { ws.setSubIssueSync(team: team.id, closeParent: on(f[2])) } else { ws.setSubIssueSync(team: team.id, closeChildren: on(f[2])) }
            return "ok parent=\(ws.teams[team.id]?.autoCloseParent == true) children=\(ws.teams[team.id]?.autoCloseChildren == true)"
        case "settings-scroll":
            app.settingsScrollTarget = "sub-issues"
            await settle()
            return "ok"
        default:
            return "error unknown rel command"
        }
    }
}

private extension String {
    func ifEmpty(_ fallback: String) -> String { isEmpty ? fallback : self }
}
#endif
