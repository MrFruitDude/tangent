import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#endif

/// The issue right-click menu (TangentKit's `IssueContextMenu`): one list of entries for list
/// rows (an AppKit menu, IssueTableView.swift) and board cards (a SwiftUI menu, BoardView.swift).
extension AppModel {
    /// What a right-click on `id` acts on: the selection when it holds that issue, else the issue.
    func contextTargets(_ id: String) -> [String] { selection.contains(id) ? selection : [id] }

    func issueMenuEntries(_ targets: [String]) -> [IssueContextMenu.Entry?] {
        let ws = workspace
        return IssueContextMenu.entries(count: targets.count, mayRestructure: IssueSharingRules.mayRestructure(ws, targets),
                                        allSubscribed: !targets.isEmpty && targets.allSatisfy { ws.isSubscribed($0) })
    }

    /// The same calls the keys make (TangentMacApp.swift's `KeyMonitor`) and the command menu.
    func runIssueMenu(_ action: IssueContextMenu.Action, _ targets: [String]) {
        let ws = workspace
        switch action {
        case .status: palette = .status(targets)
        case .assignee: palette = .assignee(targets)
        case .priority: palette = .priority(targets)
        case .labels: palette = .labels(targets)
        case .project: palette = .project(targets)
        case .milestone: palette = .milestone(targets)
        case .cycle: palette = .cycle(targets)
        case .estimate: palette = .estimate(targets)
        case .dueDate: palette = .dueDate(targets)
        case .assignToMe: ws.setAssignee(targets, ws.meId)
        case .parent: palette = .parent(targets)
        case .subscribe: toggleSubscription(targets)
        case .copyID:
            if let id = targets.first, let issue = ws.issues[id] { copy(ws.identifier(issue)) }
        case .copyBranch:
            if let id = targets.first, let name = ws.copyBranchName(id, to: pasteboard, skipStart: Self.skipStartHeld) { copy(name) }
        case .moveTeam: palette = .moveTeam(targets)
        case .archive: archive(targets); selection = []
        case .delete: trash(targets)
        }
    }
}

/// The board card's menu: the list row's entries as SwiftUI buttons, with their keys.
struct IssueContextMenuItems: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let targets = app.contextTargets(issueId)
        ForEach(Array(app.issueMenuEntries(targets).enumerated()), id: \.offset) { _, entry in
            if let entry {
                let button = Button { app.runIssueMenu(entry.action, targets) } label: {
                    Label { Text(entry.title) } icon: { Image("lucide.\(entry.icon)").renderingMode(.template) }
                }
                if let key = entry.shortcut.flatMap(IssueContextMenu.keyEquivalent), let ch = key.key.first {
                    button.keyboardShortcut(KeyEquivalent(ch), modifiers: Self.modifiers(key))
                } else {
                    button
                }
            } else {
                Divider()
            }
        }
    }

    private static func modifiers(_ k: IssueContextMenu.KeyEquivalent) -> EventModifiers {
        var m: EventModifiers = []
        if k.command { m.insert(.command) }
        if k.shift { m.insert(.shift) }
        if k.option { m.insert(.option) }
        return m
    }
}

#if os(macOS)
@MainActor
enum IssueRowMenu {
    /// The list row's menu, for `targets`; each item keeps its action alive as its represented object.
    static func make(_ app: AppModel, targets: [String]) -> NSMenu {
        let menu = NSMenu()
        for entry in app.issueMenuEntries(targets) {
            guard let entry else { menu.addItem(.separator()); continue }
            let item = NSMenuItem(title: entry.title, action: #selector(MenuTarget.fire(_:)), keyEquivalent: "")
            if let k = entry.shortcut.flatMap(IssueContextMenu.keyEquivalent) {
                item.keyEquivalent = k.key
                var mask: NSEvent.ModifierFlags = []
                if k.command { mask.insert(.command) }
                if k.shift { mask.insert(.shift) }
                if k.option { mask.insert(.option) }
                item.keyEquivalentModifierMask = mask
            }
            if let image = NSImage(named: "lucide.\(entry.icon)") {
                let icon = image.copy() as? NSImage ?? image
                icon.size = NSSize(width: 14, height: 14)
                icon.isTemplate = true
                item.image = icon
            }
            let target = MenuTarget { app.runIssueMenu(entry.action, targets) }
            item.target = target
            item.representedObject = target
            menu.addItem(item)
        }
        return menu
    }

    /// The menu as text, for automation: "Status… [S] | … | -" (a dash is a separator).
    static func readout(_ menu: NSMenu) -> String {
        menu.items.map { item in
            if item.isSeparatorItem { return "-" }
            let mods = item.keyEquivalentModifierMask
            let key = item.keyEquivalent.isEmpty ? "" : " [" + (mods.contains(.command) ? "⌘" : "") + (mods.contains(.shift) ? "⇧" : "")
                + (mods.contains(.option) ? "⌥" : "") + item.keyEquivalent.uppercased() + "]"
            return item.title + key + (item.image == nil ? "" : " ·icon")
        }.joined(separator: " | ")
    }
}
#endif
