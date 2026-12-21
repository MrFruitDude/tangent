import AppKit
import Foundation
import TangentKit

/// Search page and quick switcher verbs:
///   search-mentions                 the "@" suggestions for the current query: "Title (Field) | …"
///   search-mention <n|title>        pick one (n from 1), as a click or Enter would
///   search-sort relevance|updated|created
///   search-submit                   Enter in the search field (remembers the query on this device)
///   search-hits                     results with their highlighted title parts: "TNG-3 [Crash] tier | …"
///   search-recents                  this device's recent searches and viewed issues
///   palette-enter                   Enter in the open command menu
///   switcher <text>                 the quick switcher's list for <text>: "TNG-3 Title | …"
///   selfshot <png path>             the main window drawn by the app itself, for machines where
///                                   screen capture is not permitted (`tools/tangentctl shot` falls back to it)
extension Automation {
    func searchVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        switch command {
        case "search-mentions":
            return app.searchMentions().map { "\($0.option.title) (\($0.field.title))" }.joined(separator: " | ")
        case "search-mention":
            let items = app.searchMentions()
            let pick = Int(arg).flatMap { items.indices.contains($0 - 1) ? items[$0 - 1] : nil }
                ?? items.first { $0.option.title.lowercased() == arg.lowercased() }
            guard let m = pick else { return "error no suggestion '\(arg)'" }
            app.pickMention(m)
        case "search-sort":
            guard let s = SearchSort(rawValue: arg) else { return "error search-sort relevance|updated|created" }
            app.searchSort = s
        case "search-submit":
            app.submitSearch()
        case "search-hits":
            _ = app.sections
            let order = app.sections.first?.issues ?? []
            return "total=\(app.searchTotal) shown=\(order.count) | " + order.prefix(15).map { issue in
                let hit = app.searchHits[issue.id]
                let marks = hit?.titleRanges.map { (issue.title as NSString).substring(with: $0) } ?? []
                let snip = hit?.snippet.map { s in " …" + s.ranges.map { (s.text as NSString).substring(with: $0) }.joined(separator: ",") + " in " + s.source.rawValue } ?? ""
                return "\(ws.identifier(issue)) [\(marks.joined(separator: ","))] \(hit.map { String(describing: $0.tier) } ?? "-")\(snip)"
            }.joined(separator: " | ")
        case "search-recents":
            return "searches: " + ws.recents.searches.joined(separator: ", ") + " | issues: " + ws.recentIssues().map(ws.identifier).joined(separator: ", ")
        case "palette-enter":
            guard app.palette != nil else { return "error no command menu open" }
            app.paletteCommand = .enter
        case "selfshot":
            guard !arg.isEmpty, let window = NSApp.windows.filter({ $0.isVisible && $0.contentView != nil }).max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }),
                  let view = window.contentView?.superview ?? window.contentView,
                  let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return "error no window" }
            view.cacheDisplay(in: view.bounds, to: rep)
            guard let png = rep.representation(using: .png, properties: [:]) else { return "error encode" }
            do { try png.write(to: URL(fileURLWithPath: arg)) } catch { return "error \(error.localizedDescription)" }
            return arg
        case "switcher":
            return ws.switcherIssues(arg, limit: 10).map { "\(ws.identifier($0)) \($0.title)" }.joined(separator: " | ")
        default:
            return nil
        }
        try? await Task.sleep(for: .milliseconds(120))
        return "ok"
    }
}
