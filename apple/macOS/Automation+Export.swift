#if DEBUG
import AppKit
import PDFKit
import TangentKit

/// Exports (ExportViews.swift, DocumentPrinter.swift). Each verb calls the code the palette item,
/// shortcut or settings button calls; files go to the given absolute path instead of a save panel,
/// and the clipboard is never touched (`AppModel.copy` keeps the text in `lastCopied`).
///
///   export-csv <absolute path>          "Export issues/projects/initiatives as CSV…" on this page
///   export-commands                     the export items the command menu offers here
///   copy-md                             ⌥⌘C: the Markdown it would copy
///   key cmd+opt+c                       the shortcut itself (then `copied`)
///   copied                              the last text copied
///   print-issue <absolute pdf path>     ⌘P for the open, or selected or focused issue of an issue list
///                                       (AppModel.printIssueId), saved as a PDF; replies
///                                       with the page count and the activity lines of the PDF
///   workspace-export [private]          Settings › Import / Export › Export data
///   workspace-exports                   the recent exports listed there
///   admin-export <members|teams|team-members|api-keys>[|<team key>]|<absolute path>
///   export-notice                       the notice shown at the bottom of the window
extension Automation {
    func exportVerb(_ command: String, _ arg: String) async -> String? {
        let ui = ExportUI.shared
        func write(_ data: Data, _ path: String) -> String? {
            do { try data.write(to: URL(fileURLWithPath: path)); return nil } catch { return "error \(error.localizedDescription)" }
        }
        switch command {
        case "export-csv":
            guard arg.hasPrefix("/") else { return "error usage: export-csv <absolute path>" }
            switch ui.export(app) {
            case .failure(let f): return "refused \(f.message)"
            case .success(let e):
                if let err = write(e.data, arg) { return err }
                return "ok \(e.kind.rawValue) \(e.rows) of \(e.total) rows, \(e.fileName): \(e.summary)"
            }
        case "export-commands":
            return CommandPalette.exportCommands(app).map(\.title).joined(separator: " | ")
        case "copy-md":
            guard let md = ui.copyMarkdown(app) else { return "error nothing to copy" }
            return "ok \(md.count) chars: " + md.replacingOccurrences(of: "\n", with: "⏎")
        case "copied":
            return app.lastCopied.map { "ok " + $0.replacingOccurrences(of: "\n", with: "⏎") } ?? "error nothing copied"
        case "print-issue":
            guard arg.hasPrefix("/") else { return "error usage: print-issue <absolute pdf path>" }
            guard let id = app.printIssueId else { return "error open or focus one issue" }
            switch await IssuePrinter.writePDF(app, id, to: URL(fileURLWithPath: arg)) {
            case .failure(let f): return "error \(f.message)"
            case .success(let pages):
                let text = PDFDocument(url: URL(fileURLWithPath: arg))?.string ?? ""
                let lines = text.components(separatedBy: .newlines).filter { $0.contains(" · ") && ($0.contains(" AM ") || $0.contains(" PM ")) }
                return "ok \(pages) page\(pages == 1 ? "" : "s"); relative times: \(text.contains(" ago") ? "yes" : "none"); " + lines.joined(separator: " ⏎ ")
            }
        case "workspace-export":
            ui.includePrivate = arg == "private"
            app.settingsScrollTarget = "export"
            guard let r = await ui.requestWorkspaceExport(app) else { return "error \(ui.error ?? "failed")" }
            return "ok \(r.summary)"
        case "workspace-exports":
            await ui.loadRecent(app)
            return ui.recent.map { "\($0.rows) rows|private=\($0.includePrivate)|\($0.emailedTo ?? "-")|downloads=\($0.downloads)|expired=\($0.expired)" }.joined(separator: " ; ")
        case "admin-export":
            let f = arg.components(separatedBy: "|")
            guard f.count >= 2, let table = AdminTable(rawValue: f[0]), let path = f.last, path.hasPrefix("/") else {
                return "error usage: admin-export <members|teams|team-members|api-keys>[|<team key>]|<absolute path>"
            }
            if table == .members, app.destination == .settings(.members) { app.settingsScrollTarget = "member-list" }
            guard let data = await ui.exportTable(table, team: f.count == 3 ? f[1] : nil, app) else { return "error \(ui.notice ?? "failed")" }
            if let err = write(data, path) { return err }
            return "ok \(data.count) bytes, \(String(decoding: data, as: UTF8.self).components(separatedBy: "\r\n").filter { !$0.isEmpty }.count) lines"
        case "export-notice":
            return ui.notice ?? ""
        default:
            return nil
        }
    }
}
#endif
