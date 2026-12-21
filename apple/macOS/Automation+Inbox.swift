#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Inbox actions, driven through the same calls the inbox list, its menus and the reminder
/// controls make. `<n>` is a row's place in the list as shown, from 1. One verb, `ibx <sub> <args>`:
///
///     ibx list                          the rows: n, * if unread, kind, issue, sentence, (+folded), snoozed
///     ibx tab all|priority              the tab pills
///     ibx search <text>                 the ⌘F quick filter (no text: clear it)
///     ibx actor <name>|tangent|none     the people filter
///     ibx clear-actor <name>|tangent    "Delete all from …"
///     ibx menu <n>[|<submenu>]|off      the row's right-click menu, drawn in the window; prints its items
///     ibx pick <n>|<path>               run a row-menu item, e.g. `ibx pick 2|Priority/Urgent`
///     ibx priority-menu [off]           the Priority tab's right-click menu, drawn in the window
///     ibx display open|close            the display options popover
///     ibx set <option> <value>          grouping none|issue|kind|team, unread-first|show-snoozed|priority-tab on|off,
///                                       badge all|priority, fields id,status,..., priority-kinds assigned,mention,...
///     ibx options                       the synced inbox options as JSON
///     ibx parse <phrase>                what the time field reads a phrase as
///     ibx snooze <n>|<phrase>           snooze a row until a typed time
///     ibx custom <n> | ibx type <text> | ibx custom-submit   the "Custom…" snooze sheet
///     ibx remind <ISSUE-ID|project:Name|document:Title|initiative:Name>|<phrase>   "Remind me" with a typed time
///     ibx remind-cancel <ISSUE-ID|project:Name|document:Title|initiative:Name>     the banner's Cancel
///     ibx reminders                     my reminders
///     ibx badge                         the Dock badge's text and what it counts
///     ibx badge-pref on|off             Settings › Preferences › Unread badge on the Dock icon
///     ibx shot <abs path.png>           the main window drawn by the app itself, with its open sheets and
///                                       popovers on top (for hosts without Screen Recording, where
///                                       `tangentctl shot` cannot capture)
extension Automation {
    func inboxVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "ibx" else { return nil }
        let ws = app.workspace
        let ui = InboxUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: ibx <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|")
        let entries = ui.visible(ws)
        func row(_ s: String) -> InboxEntry? { Int(s.trimmingCharacters(in: .whitespaces)).flatMap { entries.indices.contains($0 - 1) ? entries[$0 - 1] : nil } }
        func actorId(_ name: String) -> String? {
            let n = name.lowercased()
            if n == "tangent" || n == "server" { return InboxActor.serverId }
            return ws.users.values.first { $0.name.lowercased() == n || $0.name.lowercased().hasPrefix(n) }?.id
        }
        func target(_ s: String) -> ReminderTarget? {
            if s.lowercased().hasPrefix("document:") {
                let name = s.dropFirst(9).lowercased()
                return ws.documents.values.first { $0.title.lowercased() == name }.map { .document($0.id) }
            }
            if s.lowercased().hasPrefix("initiative:") {
                let name = s.dropFirst(11).lowercased()
                return ws.initiatives.values.first { $0.name.lowercased() == name }.map { .initiative($0.id) }
            }
            if s.lowercased().hasPrefix("project:") {
                let name = s.dropFirst(8).lowercased()
                return ws.projects.values.first { $0.name.lowercased() == name }.map { .project($0.id) }
            }
            return ws.issues.values.first { ws.identifier($0).lowercased() == s.lowercased() }.map { .issue($0.id) }
        }
        func when(_ d: Date) -> String { d.ISO8601Format(.iso8601.year().month().day().time(includingFractionalSeconds: false).timeZone(separator: .omitted)) }

        switch sub {
        case "list":
            if entries.isEmpty { return "empty" }
            return entries.enumerated().map { i, e in
                let n = e.notification
                let ident = n.issueId.flatMap { ws.issues[$0] }.map(ws.identifier) ?? n.projectId.flatMap { ws.projects[$0]?.name } ?? "-"
                let snoozed = n.snoozedUntil.map { " snoozed-until=\(when($0))" } ?? ""
                let folded = e.folded.isEmpty ? "" : " (+\(e.folded.count))"
                return "\(i + 1)\(n.isUnread ? "*" : " ") \(n.kind.rawValue) \(ident) \(n.sentence(in: ws))\(folded)\(snoozed)"
            }.joined(separator: " | ")
        case "tab":
            guard let t = InboxTab(rawValue: rest) else { return "error tab all|priority" }
            ui.tab = t
            return "ok \(t.rawValue) unread=\(ws.unreadCount(tab: t))"
        case "search":
            ui.query = rest
            ui.searchOpen = !rest.isEmpty
            return "ok \(ui.visible(ws).count) shown"
        case "actor":
            if rest == "none" { ui.actor = nil; return "ok everyone" }
            guard let id = actorId(rest) else { return "error unknown person '\(rest)'" }
            ui.actor = id
            return "ok \(ui.visible(ws).count) shown"
        case "clear-actor":
            guard let id = actorId(rest) else { return "error unknown person '\(rest)'" }
            let n = ws.inboxIds(from: id).count
            ws.clearInbox(from: id)
            ui.actor = nil
            return "ok deleted \(n)"
        case "menu":
            if rest == "off" { ui.menuPreview = nil; ui.menuPath = nil; return "ok" }
            guard let e = row(f[0]) else { return "error no row '\(f[0])'" }
            app.inboxSelection = e.id
            ui.menuPreview = e.id
            ui.menuPath = f.count > 1 ? f[1] : nil
            let root = app.inboxMenu(e)
            if let p = ui.menuPath { return root.find([p])?.outline ?? "error no submenu '\(p)'" }
            return (root.children ?? []).map(\.outline).joined(separator: " | ")
        case "pick":
            guard f.count == 2, let e = row(f[0]) else { return "error ibx pick <n>|<path>" }
            let path = f[1].components(separatedBy: "/")
            guard let node = app.inboxMenu(e).find(path), let action = node.action else { return "error no item '\(f[1])'" }
            action()
            ui.menuPreview = nil
            return "ok \(node.title)"
        case "priority-menu":
            ui.priorityMenuPreview = rest != "off"
            return (app.priorityTabMenu().children ?? []).map(\.outline).joined(separator: " | ")
        case "display":
            ui.displayOpen = rest != "close"
            return "ok"
        case "set":
            let kv = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard kv.count == 2 else { return "error ibx set <option> <value>" }
            let on = kv[1] == "on" || kv[1] == "true"
            switch kv[0] {
            case "grouping":
                guard let g = InboxGrouping(rawValue: kv[1]) else { return "error grouping none|issue|kind|team" }
                ws.updateInboxOptions { $0.grouping = g }
            case "unread-first": ws.updateInboxOptions { $0.unreadFirst = on }
            case "show-snoozed": ws.updateInboxOptions { $0.showSnoozed = on }
            case "priority-tab": ws.updateInboxOptions { $0.priorityTab = on }
            case "badge":
                guard let b = InboxBadge(rawValue: kv[1]) else { return "error badge all|priority" }
                ws.updateInboxOptions { $0.badge = b }
            case "fields":
                let fs = Set(kv[1].split(separator: ",").compactMap { InboxField(rawValue: $0 == "id" ? "identifier" : String($0)) })
                ws.updateInboxOptions { $0.fields = fs }
            case "priority-kinds":
                let ks = Set(kv[1].split(separator: ",").compactMap { NotificationKind(rawValue: String($0)) })
                ws.updateInboxOptions { $0.priorityKinds = ks }
            default: return "error unknown option '\(kv[0])'"
            }
            return "ok"
        case "options":
            let data = (try? JSONEncoder().encode(ws.inboxOptions)) ?? Data()
            return String(decoding: data, as: UTF8.self)
        case "parse":
            return NaturalTime.parse(rest).map { "\(when($0)) (\($0.formatted(date: .complete, time: .shortened)))" } ?? "not understood"
        case "snooze":
            guard f.count == 2, let e = row(f[0]) else { return "error ibx snooze <n>|<phrase>" }
            guard let d = NaturalTime.parse(f[1]) else { return "error not understood '\(f[1])'" }
            app.changeInbox { ws.snoozeNotifications(e.ids, until: d) }
            return "ok snoozed until \(when(d))"
        case "custom":
            guard let e = row(f[0]) else { return "error no row '\(f[0])'" }
            ui.timeText = ""
            ui.timePrompt = .snooze(e.ids)
            return "ok"
        case "type":
            ui.timeText = rest
            return NaturalTime.parse(rest).map(when) ?? "not understood"
        case "custom-submit":
            guard let p = ui.timePrompt, let d = NaturalTime.parse(ui.timeText) else { return "error nothing to submit" }
            ui.apply(p, date: d, app)
            ui.timePrompt = nil
            return "ok \(when(d))"
        case "remind":
            guard f.count == 2, let t = target(f[0]) else { return "error ibx remind <ISSUE-ID|project:Name>|<phrase>" }
            guard let d = NaturalTime.parse(f[1]) else { return "error not understood '\(f[1])'" }
            ws.setReminder(on: t, at: d)
            return "ok reminder at \(when(d))"
        case "remind-cancel":
            guard let t = target(rest) else { return "error unknown target '\(rest)'" }
            ws.cancelReminder(on: t)
            return "ok"
        case "reminders":
            let all = ws.reminders.values.sorted { $0.remindAt < $1.remindAt }
            if all.isEmpty { return "none" }
            return all.map { r in
                var what = "?"
                if let i = r.issueId.flatMap({ ws.issues[$0] }) { what = ws.identifier(i) }
                else if let p = r.projectId.flatMap({ ws.projects[$0] }) { what = "project:" + p.name }
                else if let d = r.documentId.flatMap({ ws.documents[$0] }) { what = "document:" + d.title }
                else if let n = r.initiativeId.flatMap({ ws.initiatives[$0] }) { what = "initiative:" + n.name }
                return "\(what) at \(when(r.remindAt))"
            }.joined(separator: " | ")
        case "badge":
            DockBadge.refresh()
            return "dock='\(DockBadge.label)' enabled=\(DockBadge.enabled) counts=\(ws.inboxOptions.badge.rawValue) count=\(ws.inboxBadgeCount())"
        case "badge-pref":
            DockBadge.enabled = rest == "on"
            return "ok dock='\(DockBadge.label)'"
        case "shot":
            return Self.selfShot(to: rest)
        default:
            return "error unknown ibx command '\(sub)'"
        }
    }
}

extension Automation {
    /// Renders the largest visible window and draws the app's other visible windows (sheets,
    /// popovers) over it at their screen positions. Native menus are not windows of the app.
    static func selfShot(to path: String) -> String {
        let windows = NSApp.windows.filter { $0.isVisible && $0.contentView != nil }
        guard let main = windows.max(by: { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }) else { return "error no window" }
        let scale = main.backingScaleFactor
        let size = main.frame.size
        guard let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(size.width * scale), pixelsHigh: Int(size.height * scale),
                                         bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB,
                                         bytesPerRow: 0, bitsPerPixel: 0) else { return "error no bitmap" }
        rep.size = size
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        func draw(_ w: NSWindow) {
            guard let view = w.contentView?.superview ?? w.contentView else { return }
            guard let r = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return }
            view.cacheDisplay(in: view.bounds, to: r)
            let origin = NSPoint(x: w.frame.minX - main.frame.minX, y: w.frame.minY - main.frame.minY)
            r.draw(in: NSRect(origin: origin, size: w.frame.size), from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
        }
        draw(main)
        for w in windows where w !== main && w.frame.intersects(main.frame) { draw(w) }
        NSGraphicsContext.restoreGraphicsState()
        guard let png = rep.representation(using: .png, properties: [:]) else { return "error no png" }
        do { try png.write(to: URL(fileURLWithPath: path)) } catch { return "error \(error.localizedDescription)" }
        return "ok \(path)"
    }
}
#endif
