#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Readouts for the desktop look pass, area "work".
/// Menus are not in `selfshot` captures, so they are read out as text:
///
///     lw row-menu <ID>        the list row's right-click menu for that issue (or the selection holding it):
///                             "Status… [S] ·icon | … | -" (a dash is a separator)
///     lw card-menu <ID>       the board card's menu entries, from the same model
///     lw row-menu-run <ID>|<title>   run one item of the row menu, as a click on it does
extension Automation {
    func lookWorkVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "lw" else { return nil }
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: lw row-menu|card-menu|row-menu-run" }
        let rest = words.count > 1 ? words[1] : ""
        func issue(_ ident: String) -> String? {
            ws.issues.values.first { ws.identifier($0).lowercased() == ident.trimmingCharacters(in: .whitespaces).lowercased() }?.id
        }
        switch sub {
        case "row-menu":
            guard let id = issue(rest) else { return "error unknown issue" }
            return IssueRowMenu.readout(IssueRowMenu.make(app, targets: app.contextTargets(id)))
        case "card-menu":
            guard let id = issue(rest) else { return "error unknown issue" }
            return app.issueMenuEntries(app.contextTargets(id)).map { e in
                e.map { "\($0.title)\($0.shortcut.map { " [\($0)]" } ?? "")" } ?? "-"
            }.joined(separator: " | ")
        case "row-menu-run":
            let p = rest.split(separator: "|", maxSplits: 1).map(String.init)
            guard p.count == 2, let id = issue(p[0]) else { return "error usage: lw row-menu-run <ID>|<title>" }
            let menu = IssueRowMenu.make(app, targets: app.contextTargets(id))
            guard let item = menu.items.first(where: { $0.title == p[1] }), let t = item.representedObject as? MenuTarget else { return "error no item '\(p[1])'" }
            t.fire(item)
            try? await Task.sleep(for: .milliseconds(150))
            return "ok palette=\(app.palette.map { "\($0)" }?.prefix(40) ?? "-") copied=\(app.lastCopied ?? "-")"
        default:
            return "error unknown lw command '\(sub)'"
        }
    }
}
#endif
