#if DEBUG
import AppKit
import Foundation
import SwiftUI
import TangentKit

/// List and board interaction verbs (swimlanes, hidden columns, peek, find in view, ranks):
///
///     subgroup <grouping>|none          second grouping dimension (swimlanes / nested groups)
///     hide-column <title>               fold a board column away; show-column <title> brings it back
///     column-new <title>                what a column's "+" does; lane-new <column>|<lane> for a cell
///     toggle-lane <title>               collapse or expand a swimlane (or a list sub-group: <group>|<lane>)
///     lane-drop <IDs> <column>|<lane> [before <ID>]   a drag into one swimlane cell
///     hover <ID>|-  /  hover-project <name>|-         what the pointer is over (Space peeks at it)
///     peek-hold <ms>                    press Space, hold it for <ms>, release
///     find <text>  /  find-close        find in view (⌘F), typed
///     board                             columns, hidden columns, lanes, cursor, peek and find as text
///     ranks <ID,…>                      manual and priority rank of issues
///     list-scroll <points>              scroll the issue list (no pointer events), to show pinned headers
///     selfshot <path.png>               the app renders its own window to a PNG (for sessions without
///                                       screen-recording permission, where `tangentctl shot` fails)
///     popover-shot <path.png>           the popover that is open, alone
///     agent-profile <name>|<path.png>   the profile card behind an agent's name, drawn to a PNG
extension Automation {
    func boardVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        func issueId(_ ident: String) -> String? {
            ws.issues.values.first { ws.identifier($0).lowercased() == ident.trimmingCharacters(in: .whitespaces).lowercased() }?.id
        }
        func section(_ title: String) -> IssueSection? {
            app.sections.first { $0.title.lowercased() == title.trimmingCharacters(in: .whitespaces).lowercased() }
        }
        func lane(_ s: IssueSection, _ title: String) -> IssueSection? {
            s.lanes.first { $0.title.lowercased() == title.trimmingCharacters(in: .whitespaces).lowercased() }
        }
        switch command {
        case "subgroup":
            guard let g = IssueGrouping(rawValue: arg) else { return "error unknown grouping '\(arg)'" }
            app.display.subGrouping = g
        case "hide-column", "show-column":
            guard let s = section(arg) else { return "error no column '\(arg)'" }
            let hidden = app.display.hiddenGroups.contains(s.id)
            if hidden != (command == "hide-column") { app.display.toggleHidden(s.id) }
        case "column-new":
            guard let s = section(arg) else { return "error no column '\(arg)'" }
            app.startNewIssue(in: s)
        case "lane-new":
            let p = arg.components(separatedBy: "|")
            guard p.count == 2, let s = section(p[0]), let l = lane(s, p[1]) else { return "error usage: lane-new <column>|<lane>" }
            app.startNewIssue(in: s, lane: l.value)
        case "toggle-lane":
            let p = arg.components(separatedBy: "|")
            if p.count == 2 {
                guard let s = section(p[0]), let l = lane(s, p[1]) else { return "error no sub-group '\(arg)'" }
                app.toggleGroup(AppModel.subgroupKey(s.id, l.id))
            } else {
                guard let l = ws.swimlanes(app.boardColumns.shown).first(where: { $0.title.lowercased() == arg.lowercased() }) else { return "error no lane '\(arg)'" }
                app.toggleGroup(AppModel.laneKey(l.id))
            }
        case "lane-drop":
            let dp = arg.components(separatedBy: " before ")
            let head = dp[0].split(separator: " ", maxSplits: 1).map(String.init)
            guard head.count == 2 else { return "error usage: lane-drop <IDs> <column>|<lane> [before <ID>]" }
            let ids = head[0].split(separator: ",").compactMap { issueId(String($0)) }
            let p = head[1].components(separatedBy: "|")
            guard p.count == 2, let s = section(p[0]), let l = lane(s, p[1]) else { return "error no cell '\(head[1])'" }
            app.drop(ids, into: s.id, lane: l.id, before: dp.count > 1 ? issueId(dp[1]) : nil)
        case "hover":
            app.boardUI.hoveredIssueId = arg == "-" ? nil : issueId(arg)
            if arg != "-", app.boardUI.hoveredIssueId == nil { return "error unknown issue" }
        case "hover-project":
            app.boardUI.hoveredProjectId = arg == "-" ? nil : ws.projects.values.first { $0.name.lowercased() == arg.lowercased() }?.id
        case "peek-hold":
            guard KeyMonitor.handle(key: " ", keyCode: 49, modifiers: [], app) else { return "ignored" }
            try? await Task.sleep(for: .milliseconds(Int(arg) ?? 600))
            app.peekKeyReleased()
            return app.boardUI.peekOpen ? "open" : "closed"
        case "find":
            guard app.openFind() else { return "error find is not available here" }
            app.boardUI.find = arg
        case "list-scroll":
            guard let table = IssueTableView.Coordinator.latest?.table, let clip = table.enclosingScrollView?.contentView else { return "error no list" }
            clip.scroll(to: NSPoint(x: 0, y: Double(arg) ?? 0))
            table.enclosingScrollView?.reflectScrolledClipView(clip)
            try? await Task.sleep(for: .milliseconds(150))
            return "ok sticky=" + (IssueTableView.Coordinator.latest?.sticky.map { s in s.isHidden ? "none" : s.bands.compactMap { r -> String? in
                guard let rows = IssueTableView.Coordinator.latest?.rows, rows.indices.contains(r) else { return nil }
                switch rows[r] { case .group(let m, _), .subgroup(let m, _, _): return m.name; case .issue: return nil }
            }.joined(separator: " > ") } ?? "none")
        case "agent-profile":
            let p = arg.components(separatedBy: "|")
            guard p.count == 2, let agent = ws.agentIdentities.values.first(where: { $0.name.lowercased() == p[0].lowercased() }),
                  let author = ws.author(agent.ownerId, agent: agent.id) else { return "error usage: agent-profile <name>|<path.png>" }
            let card = ImageRenderer(content: AgentProfileCard(author: author).environment(app).background(Color.cPanel))
            card.scale = 2
            guard let image = card.cgImage, let png = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:]),
                  (try? png.write(to: URL(fileURLWithPath: p[1]))) != nil else { return "error could not draw the card" }
        case "selfshot", "popover-shot":
            let popover = command == "popover-shot"
            guard let window = NSApp.windows.filter({ $0.isVisible && $0.contentView != nil && (!popover || $0.className.contains("Popover")) }).max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }),
                  let view = window.contentView?.superview ?? window.contentView else { return "error no window" }
            view.layoutSubtreeIfNeeded()
            view.displayIfNeeded()
            let scale = window.backingScaleFactor
            let size = view.bounds.size
            guard let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size.width * scale), pixelsHigh: Int(size.height * scale), bitsPerSample: 8,
                                             samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0),
                  let ctx = NSGraphicsContext(bitmapImageRep: rep) else { return "error no bitmap" }
            rep.size = size
            NSGraphicsContext.saveGraphicsState()
            NSGraphicsContext.current = ctx
            ctx.cgContext.scaleBy(x: scale, y: scale)
            if let layer = view.layer {
                layer.render(in: ctx.cgContext)
            } else {
                view.displayIgnoringOpacity(view.bounds, in: ctx)
            }
            NSGraphicsContext.restoreGraphicsState()
            guard let png = rep.representation(using: .png, properties: [:]) else { return "error encode" }
            do { try png.write(to: URL(fileURLWithPath: (arg as NSString).expandingTildeInPath)) } catch { return "error \(error.localizedDescription)" }
            return "ok \(arg)"
        case "find-close":
            app.boardUI.find = nil
        case "ranks":
            return arg.split(separator: ",").map { ident -> String in
                guard let id = issueId(String(ident)), let i = ws.issues[id] else { return "\(ident)=?" }
                return "\(ws.identifier(i)) sort=\(i.sortOrder) prio=\(i.priority.rawValue) prioRank=\(i.prioritySortOrder)"
            }.joined(separator: " | ")
        case "board":
            func idents(_ list: [Issue]) -> String { list.prefix(10).map { ws.identifier($0) }.joined(separator: " ") }
            let (shown, hidden) = app.boardColumns
            var out = ["layout=\(app.display.layout.rawValue) grouping=\(app.display.grouping.rawValue) sub=\(app.display.subGrouping.rawValue) ordering=\(app.display.ordering.rawValue)"]
            let lanes = ws.swimlanes(shown)
            if lanes.isEmpty {
                out.append("columns: " + shown.map { "\($0.title)(\($0.issues.count)): \(idents($0.issues))" }.joined(separator: " | "))
            } else {
                out.append("columns: " + shown.map(\.title).joined(separator: " | "))
                for l in lanes {
                    let shut = app.collapsedGroups.contains(AppModel.laneKey(l.id))
                    out.append("lane \(l.title)(\(l.count))\(shut ? " collapsed" : ""): " + shown.map { idents(l.cells[$0.id] ?? []) }.joined(separator: " | "))
                }
            }
            out.append("hidden: " + hidden.map { "\($0.title)(\($0.issues.count))" }.joined(separator: " | "))
            func ident(_ id: String?) -> String { id.flatMap { ws.issues[$0] }.map { ws.identifier($0) } ?? "-" }
            out.append("focus=\(ident(app.focusedIssueId)) selection=\(app.selection.map { ident($0) }.joined(separator: ",")) peek=\(ident(app.boardUI.peekIssueId))\(app.boardUI.peekProjectId.flatMap { ws.projects[$0]?.name }.map { " peekProject=\($0)" } ?? "") find=\(app.boardUI.find.map { "'\($0)'" } ?? "closed")")
            return out.joined(separator: "\n  ")
        default:
            return nil
        }
        return "ok"
    }
}
#endif
