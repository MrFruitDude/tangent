#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Automation verbs for the desktop shell (MOB-03 to MOB-06, MOB-09, MOB-25, MOB-26, PREF-10).
/// They call the same model code as the tab strip, its menu, the keys and the settings rows.
///
///     dtabs                       every tab: "n|*|pin|title|back b|forward f" (* = shown)
///     dtab-pin <n> | dtab-unpin <n>
///     dtab-close <n> | dtab-close-others <n> | dtab-close-right <n>
///     dtab-reopen                 Reopen Closed Tab (⇧⌘T); ⌘Z is `key cmd+z`
///     dtab-closed                 the closed batches, newest last: "a,b | c"
///     syncing                     the pending sync diagnostic, the outbox count, the sidebar and its header's widths
///     updates                     the updater's state: automatic, managed, feed, phase, log
///     updates check | updates auto on|off | updates install-on-quit
///     open-links                  the browser page the "Open links in the app" row opens
@MainActor
extension Automation {
    func desktopShellVerb(_ command: String, _ arg: String) async -> String? {
        func title(_ i: Int) -> String { i == app.activeTab ? app.tabTitle(app.location) : app.tabTitle(app.tabs[i].location) }
        func index(_ s: String) -> Int? { Int(s).map { $0 - 1 }.flatMap { app.tabs.indices.contains($0) ? $0 : nil } }
        switch command {
        case "sidebar-order-test":
            // Exercise both the drop and arrow-button path using a private
            // per-run defaults key. No changes to the visible sidebar.
            let key = UUID().uuidString
            defer { AppModel.tabDefaults.removeObject(forKey: "sidebar.v1|" + key) }
            let options = SidebarOptions(account: key)
            let rows = app.personalSidebar
            guard let source = rows.last, let target = rows.first,
                  options.move(source.id, to: target, rows: rows),
                  SidebarOptions(account: key).ordered(rows).first?.id == source.id,
                  let foreign = app.workspaceSidebar.first,
                  !options.move(foreign.id, to: target, rows: rows) else { return "error reordering" }
            options.reset()
            return SidebarOptions(account: key).ordered(rows).map(\.id) == rows.map(\.id) ? "ok" : "error reset"
        case "context-click":
            // Use real in-app secondary mouse events. The view supplies the commands.
            let xy = arg.split(separator: " ").compactMap { Double($0) }
            guard let window = Self.mainWindow, xy.count == 2 else { return "error coordinates" }
            let point = CGPoint(x: xy[0], y: window.frame.height - xy[1])
            InAppDrag.post(.rightMouseDown, point, window)
            InAppDrag.post(.rightMouseUp, point, window)
            try? await Task.sleep(for: .milliseconds(180))
            return DesktopContextMenu.active == nil ? "no menu" : "ok"
        case "context-info":
            guard let menus = DesktopContextMenu.active else { return "closed" }
            return menus.panels.map { panel in
                let selected = panel.selected.map { panel.items[$0].title } ?? "-"
                return "\(Int(panel.frame.width))x\(Int(panel.frame.height)) \(selected)"
            }.joined(separator: "|")
        case "sidebar-menu":
            // Inspect the actual AppKit menu for the hit view, without opening a
            // tracking loop or posting mouse events to the system.
            let parts = arg.components(separatedBy: "|")
            let xy = parts[0].split(separator: " ").compactMap { Double($0) }
            guard let window = Self.mainWindow, xy.count == 2, let frame = window.contentView?.superview else { return "error coordinates" }
            let point = CGPoint(x: xy[0], y: window.frame.height - xy[1])
            guard let hit = frame.hitTest(frame.convert(point, from: nil)),
                  let event = NSEvent.mouseEvent(with: .rightMouseDown, location: point, modifierFlags: [],
                     timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
                     eventNumber: 1, clickCount: 1, pressure: 1) else { return "error no hit" }
            var view: NSView? = hit
            var menu: NSMenu?
            while let v = view, menu == nil {
                menu = v.menu(for: event)
                view = v.superview
            }
            guard var current = menu else { return "error no menu on \(type(of: hit))" }
            current.update()
            for name in parts.dropFirst() {
                guard let item = current.item(withTitle: name), item.isEnabled else { return "error missing " + name }
                if let sub = item.submenu { current = sub; current.update() }
                else {
                    guard ["Visibility", "Badge", "Copy link", "Copy URL", "Open in new tab", "Customize sidebar…"].contains(parts[1]) else { return "error unsupported" }
                    current.performActionForItem(at: current.index(of: item))
                    return "ok"
                }
            }
            return current.items.filter { !$0.title.isEmpty && !$0.isHidden }.map { ($0.state == .on ? "*" : "") + $0.title }.joined(separator: "|")
        case "dtabs":
            return app.tabs.indices.map { i in
                let t = app.tabs[i]
                let (b, f) = i == app.activeTab ? (app.back.count, app.forward.count) : (t.back.count, t.forward.count)
                return "\(i + 1)|\(i == app.activeTab ? "*" : "-")|\(t.pinned ? "pin" : "-")|\(title(i))|back \(b)|forward \(f)"
            }.joined(separator: "\n")
        case "dtab-pin", "dtab-unpin":
            guard let i = index(arg) else { return "error no tab '\(arg)'" }
            app.setTabPinned(i, command == "dtab-pin")
            return "ok"
        case "dtab-close":
            guard let i = index(arg) else { return "error no tab '\(arg)'" }
            app.closeTab(i); return "ok \(app.tabs.count) tabs"
        case "dtab-close-others":
            guard let i = index(arg) else { return "error no tab '\(arg)'" }
            app.closeOtherTabs(i); return "ok \(app.tabs.count) tabs"
        case "dtab-close-right":
            guard let i = index(arg) else { return "error no tab '\(arg)'" }
            app.closeTabsToRight(i); return "ok \(app.tabs.count) tabs"
        case "dtab-reopen":
            return app.reopenClosedTabs() ? "ok \(app.tabs.count) tabs" : "nothing to reopen"
        case "dtab-closed":
            let batches = app.tabSet.closed.map { $0.tabs.map { app.tabTitle($0.tab.location) }.joined(separator: ",") }
            return batches.isEmpty ? "none" : batches.joined(separator: " | ")
        case "pane-hit":
            let values = arg.split(separator: " ").compactMap { Double($0) }
            guard values.count == 2, let window = NSApp.windows.first(where: { $0.isVisible && $0.contentView != nil && $0.frame.width >= 900 }),
                  let hit = window.contentView?.superview?.hitTest(NSPoint(x: values[0], y: window.frame.height - values[1])) else { return "error no hit" }
            return hit is WindowGrip.Surface ? "window" : hit is PaneGrip.Grip ? "splitter" : "content"
        case "pane-drag":
            // Window-relative coordinates, in points from the upper left. Drive the actual hit view.
            let values = arg.split(separator: " ").compactMap { Double($0) }
            guard values.count == 3, let window = NSApp.windows.first(where: { $0.isVisible && $0.contentView != nil && $0.frame.width >= 900 }) else { return "error pane-drag x y dx" }
            let start = NSPoint(x: values[0], y: window.frame.height - values[1])
            guard let hit = window.contentView?.superview?.hitTest(start) else { return "error no hit" }
            guard hit is PaneGrip.Grip || hit is TabGrip.Grip else { return "error hit \(type(of: hit))" }
            InAppDrag.post(.leftMouseDown, start, window)
            for i in 1...10 {
                try? await Task.sleep(for: .milliseconds(28))
                InAppDrag.post(.leftMouseDragged, NSPoint(x: start.x + values[2] * CGFloat(i) / 10, y: start.y), window)
            }
            InAppDrag.post(.leftMouseUp, NSPoint(x: start.x + values[2], y: start.y), window)
            try? await Task.sleep(for: .milliseconds(180))
            return "hit=\(hit is TabGrip.Grip ? "tab" : "splitter") sidebar=\(Int(app.panes.navigation)) inbox=\(Int(app.panes.inbox))"
        case "syncing":
            // Read only: the watch ticks on its own timer.
            let w = SyncBacklogWatch.shared
            return "label=\(w.label ?? "-") notice=\(w.notice?.title ?? "-") pending=\(app.workspace.pendingCount) sync=\(app.sync.status) sidebar=\(Int(app.panes.navigation)) header=\(Int(DesktopShellUI.shared.sidebarHeaderWidth.rounded())) headerTop=\(Int(DesktopShellUI.shared.sidebarHeaderTop.rounded()))"
        case "updates":
            let u = AppUpdates.shared
            switch arg {
            case "check": u.checkNow(); return "ok"
            case "auto on", "auto off":
                guard !u.managed else { return "error managed by a profile" }
                u.setAutomatic(arg == "auto on"); return "ok automatic=\(u.automatic)"
            case "install-on-quit":
                guard case .ready = u.phase else { return "error nothing downloaded" }
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { u.installOnQuit() }
                return "ok quitting"
            default:
                return "version=\(u.version) automatic=\(u.automatic) managed=\(u.managed) feed=\(u.feedURL?.absoluteString ?? "-") key=\(u.publicKey == nil ? "no" : "yes") phase=\(u.phase) status=\(u.statusText) log=\(u.log.joined(separator: "; "))"
            }
        case "open-links":
            app.openInAppPreferencePage()
            return DesktopShellUI.shared.lastOpened?.absoluteString ?? "error not connected"
        default:
            return nil
        }
    }
}
#endif
