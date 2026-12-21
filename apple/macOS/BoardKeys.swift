import AppKit
import TangentKit

/// Keys for list and board interaction, consulted by `KeyMonitor` before its own shortcuts:
///
///     Space                  peek at the hovered (else focused) issue or project; hold to peek briefly
///     ⌘F                     find in view (list, board); the inbox has its own filter (InboxKeys)
///     ⌥↑ / ⌥↓                nudge the selected issues one step (manual ordering)
///     ⌥⇧↑ / ⌥⇧↓              send them to the top or bottom of their column or group
///     ← → ↑ ↓, J K (board)   move between cards and columns
///     T (board)              collapse or expand all swimlanes
///
/// Returns nil for keys it does not own, so `KeyMonitor` carries on.
@MainActor
enum BoardKeys {
    static func handle(key: String, keyCode: UInt16, modifiers: NSEvent.ModifierFlags, typing: Bool, slashOpen: Bool, _ app: AppModel) -> Bool? {
        // The inbox owns ⌘F (its filter) and Space there: InboxKeys.
        guard app.palette == nil, app.newIssue == nil, !app.needsConnection, app.destination != .inbox else { return nil }
        let mods = modifiers.intersection([.command, .control, .option])
        let shift = modifiers.contains(.shift)
        let ui = app.boardUI

        if keyCode == 53, !slashOpen { // Esc
            switch Workspace.escapeStep(peekOpen: ui.peekOpen, issueOpen: app.openIssueId != nil, findOpen: ui.find != nil) {
            case .closePeek: ui.closePeek(); return true
            case .closeFind:
                ui.find = nil
                if typing { NSApp.keyWindow?.makeFirstResponder(nil) }
                return true
            case .closeIssue, .none: return nil   // KeyMonitor closes the issue
            }
        }
        if mods == .command, !shift, key == "f", !typing || ui.find != nil { return app.openFind() ? true : nil }
        guard !typing else { return nil }

        let onList = app.destination.isList && app.openIssueId == nil
        if mods == .option, onList, keyCode == 126 || keyCode == 125 {
            let up = keyCode == 126
            return app.reorderTargets(shift ? (up ? .top : .bottom) : (up ? .up : .down)) ? true : nil
        }
        guard mods.isEmpty else { return nil }
        if keyCode == 49 || key == " " { return shift ? nil : (app.togglePeek() ? true : nil) }
        guard onList, !shift else { return nil }

        if app.display.layout == .board {
            switch (key, keyCode) {
            case (_, 123): app.boardMove(dx: -1, dy: 0); return true
            case (_, 124): app.boardMove(dx: 1, dy: 0); return true
            case (_, 125), ("j", _): app.boardMove(dx: 0, dy: 1); return true
            case (_, 126), ("k", _): app.boardMove(dx: 0, dy: -1); return true
            case ("t", _): return app.toggleAllLanes() ? true : nil
            default: return nil
            }
        }
        // In a list the peek follows the keyboard cursor.
        if ui.peekIssueId != nil, ["j", "k"].contains(key) || keyCode == 125 || keyCode == 126 {
            let ids = app.visibleIssueIds
            guard !ids.isEmpty else { return true }
            let delta = key == "j" || keyCode == 125 ? 1 : -1
            let i = app.focusedIssueId.flatMap { ids.firstIndex(of: $0) }.map { min(max($0 + delta, 0), ids.count - 1) } ?? 0
            app.focusedIssueId = ids[i]
            ui.peekIssueId = ids[i]
            return true
        }
        return nil
    }

    /// Space released after a long press: the peek closes again.
    static func keyUp(_ event: NSEvent, _ app: AppModel) {
        if event.keyCode == 49 { app.peekKeyReleased() }
    }
}
