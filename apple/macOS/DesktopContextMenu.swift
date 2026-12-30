import AppKit
import SwiftUI
import TangentKit

/// The one menu on screen: right-click menus, pull-down menus and pickers. Each level is a small
/// window of its own, so a menu can reach past the edge of a sheet or a small window. Those
/// windows never become key: typing stays where it was, and `KeyMonitor` sends keys here.
///
/// Rows come from an `NSMenu` (a view's own menu, or one MenuCapture.swift took before it opened)
/// or from `PanelMenu`. With VoiceOver on, menus stay the system's.
@MainActor @Observable
final class DesktopContextMenu {
    static let shared = DesktopContextMenu()
    static var active: DesktopContextMenu? { shared.panels.isEmpty ? nil : shared }

    private(set) var panels: [Panel] = []
    /// Where the menu was asked for, in its window from the top left. The row under it stays lit.
    private(set) var sourcePoint: CGPoint?
    @ObservationIgnored private var windows: [MenuPanelWindow] = []
    @ObservationIgnored private weak var host: NSWindow?
    @ObservationIgnored private var control: CGRect?
    @ObservationIgnored private var closed: (@MainActor () -> Void)?
    @ObservationIgnored private var pending: Task<Void, Never>?
    @ObservationIgnored private var keys = MenuKeys()
    @ObservationIgnored private var press: (at: CGPoint, inside: Bool, moved: Bool)?

    @MainActor struct Panel: Identifiable {
        let id = UUID()
        let items: [PanelMenuItem]
        /// On screen, y down from the top of the main display.
        let frame: CGRect
        let scrolls: Bool
        let hasIcons: Bool
        var selected: Int?
        var scrollOffset: CGFloat = 0

        static let inset: CGFloat = 6
        static func height(_ r: PanelMenuItem) -> CGFloat {
            switch r.kind {
            case .separator: 11
            case .title: 26
            case .command: r.subtitle == nil ? 30 : 44
            }
        }
        static func size(_ rows: [PanelMenuItem]) -> CGSize {
            let font = Typeface.platform(13), small = Typeface.platform(11.5)
            func w(_ s: String, _ f: NSFont) -> CGFloat { (s as NSString).size(withAttributes: [.font: f]).width }
            let icons = rows.contains { $0.icon != nil }
            let width = rows.reduce(CGFloat(180)) { width, r in
                guard r.kind != .separator else { return width }
                var row = 2 * inset + 2 * MenuRow.padding + max(w(r.title, font) * 1.03 + 6, r.subtitle.map { w($0, small) } ?? 0)
                if r.kind == .command, icons { row += MenuRow.icon + MenuRow.gap }
                if let d = r.detail { row += 20 + w(d, small) }
                if let s = r.shortcut { row += 26 + w(s, small) }
                if r.tick != .none { row += 26 }
                if r.children != nil { row += 24 }
                return max(width, ceil(row))
            }
            return CGSize(width: min(width, 420), height: rows.reduce(2 * inset) { $0 + height($1) })
        }

        func rowTop(_ index: Int) -> CGFloat { items.prefix(index).reduce(Self.inset) { $0 + Self.height($1) } - scrollOffset }
        /// The row under a point on screen.
        func row(at p: CGPoint) -> Int? {
            guard frame.contains(p) else { return nil }
            var y = frame.minY + Self.inset - scrollOffset
            for (i, r) in items.enumerated() {
                let h = Self.height(r)
                if p.y >= y, p.y < y + h { return i }
                y += h
            }
            return nil
        }
        var choosable: [Int] { items.indices.filter { items[$0].choosable } }
    }

    /// A long list scrolls instead of filling the screen. An issue's whole right-click menu fits.
    static let maxHeight: CGFloat = 660

    // MARK: Opening

    /// Opens below a control. `rect` is on screen, y down (`ScreenSpace`).
    func open(_ rows: [PanelMenuItem], below rect: CGRect, in window: NSWindow, closed: (@MainActor () -> Void)? = nil) {
        show(rows, in: window, control: rect, source: CGPoint(x: rect.midX, y: rect.midY), closed: closed) {
            PanelPlacement.attached($0, to: rect, window: ScreenSpace.area(window), screen: ScreenSpace.screen(at: rect, window), maxHeight: Self.maxHeight)
        }
    }

    /// Opens at the pointer.
    func open(_ rows: [PanelMenuItem], at point: CGPoint, in window: NSWindow) {
        show(rows, in: window, control: nil, source: point) {
            PanelPlacement.at(CGPoint(x: point.x + 3, y: point.y), $0, window: ScreenSpace.area(window),
                              screen: ScreenSpace.screen(at: CGRect(origin: point, size: .zero), window), maxHeight: Self.maxHeight)
        }
    }

    /// Opens a `PanelMenu` from its button.
    func open(_ rows: [PanelMenuItem], from anchor: PanelAnchor) {
        guard let view = anchor.view, let window = view.window else { return }
        if NSWorkspace.shared.isVoiceOverEnabled {
            NativeMenu.make(PanelMenuItem.tidy(rows)).popUp(positioning: nil, at: NSPoint(x: 0, y: view.isFlipped ? view.bounds.maxY + 4 : -4), in: view)
        } else {
            open(rows, below: ScreenSpace.rect(of: view), in: window)
        }
    }

    private func show(_ rows: [PanelMenuItem], in window: NSWindow, control: CGRect?, source: CGPoint, closed: (@MainActor () -> Void)? = nil,
                      place: (CGSize) -> PanelPlacement.Spot) {
        dismiss()
        let rows = PanelMenuItem.tidy(rows)
        guard !rows.isEmpty else { closed?(); return }
        self.closed = closed
        AgentHoverCard.shared.close()
        host = window
        self.control = control
        if window.sheetParent == nil, !(window is PopoverPanelWindow) {
            let frame = ScreenSpace.flip(window.frame)
            sourcePoint = CGPoint(x: source.x - frame.minX, y: source.y - frame.minY)
        }
        keys = MenuKeys()
        if NSEvent.pressedMouseButtons != 0 { press = (ScreenSpace.mouse, false, false) }
        push(rows, place(Panel.size(rows)), selected: nil)
    }

    private func push(_ rows: [PanelMenuItem], _ spot: PanelPlacement.Spot, selected: Int?) {
        guard let host else { return }
        let panel = Panel(items: rows, frame: spot.frame, scrolls: spot.scrolls, hasIcons: rows.contains { $0.icon != nil }, selected: selected)
        panels.append(panel)
        let window = MenuPanelWindow(menus: self, level: panels.count - 1, frame: panel.frame, appearance: host.effectiveAppearance)
        host.addChildWindow(window, ordered: .above)
        windows.append(window)
    }

    private func trim(to count: Int) {
        while windows.count > count {
            let w = windows.removeLast()
            w.parent?.removeChildWindow(w)
            w.orderOut(nil)
        }
        if panels.count > count { panels.removeSubrange(count...) }
    }

    func dismiss() {
        pending?.cancel()
        trim(to: 0)
        (host, control, sourcePoint, press) = (nil, nil, nil, nil)
        let closed = closed
        self.closed = nil
        closed?()
    }

    /// The window a menu belongs to closed, moved to the back or is being resized.
    func dismiss(from window: NSWindow?) { if let window, window === host { dismiss() } }

    // MARK: Pointer

    /// Every mouse event of the app passes here first (`InAppPanels`). `nil` keeps it from the views.
    func handle(_ event: NSEvent) -> NSEvent? {
        let at = ScreenSpace.point(event)
        let secondary = event.type == .rightMouseDown || (event.type == .leftMouseDown && event.modifierFlags.contains(.control))
        if !panels.isEmpty {
            let level = panels.lastIndex { $0.frame.contains(at) }
            switch event.type {
            case .leftMouseDown, .rightMouseDown, .otherMouseDown:
                if level != nil {
                    press = (at, true, false)
                    // A click the automation sent through the window behind stays with the menu.
                    return event.window is MenuPanelWindow ? event : nil
                }
                dismiss()
                if !secondary { return nil }
            case .leftMouseDragged, .rightMouseDragged:
                if let p = press, !p.moved, hypot(p.at.x - at.x, p.at.y - at.y) > 4 { press?.moved = true }
                pointer(at)
                return event
            case .leftMouseUp, .rightMouseUp:
                let p = press
                press = nil
                if let level {
                    // A click on a row, or a press on the control dragged here and let go.
                    if let p, p.inside || p.moved, let row = panels[level].row(at: at) { choose(level, row) }
                    return p?.inside == true && !(event.window is MenuPanelWindow) ? nil : event
                }
                if let p, p.moved, !p.inside, control?.contains(at) != true { dismiss() }
                return event
            case .scrollWheel:
                if level == nil, event.momentumPhase.isEmpty, event.scrollingDeltaY != 0 || event.scrollingDeltaX != 0 { dismiss() }
                return event
            default:
                return event
            }
        }
        if MenuCapture.click(event) { return nil }
        guard secondary, !NSWorkspace.shared.isVoiceOverEnabled, let window = event.window, !(window is MenuPanelWindow),
              let frame = window.contentView?.superview ?? window.contentView else { return event }
        var view = frame.hitTest(frame.superview?.convert(event.locationInWindow, from: nil) ?? event.locationInWindow)
        while let current = view {
            // Leave spelling, Services, text selection and custom editor menus to AppKit.
            if current is NSText || current is NSTextField { return event }
            if let menu = current.menu(for: event) {
                guard let rows = NativeMenu.rows(menu) else { return event }
                open(rows, at: at, in: window)
                return nil
            }
            view = current.superview
        }
        return event
    }

    /// The pointer moved, over a panel or not.
    func pointer(_ at: CGPoint) {
        guard let level = panels.lastIndex(where: { $0.frame.contains(at) }), let row = panels[level].row(at: at) else { return }
        hover(level, row)
    }

    func hover(_ level: Int, _ index: Int) {
        guard panels.indices.contains(level), panels[level].items.indices.contains(index) else { return }
        let item = panels[level].items[index]
        let hasChild = panels.count > level + 1
        if panels[level].selected == index, hasChild || item.children == nil { pending?.cancel(); return }
        if !hasChild {
            if panels[level].selected == index { return }  // its submenu is on the way
            panels[level].selected = item.choosable ? index : nil
        }
        pending?.cancel()
        guard hasChild || (item.children != nil && item.enabled) else { return }
        // Keep the parent highlighted during diagonal travel into its child.
        pending = Task { @MainActor [weak self] in
            do { try await Task.sleep(for: .milliseconds(hasChild ? 145 : 90)) } catch { return }
            guard let self, panels.indices.contains(level) else { return }
            panels[level].selected = item.choosable ? index : nil
            openChild(level, keyboard: false)
        }
    }

    private func openChild(_ level: Int, keyboard: Bool) {
        trim(to: level + 1)
        let parent = panels[level]
        guard let i = parent.selected, let children = parent.items[i].children, let host else { return }
        let rows = PanelMenuItem.tidy(children())
        guard !rows.isEmpty else { return }
        // Its first row lines up with the row it came from.
        let row = CGRect(x: parent.frame.minX, y: parent.frame.minY + parent.rowTop(i) - Panel.inset, width: parent.frame.width, height: Panel.height(parent.items[i]))
        let spot = PanelPlacement.attached(Panel.size(rows), to: row, side: .trailing, gap: 2, window: ScreenSpace.area(host),
                                           screen: ScreenSpace.screen(at: parent.frame, host), maxHeight: Self.maxHeight)
        push(rows, spot, selected: keyboard ? rows.firstIndex { $0.choosable } : nil)
    }

    func choose(_ level: Int, _ index: Int) {
        guard panels.indices.contains(level), panels[level].items.indices.contains(index) else { return }
        let item = panels[level].items[index]
        guard item.choosable else { return }
        pending?.cancel()
        if item.children != nil {
            if panels[level].selected == index, panels.count > level + 1 { return }
            panels[level].selected = index
            openChild(level, keyboard: false)
        } else {
            dismiss()
            item.action()
        }
    }

    func scrolled(_ level: Int, to offset: CGFloat) {
        guard panels.indices.contains(level), panels[level].scrollOffset != offset else { return }
        panels[level].scrollOffset = offset
        trim(to: level + 1)
    }

    // MARK: Keys

    func key(_ key: String, code: UInt16, modifiers: NSEvent.ModifierFlags) -> Bool {
        guard let panel = panels.last else { return false }
        pending?.cancel()
        let level = panels.count - 1
        let rows = panel.choosable
        switch code {
        case 53, 123:
            if level > 0 { trim(to: level) } else if code == 53 { dismiss() }
        case 124:
            if let i = panel.selected, panel.items[i].children != nil { openChild(level, keyboard: true) }
        case 36, 76, 49:
            guard let i = panel.selected else { break }
            if panel.items[i].children != nil { openChild(level, keyboard: true) } else { choose(level, i) }
        case 125, 126:
            panels[level].selected = MenuKeys.step(from: panel.selected, by: code == 125 ? 1 : -1, choosable: rows)
        case 115, 116: panels[level].selected = rows.first
        case 119, 121: panels[level].selected = rows.last
        case 48: break
        default:
            guard !key.isEmpty else { return true }
            let hint = NativeMenu.shortcut(key, modifiers)
            if !modifiers.isDisjoint(with: [.command, .control, .option]) || hint.count == 1, let i = rows.first(where: { panel.items[$0].shortcut == hint }) {
                choose(level, i)
            } else if !modifiers.isDisjoint(with: [.command, .control]) {
                dismiss()
                return false
            } else if let i = keys.type(key, from: panel.selected, titles: rows.map { ($0, panel.items[$0].title) }) {
                panels[level].selected = i
            }
        }
        return true
    }
}

// MARK: - Native menus as rows

/// Reads an `NSMenu` into rows, and makes one from rows for VoiceOver.
@MainActor
enum NativeMenu {
    /// `nil` for a menu whose rows only AppKit can draw (one with custom views).
    static func rows(_ menu: NSMenu) -> [PanelMenuItem]? {
        // SwiftUI fills a submenu, or a split button's menu, only when asked for its rows.
        if menu.items.isEmpty { menu.delegate?.menuNeedsUpdate?(menu) }
        menu.update()
        let hold = Hold(menu)
        let items = menu.items.filter { !$0.isHidden && !$0.isAlternate }
        guard !items.contains(where: { $0.view != nil }) else { return nil }
        // Among values to pick from (a status, a person) a word is a name, not a command.
        let values = items.split { $0.isSeparatorItem || $0.isSectionHeader }.filter { $0.contains { $0.state != .off } }.reduce(into: Set<ObjectIdentifier>()) { $0.formUnion($1.map(ObjectIdentifier.init)) }
        let rows = items.compactMap { item -> PanelMenuItem? in
            if item.isSeparatorItem { return .separator }
            let title = item.title.trimmingCharacters(in: .whitespacesAndNewlines)
            if item.isSectionHeader { return title.isEmpty ? nil : .title(title) }
            guard !title.isEmpty || item.image != nil else { return nil }
            var row = PanelMenuItem(title: title.replacingOccurrences(of: "\n", with: " "), subtitle: item.subtitle.flatMap { $0.isEmpty ? nil : $0 })
            row.icon = item.image.map { .image($0, template: $0.isTemplate) }
            if row.icon == nil { row.icon = MenuWording.glyph(title, amongValues: values.contains(ObjectIdentifier(item))).map(PanelMenuItem.Icon.glyph) }
            row.shortcut = item.keyEquivalent.isEmpty ? nil : shortcut(item.keyEquivalent, item.keyEquivalentModifierMask)
            row.tick = item.state == .on ? .on : item.state == .mixed ? .mixed : .none
            row.enabled = item.isEnabled
            row.destructive = isDestructive(item)
            if let sub = item.submenu {
                row.children = { hold.keep(sub); return NativeMenu.rows(sub) ?? [] }
            } else {
                row.action = {
                    hold.keep(menu)
                    let i = menu.index(of: item)
                    if i >= 0 { menu.performActionForItem(at: i) }
                    else if let action = item.action { NSApp.sendAction(action, to: item.target, from: item) }
                }
            }
            return row
        }
        return rows.contains { $0.kind == .command } ? rows : nil
    }

    /// SwiftUI drops a button's destructive role on the way to AppKit, so the wording decides.
    private static func isDestructive(_ item: NSMenuItem) -> Bool {
        item.submenu == nil && item.state == .off && MenuWording.isDestructive(item.title)
    }

    static func shortcut(_ key: String, _ flags: NSEvent.ModifierFlags) -> String {
        let name = switch key {
        case "\r": "↩"
        case "\u{8}", "\u{7F}": "⌫"
        case "\u{1B}": "esc"
        case " ": "Space"
        case "\u{F700}": "↑"
        case "\u{F701}": "↓"
        default: key.uppercased()
        }
        return (flags.contains(.control) ? "⌃" : "") + (flags.contains(.option) ? "⌥" : "")
            + (flags.contains(.shift) || (key != key.lowercased()) ? "⇧" : "") + (flags.contains(.command) ? "⌘" : "") + name
    }

    static func make(_ rows: [PanelMenuItem]) -> NSMenu {
        let menu = NSMenu()
        menu.autoenablesItems = false
        for r in rows {
            switch r.kind {
            case .separator: menu.addItem(.separator())
            case .title: menu.addItem(.sectionHeader(title: r.title))
            case .command:
                let item = NSMenuItem(title: [r.title, r.detail].compactMap { $0 }.joined(separator: "  "), action: #selector(Target.fire), keyEquivalent: "")
                let target = Target(r.action)
                (item.target, item.representedObject) = (target, target)
                item.isEnabled = r.enabled
                item.subtitle = r.subtitle
                item.state = r.tick == .on ? .on : r.tick == .mixed ? .mixed : .off
                if let children = r.children { item.submenu = make(PanelMenuItem.tidy(children())) }
                menu.addItem(item)
            }
        }
        return menu
    }

    private final class Target: NSObject {
        let action: @MainActor () -> Void
        init(_ action: @escaping @MainActor () -> Void) { self.action = action }
        @objc @MainActor func fire() { action() }
    }

    /// Menu items point at their targets weakly. A menu that never opened has nobody else to
    /// keep them until a row is chosen.
    @MainActor private final class Hold {
        private var kept: [AnyObject] = []
        init(_ menu: NSMenu) { keep(menu) }
        func keep(_ menu: NSMenu) {
            if !kept.contains(where: { $0 === menu }) { kept.append(menu) }
            if let d = menu.delegate { kept.append(d) }
            for i in menu.items { if let t = i.target { kept.append(t) } }
        }
    }
}

// MARK: - Windows

/// Holds one level of a menu. Never key, so the text field or list behind keeps the keyboard.
final class MenuPanelWindow: NSPanel {
    override var canBecomeKey: Bool { false }
    override var canBecomeMain: Bool { false }

    init(menus: DesktopContextMenu, level: Int, frame: CGRect, appearance: NSAppearance) {
        let outer = frame.insetBy(dx: -PanelSurface.margin, dy: -PanelSurface.margin)
        super.init(contentRect: ScreenSpace.flip(outer), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        dressAsPanel(appearance)
        let host = MenuHostView(rootView: MenuPanelView(menus: menus, level: level).padding(PanelSurface.margin))
        host.sizingOptions = []
        host.moved = { [weak menus] in menus?.pointer($0) }
        contentView = host
    }
}

extension NSPanel {
    /// Clear, without the system's glass or shadow, and there as long as its window is.
    func dressAsPanel(_ appearance: NSAppearance) {
        isOpaque = false
        backgroundColor = .clear
        hasShadow = false
        hidesOnDeactivate = false
        isReleasedWhenClosed = false
        animationBehavior = .none
        self.appearance = appearance
    }
}

/// Follows the pointer even while another window is key.
private final class MenuHostView<Content: View>: NSHostingView<Content> {
    var moved: ((CGPoint) -> Void)?
    private var area: NSTrackingArea?

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let area { removeTrackingArea(area) }
        let a = NSTrackingArea(rect: .zero, options: [.mouseMoved, .mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self)
        addTrackingArea(a)
        area = a
    }
    override func mouseMoved(with event: NSEvent) { super.mouseMoved(with: event); moved?(ScreenSpace.point(event)) }
    override func mouseEntered(with event: NSEvent) { super.mouseEntered(with: event); moved?(ScreenSpace.point(event)) }
}

/// Screen places with y growing downwards from the top of the main display, as `PanelPlacement` wants.
@MainActor
enum ScreenSpace {
    private static var top: CGFloat { NSScreen.screens.first?.frame.maxY ?? 0 }
    /// Between AppKit's space and this one, either way.
    static func flip(_ r: CGRect) -> CGRect { CGRect(x: r.minX, y: top - r.maxY, width: r.width, height: r.height) }
    static func point(_ event: NSEvent) -> CGPoint {
        let p = event.window?.convertPoint(toScreen: event.locationInWindow) ?? NSEvent.mouseLocation
        return CGPoint(x: p.x, y: top - p.y)
    }
    static var mouse: CGPoint { CGPoint(x: NSEvent.mouseLocation.x, y: top - NSEvent.mouseLocation.y) }
    static func rect(of view: NSView, _ part: NSRect? = nil) -> CGRect {
        view.window.map { flip($0.convertToScreen(view.convert(part ?? view.bounds, to: nil))) } ?? .zero
    }
    /// Where panels of a window should stay. A popover's panels may use the window behind it.
    static func area(_ window: NSWindow) -> CGRect {
        var w = window
        while w is PopoverPanelWindow, let p = w.parent { w = p }
        return flip(w.frame).insetBy(dx: 6, dy: 6)
    }
    static func screen(at rect: CGRect, _ window: NSWindow) -> CGRect {
        let p = NSPoint(x: rect.midX, y: top - rect.midY)
        let screen = NSScreen.screens.first { $0.frame.contains(p) } ?? window.screen ?? NSScreen.main
        return screen.map { flip($0.visibleFrame).insetBy(dx: 4, dy: 4) } ?? flip(window.frame)
    }
}

// MARK: - Drawing

private struct MenuPanelView: View {
    let menus: DesktopContextMenu
    let level: Int

    var body: some View {
        if menus.panels.indices.contains(level) {
            let panel = menus.panels[level]
            list(panel)
                .frame(width: panel.frame.width, height: panel.frame.height, alignment: .top)
                .panelSurface()
        }
    }

    @ViewBuilder
    private func list(_ panel: DesktopContextMenu.Panel) -> some View {
        let rows = ForEach(panel.items.indices, id: \.self) { i in
            MenuRow(item: panel.items[i], selected: panel.selected == i, hasIcons: panel.hasIcons)
                .frame(height: DesktopContextMenu.Panel.height(panel.items[i]))
                .accessibilityAction { menus.choose(level, i) }
                .id(i)
        }
        if panel.scrolls {
            ScrollViewReader { proxy in
                ScrollView { LazyVStack(spacing: 0) { rows }.padding(DesktopContextMenu.Panel.inset) }
                    .onScrollGeometryChange(for: CGFloat.self) { $0.contentOffset.y } action: { _, y in menus.scrolled(level, to: y) }
                    .onAppear {
                        // A long picker opens where its value is.
                        if let i = panel.items.firstIndex(where: { $0.tick == .on }), !visible(i, panel) { proxy.scrollTo(i, anchor: .center) }
                    }
                    .onChange(of: panel.selected) { _, i in if let i, !visible(i, panel) { proxy.scrollTo(i) } }
            }
        } else {
            VStack(spacing: 0) { rows }.padding(DesktopContextMenu.Panel.inset)
        }
    }

    private func visible(_ i: Int, _ panel: DesktopContextMenu.Panel) -> Bool {
        let y = panel.rowTop(i)
        return y >= 0 && y + DesktopContextMenu.Panel.height(panel.items[i]) <= panel.frame.height
    }
}

/// A command, a section title or a separator.
struct MenuRow: View {
    static let padding: CGFloat = 8, icon: CGFloat = 16, gap: CGFloat = 8
    let item: PanelMenuItem
    let selected: Bool
    let hasIcons: Bool

    var body: some View {
        switch item.kind {
        case .separator:
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).frame(maxHeight: .infinity)
                .padding(.horizontal, -DesktopContextMenu.Panel.inset).accessibilityHidden(true)
        case .title:
            Text(item.title).font(.inter(11.5, .medium)).foregroundStyle(Color.cText3).lineLimit(1)
                .padding(.horizontal, Self.padding).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
                .accessibilityAddTraits(.isHeader)
        case .command:
            command
        }
    }

    private var ink: Color {
        if !item.enabled { return .cText3 }
        return item.destructive ? .cMenuDestructive : .cText
    }

    private var command: some View {
        HStack(spacing: 0) {
            if hasIcons {
                iconView.frame(width: Self.icon, height: Self.icon)
                    .foregroundStyle(item.enabled && !item.destructive ? (selected ? Color.cText : Color.cText2) : ink)
                    .opacity(item.enabled ? 1 : 0.6)
                    .padding(.trailing, Self.gap)
            }
            VStack(alignment: .leading, spacing: 1) {
                Text(item.title).font(.inter(13)).foregroundStyle(ink).lineLimit(1).truncationMode(.tail)
                if let s = item.subtitle { Text(s).font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(1) }
            }
            Spacer(minLength: 4)
            if let d = item.detail { Text(d).font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(1).fixedSize() }
            if let s = item.shortcut {
                Text(s).font(.inter(11, .medium)).foregroundStyle(Color.cText3)
                    .padding(.horizontal, 5).frame(height: 18).background(Color.cKeycapFill, in: RoundedRectangle(cornerRadius: 4))
                    .fixedSize().padding(.leading, 6)
            }
            if item.tick != .none {
                Image(systemName: item.tick == .on ? "checkmark" : "minus").font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(item.enabled ? Color.cText : Color.cText3).frame(width: 16).padding(.leading, 8)
            }
            if item.children != nil {
                Glyph(name: "chevron-right", size: 13).foregroundStyle(Color.cText3).padding(.leading, 8)
            }
        }
        .padding(.horizontal, Self.padding)
        .frame(maxHeight: .infinity)
        .background(selected ? Color.cMenuActive : .clear, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
        .contentShape(Rectangle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel([item.title, item.subtitle, item.detail].compactMap { $0 }.joined(separator: ", "))
        .accessibilityAddTraits(item.tick == .on ? [.isButton, .isSelected] : .isButton)
    }

    @ViewBuilder private var iconView: some View {
        switch item.icon {
        case .glyph(let name): Glyph(name: name, size: 15)
        case .symbol(let name): Image(systemName: name).resizable().scaledToFit().frame(width: 14, height: 14)
        case .image(let image, let template):
            Image(nsImage: image).resizable().renderingMode(template ? .template : .original).scaledToFit().frame(width: 14, height: 14)
        case .view(let v): v
        case nil: Color.clear
        }
    }
}

private extension Color {
    /// Red that reads on the white panel and on the dark one.
    static let cMenuDestructive = Color(PlatformColor.dynamic(0xC52828, 0xF2777A))
}
