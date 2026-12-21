import AppKit
import TangentKit

/// Inbox shortcuts (INBOX-03/07/09): J/K or arrows move, U toggles read, ⌥U marks all read, H
/// snoozes, ⌫ deletes, ⇧⌫ deletes all read, ⌘F opens and focuses the filter, and S, P, A, L
/// and ⇧S edit the selected notification's issue (status, priority, assignee, labels,
/// subscription). Only on the inbox page, never while typing (except Esc, which the search
/// field handles itself).
@MainActor
enum InboxKeys {
    /// nil: not an inbox shortcut, let the normal handler see it.
    static func handle(key: String, keyCode: UInt16, modifiers: NSEvent.ModifierFlags, typing: Bool, _ app: AppModel) -> Bool? {
        guard app.destination == .inbox, app.palette == nil, app.newIssue == nil, !typing else { return nil }
        let ws = app.workspace
        let ui = InboxUI.shared
        let mods = modifiers.intersection([.command, .control, .option, .shift])
        let entries = ui.visible(ws)
        let index = entries.firstIndex { $0.ids.contains(app.inboxSelection ?? "") }
        let current = index.map { entries[$0] }
        func move(_ by: Int) -> Bool {
            guard !entries.isEmpty else { return true }
            let i = index.map { min(max($0 + by, 0), entries.count - 1) } ?? 0
            app.openNotification(entries[i].id)
            return true
        }
        switch (key, keyCode, mods) {
        case ("f", _, .command): ui.openSearch(); return true
        case ("j", _, []), (_, 125, []): return move(1)
        case ("k", _, []), (_, 126, []): return move(-1)
        case ("u", _, []):
            guard let current else { return true }
            current.notification.isUnread ? ws.markRead(current.ids) : ws.markUnread(current.ids)
            return true
        case ("u", _, .option): ws.markAllRead(); return true
        case ("h", _, []):
            guard let current else { return true }
            ui.timeText = ""
            ui.timePrompt = .snooze(current.ids)
            return true
        case (_, 51, []):
            guard let current, let i = index else { return true }
            ws.deleteNotifications(current.ids)
            let rest = entries.filter { $0.id != current.id }
            app.inboxSelection = rest.isEmpty ? nil : rest[min(i, rest.count - 1)].id
            return true
        case (_, 51, .shift): ws.deleteAllRead(); return true
        case (_, _, []), (_, _, .shift):
            // S, P, A, L and ⇧S: the row menu's issue edits, on the selected notification's issue.
            guard let k = InboxIssueKey(key: key, shift: mods == .shift) else { return nil }
            return app.inboxIssueKey(k) ? true : nil
        default: return nil
        }
    }
}
