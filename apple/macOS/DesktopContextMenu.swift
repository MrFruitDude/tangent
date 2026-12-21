import AppKit
import SwiftUI

/// Present the menu supplied by the clicked view. Keep the NSMenu alive until
/// dispatch so AppKit and SwiftUI retain their original targets and bindings.
@MainActor @Observable
final class DesktopContextMenu {
    static weak var active: DesktopContextMenu?
    private(set) var panels: [Panel] = []
    private(set) var sourcePoint: CGPoint?
    private var pending: Task<Void, Never>?
    fileprivate weak var window: NSWindow?
    private var bounds = CGRect.zero
    private var prefix = ""
    private var lastTyped = Date.distantPast

    @MainActor
    struct Panel: Identifiable {
        let id = UUID()
        let menu: NSMenu
        let items: [NSMenuItem]
        let frame: CGRect
        let scrolls: Bool
        var selected: Int?
        var scrollOffset: CGFloat = 0

        func rowTop(_ index: Int) -> CGFloat {
            items.prefix(index).reduce(6.5) { $0 + ($1.isSeparatorItem ? 12 : 32) } - scrollOffset
        }

        init?(_ menu: NSMenu, point: CGPoint, bounds: CGRect, parent: CGRect? = nil) {
            menu.update()
            var rows: [NSMenuItem] = []
            for item in menu.items where !item.isHidden && !item.isAlternate {
                if item.isSeparatorItem {
                    if rows.last?.isSeparatorItem == false { rows.append(item) }
                } else {
                    guard !item.title.isEmpty, item.view == nil else { return nil }
                    rows.append(item)
                }
            }
            if rows.last?.isSeparatorItem == true { rows.removeLast() }
            guard !rows.isEmpty else { return nil }
            self.menu = menu
            items = rows
            let font = Typeface.platform(13)
            let width = min(bounds.width, 420, rows.reduce(CGFloat(172)) { width, item in
                let text = (item.title as NSString).size(withAttributes: [.font: font]).width
                let end: CGFloat = item.submenu != nil ? 40 : item.keyEquivalent.isEmpty ? 21 : 76
                return max(width, ceil(38 + text + end))
            })
            let full = rows.reduce(CGFloat(13)) { $0 + ($1.isSeparatorItem ? 12 : 32) }
            let height = min(full, bounds.height)
            scrolls = full > height
            var x = point.x
            if x + width > bounds.maxX { x = (parent?.minX ?? point.x) - width }
            frame = CGRect(x: max(bounds.minX, min(x, bounds.maxX - width)),
                           y: max(bounds.minY, min(point.y, bounds.maxY - height)), width: width, height: height)
        }
    }

    func dismiss() {
        pending?.cancel()
        panels = []
        window = nil
        sourcePoint = nil
        if Self.active === self { Self.active = nil }
    }

    func handle(_ event: NSEvent, in window: NSWindow) -> NSEvent? {
        let point = CGPoint(x: event.locationInWindow.x, y: window.frame.height - event.locationInWindow.y)
        let secondary = event.type == .rightMouseDown || (event.type == .leftMouseDown && event.modifierFlags.contains(.control))
        if !panels.isEmpty {
            if panels.contains(where: { $0.frame.contains(point) }) { return secondary ? nil : event }
            dismiss()
            if !secondary { return event.type == .scrollWheel ? event : nil }
        }
        guard secondary, !NSWorkspace.shared.isVoiceOverEnabled, let frame = window.contentView?.superview else { return event }
        var view = frame.hitTest(frame.convert(event.locationInWindow, from: nil))
        while let current = view {
            // Leave spelling, Services, text selection and custom editor menus to AppKit.
            if current is NSText || current is NSTextField { return event }
            if let menu = current.menu(for: event) {
                bounds = CGRect(origin: .zero, size: window.frame.size).insetBy(dx: 6, dy: 6)
                guard let panel = Panel(menu, point: CGPoint(x: point.x + 3, y: point.y), bounds: bounds) else { return event }
                Self.active?.dismiss()
                Self.active = self
                self.window = window
                sourcePoint = point
                prefix = ""
                panels = [panel]
                return nil
            }
            view = current.superview
        }
        return event
    }

    func hover(_ level: Int, _ index: Int) {
        guard panels.indices.contains(level), panels[level].items.indices.contains(index) else { return }
        pending?.cancel()
        let item = panels[level].items[index]
        let hasChild = panels.count > level + 1
        if hasChild, panels[level].selected == index { return }
        if !hasChild {
            panels[level].selected = item.isEnabled ? index : nil
            if item.submenu == nil { return }
        }
        // Keep the parent highlighted during diagonal travel into its child.
        pending = Task { @MainActor [weak self] in
            do { try await Task.sleep(for: .milliseconds(145)) } catch { return }
            guard let self, panels.indices.contains(level) else { return }
            panels[level].selected = item.isEnabled ? index : nil
            openChild(level, keyboard: false)
        }
    }

    private func openChild(_ level: Int, keyboard: Bool) {
        panels.removeSubrange((level + 1)...)
        let parent = panels[level]
        guard let i = parent.selected, let menu = parent.items[i].submenu else { return }
        let origin = CGPoint(x: parent.frame.maxX, y: parent.frame.minY + parent.rowTop(i) - 6.5)
        guard var child = Panel(menu, point: origin, bounds: bounds, parent: parent.frame) else { return }
        if keyboard { child.selected = child.items.firstIndex { !$0.isSeparatorItem && $0.isEnabled } }
        panels.append(child)
    }

    func choose(_ level: Int, _ index: Int) {
        guard panels.indices.contains(level), panels[level].items.indices.contains(index) else { return }
        let panel = panels[level], item = panel.items[index]
        guard item.isEnabled, !item.isSeparatorItem else { return }
        pending?.cancel()
        if item.submenu != nil {
            panels[level].selected = index
            openChild(level, keyboard: true)
        } else {
            dismiss()
            let target = panel.menu.index(of: item)
            if target >= 0 { panel.menu.performActionForItem(at: target) }
        }
    }

    func scrolled(_ level: Int, to offset: CGFloat) {
        guard panels.indices.contains(level) else { return }
        panels[level].scrollOffset = offset
        if panels.count > level + 1 { panels.removeSubrange((level + 1)...) }
    }

    func key(_ key: String, code: UInt16, modifiers: NSEvent.ModifierFlags) -> Bool {
        guard let panel = panels.last else { return false }
        pending?.cancel()
        let level = panels.count - 1
        let available = panel.items.indices.filter { !panel.items[$0].isSeparatorItem && panel.items[$0].isEnabled }
        switch code {
        case 53, 123:
            if level > 0 { panels.removeLast() } else if code == 53 { dismiss() }
        case 124:
            if let i = panel.selected, panel.items[i].submenu != nil { openChild(level, keyboard: true) }
        case 36, 76, 49:
            if let i = panel.selected { choose(level, i) }
        case 125, 126:
            guard !available.isEmpty else { return true }
            let next = code == 125
            let start = panel.selected.flatMap { available.firstIndex(of: $0) } ?? (next ? -1 : 0)
            panels[level].selected = available[(start + (next ? 1 : -1) + available.count) % available.count]
        default:
            let mask: NSEvent.ModifierFlags = [.command, .control, .shift, .option]
            if !key.isEmpty, let i = available.first(where: {
                let item = panel.items[$0]
                return item.keyEquivalent.lowercased() == key && item.keyEquivalentModifierMask.intersection(mask) == modifiers.intersection(mask)
            }) { choose(level, i) }
            else if !modifiers.isDisjoint(with: [.command, .control]) { dismiss(); return false }
            else if !key.isEmpty {
                prefix = (Date().timeIntervalSince(lastTyped) < 0.65 ? prefix : "") + key
                lastTyped = Date()
                if let i = available.first(where: { panel.items[$0].title.lowercased().hasPrefix(prefix) }) { panels[level].selected = i }
            }
        }
        return true
    }
}

/// The monitor belongs to this window only. No extra window, focus change or
/// mouse tracking loop, and ordinary left clicks and drags pass through.
private struct MenuWindow: NSViewRepresentable {
    let menus: DesktopContextMenu
    final class Anchor: NSView {
        var token: Any?
        override func hitTest(_ point: NSPoint) -> NSView? { nil }
    }
    func makeNSView(context: Context) -> Anchor {
        let anchor = Anchor()
        anchor.token = NSEvent.addLocalMonitorForEvents(matching: [.rightMouseDown, .leftMouseDown, .otherMouseDown, .scrollWheel]) { [weak anchor] event in
            guard let window = anchor?.window, window === event.window else { return event }
            return menus.handle(event, in: window)
        }
        return anchor
    }
    func updateNSView(_ nsView: Anchor, context: Context) {}
    static func dismantleNSView(_ nsView: Anchor, coordinator: ()) {
        if let token = nsView.token { NSEvent.removeMonitor(token) }
    }
}

struct DesktopContextOverlay: View {
    let menus: DesktopContextMenu
    @Environment(AppModel.self) private var app

    var body: some View {
        ZStack(alignment: .topLeading) {
            MenuWindow(menus: menus).allowsHitTesting(false)
            ForEach(Array(menus.panels.enumerated()), id: \.element.id) { level, panel in
                menu(panel, level: level)
                    .frame(width: panel.frame.width, height: panel.frame.height)
                    .background(RoundedRectangle(cornerRadius: 12).fill(Color.cPanelRaised)
                        .shadow(color: .black.opacity(0.07), radius: 7, y: 3)
                        .shadow(color: .black.opacity(0.04), radius: 1, y: 1))
                    .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorder, lineWidth: Tokens.hairline))
                    .contentShape(Rectangle())
                    .offset(x: panel.frame.minX, y: panel.frame.minY)
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didResignActiveNotification)) { _ in menus.dismiss() }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.didResignKeyNotification)) { note in
            if let window = note.object as? NSWindow, window === menus.window { menus.dismiss() }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSWindow.willStartLiveResizeNotification)) { note in
            if let window = note.object as? NSWindow, window === menus.window { menus.dismiss() }
        }
        .onChange(of: app.destination) { menus.dismiss() }
        .onChange(of: app.accounts.activeId) { menus.dismiss() }
        .onDisappear { menus.dismiss() }
    }

    @ViewBuilder
    private func menu(_ panel: DesktopContextMenu.Panel, level: Int) -> some View {
        let rows = VStack(spacing: 0) {
            ForEach(Array(panel.items.enumerated()), id: \.offset) { index, item in
                if item.isSeparatorItem {
                    Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).frame(height: 12)
                } else {
                    Button { menus.choose(level, index) } label: {
                        ContextCommand(item: item, selected: panel.selected == index)
                    }
                    .buttonStyle(.plain).disabled(!item.isEnabled)
                    .accessibilityLabel(item.title)
                    .accessibilityAddTraits(item.state == .on ? .isSelected : [])
                    .padding(.horizontal, 6.5)
                    .onHover { inside in if inside { menus.hover(level, index) } }
                    .id(index)
                }
            }
        }.padding(.vertical, 6.5)
        if panel.scrolls {
            ScrollViewReader { proxy in
                ScrollView { rows }
                    .onScrollGeometryChange(for: CGFloat.self) { $0.contentOffset.y } action: { _, y in menus.scrolled(level, to: y) }
                    .onChange(of: panel.selected) { _, i in if let i { proxy.scrollTo(i) } }
            }
        } else { rows }
    }
}

private struct ContextCommand: View {
    let item: NSMenuItem
    let selected: Bool
    private var shortcut: String {
        guard !item.keyEquivalent.isEmpty else { return "" }
        let flags = item.keyEquivalentModifierMask
        return (flags.contains(.control) ? "⌃" : "") + (flags.contains(.option) ? "⌥" : "")
            + (flags.contains(.shift) ? "⇧" : "") + (flags.contains(.command) ? "⌘" : "") + item.keyEquivalent.uppercased()
    }

    var body: some View {
        HStack(spacing: 0) {
            icon.frame(width: 15, height: 16)
                .foregroundStyle(selected ? Color.cText : Color.cText2)
            Text(item.title).font(.inter(13)).tracking(0.06).lineLimit(1).truncationMode(.tail).padding(.leading, 8)
                .foregroundStyle(selected ? Color.cText : Color.cText.opacity(0.91))
            Spacer(minLength: 4)
            if item.submenu != nil {
                Image(systemName: "triangle.fill").font(.system(size: 6))
                    .rotationEffect(.degrees(90)).frame(width: 10).foregroundStyle(Color.cText3)
            } else if !shortcut.isEmpty {
                Text(shortcut).font(.inter(11, .medium)).foregroundStyle(Color.cText2)
                    .padding(.horizontal, 4).frame(height: 18).background(Color.cKeycapFill, in: RoundedRectangle(cornerRadius: 4))
                    .fixedSize()
            }
        }
        .padding(.horizontal, 8.5)
        .frame(height: 32)
        .background(selected ? Color.cMenuActive : .clear, in: RoundedRectangle(cornerRadius: 8))
        .contentShape(Rectangle())
    }

    @ViewBuilder private var icon: some View {
        if item.state != .off {
            Image(systemName: item.state == .on ? "checkmark" : "minus").font(.system(size: 12, weight: .semibold))
        } else if item.title == "Copy link" || item.title == "Copy URL" {
            Glyph(name: "link", size: 15)
        } else if item.title == "Open in new tab" {
            ZStack(alignment: .bottomTrailing) {
                RoundedRectangle(cornerRadius: 2.5).strokeBorder(lineWidth: 1.5).frame(width: 14, height: 8).padding(.bottom, 2)
                Image(systemName: "plus").font(.system(size: 8, weight: .bold))
                    .background(selected ? Color.cMenuActive : Color.cPanelRaised)
            }
        } else if item.title == "Discard all drafts" {
            ZStack(alignment: .bottomTrailing) {
                RoundedRectangle(cornerRadius: 2).strokeBorder(lineWidth: 1.5).frame(width: 13, height: 14)
                    .overlay(alignment: .topLeading) {
                        VStack(alignment: .leading, spacing: 1.75) {
                            Capsule().frame(width: 6, height: 1.5)
                            Capsule().frame(width: 4, height: 1.5)
                        }.padding(3.5)
                    }
                Image(systemName: "xmark").font(.system(size: 7, weight: .heavy))
                    .padding(1).background(selected ? Color.cMenuActive : Color.cPanelRaised)
                    .offset(x: 2, y: 1)
            }
        } else if item.title == "Customize sidebar…" {
            ZStack(alignment: .topTrailing) {
                RoundedRectangle(cornerRadius: 3).strokeBorder(lineWidth: 1.5).frame(width: 14, height: 12)
                    .overlay(alignment: .leading) { RoundedRectangle(cornerRadius: 2).frame(width: 5, height: 11) }
                Capsule().frame(width: 2.5, height: 10)
                    .padding(1).background(selected ? Color.cMenuActive : Color.cPanelRaised)
                    .rotationEffect(.degrees(45)).offset(x: -1, y: -2)
            }
        } else if let symbol = Self.symbols[item.title] {
            Image(systemName: symbol).resizable().scaledToFit().frame(width: 14, height: 14)
                .fontWeight(.semibold)
        } else if let image = item.image {
            Image(nsImage: image).resizable().renderingMode(.template).scaledToFit().frame(width: 14, height: 14)
        } else { Color.clear }
    }

    private static let symbols = [
        "Visibility": "eye.fill", "Badge": "app.badge",
        "Mark all as read": "checkmark.circle", "New issue": "plus", "Archive": "archivebox",
        "Add to favorites": "star", "Remove from favorites": "star.slash", "Remove favorite": "star.slash",
        "Move to": "folder", "Move up": "arrow.up", "Move down": "arrow.down", "New folder…": "folder.badge.plus",
        "Projects": "cube", "Cycles": "arrow.triangle.2.circlepath", "Views": "square.3.layers.3d",
        "Members": "person.2", "Teams": "person.3", "Team settings": "gearshape", "Copy team key": "doc.on.doc",
        "Rename…": "pencil", "Delete folder": "trash", "Explore teams": "person.3"
    ]
}
