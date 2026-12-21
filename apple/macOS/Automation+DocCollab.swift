#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Live co-editing, version history, authorship, heading links and print (DOC-07, 08, 09, 15,
/// 17), driven through the same calls the page, its menu, the history dialog and the editor's
/// context menu make (DocumentViews.swift, DocumentCollabViews.swift, DocumentPrinter.swift).
/// Pages are named by title. One verb, `collab <sub> <args>`:
///
///     collab type <title>|<text>[|<after>]  open the page and type into its body after <after> (default: the end), as a keyboard would; saves as you type
///     collab wait <title>|<text>           wait (up to 8 s) until the open body editor shows <text> (a co-editor's change arriving)
///     collab state <title>                 revision, whether a write is in flight, the replica's body and the editor's text
///     collab undo <title>                  Edit › Undo (⌘Z's menu action) on the body editor; prints whether it could undo and the text
///     collab history <title>               the page menu's "Version history"; prints the versions (newest first)
///     collab pick <n>                      pick version n in the open history (1 = newest)
///     collab restore                       the dialog's "Restore this version"
///     collab close                         close the history dialog
///     collab authorship <title>|on|off     the page menu's "Show authorship" / "Hide authorship"; prints who wrote what
///     collab headings <title>              the page's headings and their anchors
///     collab copylink <title>|<n>          the page menu's "Copy link to section" › heading n; prints the link (never the clipboard)
///     collab headlink <title>|<n>          the body editor's context menu "Copy link to heading" on heading n
///     collab hover <title>|<n>             the pointer over heading n: its link button shows in the margin
///     collab gutter                        click that margin button ("Copy link to heading"); prints the link
///     collab open <tangent link>           open a link, as clicking it would; prints the selected line in the body editor
///     collab print <title>|<pdf path>      print the page to a PDF file (the print path without the panel); prints the page count
extension Automation {
    func docCollabVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "collab" else { return nil }
        let ws = app.workspace
        let ui = DocumentCollabUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: collab <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")

        func page(_ title: String) -> TangentKit.Document? {
            ws.documents.values.filter { $0.title.lowercased() == title.lowercased() || $0.id == title }.sorted { $0.createdAt < $1.createdAt }.first
        }
        func editor() -> MarkdownEditorController? { MarkdownEditorController.named(DocumentPage.bodyEditor) }
        func open(_ d: TangentKit.Document) async {
            if app.destination != .document(d.id) {
                app.go(.document(d.id))
                try? await Task.sleep(for: .milliseconds(400))
            }
        }
        func name(_ id: String?) -> String { id.flatMap { ws.users[$0]?.name } ?? "Tangent" }

        switch sub {
        case "type":
            guard let d = page(f[0]), f.count >= 2 else { return "error usage: collab type <title>|<text>[|<after>]" }
            await open(d)
            guard let c = editor(), let v = c.view else { return "error no body editor" }
            let ns = v.markdown as NSString
            var at = ns.length
            if f.count > 2, !f[2].isEmpty {
                let r = ns.range(of: f[2].replacingOccurrences(of: "\\n", with: "\n"))
                guard r.location != NSNotFound else { return "error no '\(f[2])' in the body" }
                at = NSMaxRange(r)
            }
            c.focus()
            c.select(NSRange(location: at, length: 0))
            c.type(f[1].replacingOccurrences(of: "\\n", with: "\n"))
            try? await Task.sleep(for: .milliseconds(900))  // the editor saves 450 ms after the last keystroke
            return "ok editor: \(c.text.replacingOccurrences(of: "\n", with: "\\n"))"
        case "wait":
            guard let d = page(f[0]), f.count >= 2 else { return "error usage: collab wait <title>|<text>" }
            await open(d)
            for _ in 0..<40 {
                if let c = editor(), c.text.contains(f[1]) { return "ok editor: \(c.text.replacingOccurrences(of: "\n", with: "\\n"))" }
                try? await Task.sleep(for: .milliseconds(200))
            }
            return "error timed out; editor: \(editor()?.text ?? "-")"
        case "state":
            guard let d = page(f[0]) else { return "error no page" }
            return "revision \(d.revision) pending \(ws.hasPendingBody(d.id))\nbody: \(d.body.replacingOccurrences(of: "\n", with: "\\n"))\neditor: \((editor()?.text ?? "-").replacingOccurrences(of: "\n", with: "\\n"))"
        case "undo":
            guard let d = page(f[0]) else { return "error no page" }
            await open(d)
            guard let c = editor(), let tv = c.view as? MarkdownNSTextView else { return "error no body editor" }
            c.focus()
            let could = tv.undoManager?.canUndo ?? false
            // What Edit › Undo (⌘Z) ends in: the editor's undo manager undoes its last step. (The
            // menu's `undo:` action itself can't be sent: the app is never key while automated.)
            tv.undoManager?.undo()
            try? await Task.sleep(for: .milliseconds(900))
            return "ok could-undo \(could) reach \(tv.undoGuard.reach) editor: \(c.text.replacingOccurrences(of: "\n", with: "\\n"))"
        case "history":
            guard let d = page(f[0]) else { return "error no page" }
            await open(d)
            ui.openHistory(app, d.id)
            for _ in 0..<40 where !ui.historyLoaded { try? await Task.sleep(for: .milliseconds(100)) }
            if let e = ui.historyError { return "error \(e)" }
            return ui.versions.enumerated().map { i, v in
                "\(i + 1). \(name(v.actorId)) (\(v.actorKind.rawValue)) rev \(v.revision)" + (v.current ? " [current]" : "")
                    + (v.restoredFrom.map { " [restored \($0)]" } ?? "") + ": " + v.body.replacingOccurrences(of: "\n", with: "\\n").prefix(60)
            }.joined(separator: "\n")
        case "pick":
            guard let n = Int(rest), ui.versions.indices.contains(n - 1) else { return "error no version \(rest)" }
            ui.versionIndex = n - 1
            return "picked rev \(ui.versions[n - 1].revision)"
        case "restore":
            guard let v = ui.restorePicked(app) else { return "error nothing to restore (the current version, or no dialog)" }
            try? await Task.sleep(for: .milliseconds(800))
            return "restored rev \(v.revision)"
        case "close":
            ui.historyFor = nil
            return "ok"
        case "authorship":
            guard let d = page(f[0]) else { return "error no page" }
            await open(d)
            let want = f.count < 2 || f[1] != "off"
            if ui.authorshipOn.contains(d.id) != want { ui.toggleAuthorship(app, d.id) }
            guard want else { return "off" }
            for _ in 0..<40 where ui.authorship[d.id] == nil { try? await Task.sleep(for: .milliseconds(100)) }
            await ui.refreshAuthorship(app, d.id)
            guard let a = ui.authorship[d.id] else { return "error no authorship" }
            let body = d.body as NSString
            let tints = editor()?.tints.count ?? 0
            return "tints \(tints)\n" + a.spans.map { s in
                "\(name(s.actorId)) (\(s.actorKind.rawValue)): \(body.substring(with: NSRange(location: s.start, length: min(s.length, body.length - s.start))).replacingOccurrences(of: "\n", with: "\\n"))"
            }.joined(separator: "\n")
        case "headings":
            guard let d = page(f[0]) else { return "error no page" }
            return DocumentOutline.headings(in: d.body).enumerated().map { "\($0.offset + 1). \(String(repeating: "#", count: $0.element.level)) \($0.element.title) → #\($0.element.slug)" }.joined(separator: "\n")
        case "copylink", "headlink":
            guard let d = page(f[0]), f.count == 2, let n = Int(f[1]) else { return "error usage: collab \(sub) <title>|<n>" }
            let hs = DocumentOutline.headings(in: d.body)
            guard hs.indices.contains(n - 1) else { return "error no heading \(n)" }
            if sub == "copylink" {
                app.copy(DocumentOutline.link(document: d.id, heading: hs[n - 1]))
            } else {
                await open(d)
                guard let link = editor()?.headingLink else { return "error the body editor has no heading links" }
                link(hs[n - 1])
            }
            return "copied \(app.lastCopied ?? "-")"
        case "hover":
            // The pointer over heading n: its link button shows in the margin.
            guard let d = page(f[0]), f.count == 2, let n = Int(f[1]) else { return "error usage: collab hover <title>|<n>" }
            await open(d)
            let hs = DocumentOutline.headings(in: d.body)
            guard hs.indices.contains(n - 1) else { return "error no heading \(n)" }
            ui.overGutter = true
            ui.hoverHeading = (d.id, hs[n - 1].slug)
            return "hovering \(hs[n - 1].title)"
        case "gutter":
            // A click on the margin's link button.
            let link = ui.copyHoveredHeading(app)
            ui.overGutter = false
            return link.map { "copied \($0)" } ?? "error no heading under the pointer"
        case "open":
            guard let url = URL(string: rest) else { return "error bad link" }
            app.handle(url)
            try? await Task.sleep(for: .milliseconds(1000))
            guard let c = editor(), let v = c.view else { return "opened \(app.destination)" }
            let ns = v.markdown as NSString
            let sel = c.selection
            let line = sel.location <= ns.length ? ns.substring(with: ns.lineRange(for: NSRange(location: sel.location, length: 0))) : ""
            return "opened; caret on: \(line.trimmingCharacters(in: .newlines))"
        case "print":
            guard let d = page(f[0]), f.count == 2 else { return "error usage: collab print <title>|<pdf path>" }
            switch DocumentPrinter.writePDF(app, d.id, to: URL(fileURLWithPath: f[1])) {
            case .success(let pages): return "ok \(pages) pages \(f[1])"
            case .failure(let e): return "error \(e.message)"
            }
        default:
            return "error unknown collab command '\(sub)'"
        }
    }
}
#endif
