import AppKit
import SwiftUI
import TangentKit

/// A popover on the app's own surface (`View.panelPopover`). It is a window of its own that takes
/// the keyboard, so fields in it work, and closes on Escape or a click outside. A menu or another
/// popover opened from inside belongs to it.
@MainActor
final class PanelPopover {
    private(set) static var open: [PanelPopover] = []

    let window: PopoverPanelWindow
    private weak var anchor: NSView?
    private let point: UnitPoint?
    /// A place in the anchor's own coordinates, such as a line of text, in place of all of it.
    private let rect: NSRect?
    private let edge: Edge
    private let closed: @MainActor () -> Void
    private let content = PanelPopoverContent()
    private var size = CGSize.zero
    private var isOpen = true

    init?(from anchor: NSView, at point: UnitPoint? = nil, rect: NSRect? = nil, edge: Edge = .bottom, view: AnyView, closed: @escaping @MainActor () -> Void) {
        guard let parent = anchor.window else { return nil }
        (self.anchor, self.point, self.rect, self.edge, self.closed) = (anchor, point, rect, edge, closed)
        window = PopoverPanelWindow(contentRect: .zero, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        window.dressAsPanel(parent.effectiveAppearance)
        content.view = view
        DesktopContextMenu.shared.dismiss()
        AgentHoverCard.shared.close()
        let host = NSHostingView(rootView: PanelPopoverRoot(content: content))
        size = CGSize(width: host.fittingSize.width - 2 * PanelSurface.margin, height: host.fittingSize.height - 2 * PanelSurface.margin)
        host.sizingOptions = []
        window.contentView = host
        content.resized = { [weak self] in self?.resized($0) }
        place()
        parent.addChildWindow(window, ordered: .above)
        window.makeKey()
        Self.open.append(self)
    }

    func update(_ view: AnyView) {
        content.view = view
        if let a = anchor?.window?.effectiveAppearance { window.appearance = a }
    }

    private func resized(_ new: CGSize) {
        guard isOpen, abs(new.width - size.width) > 0.5 || abs(new.height - size.height) > 0.5 else { return }
        size = new
        place()
    }

    /// The control on screen, y down.
    private var control: CGRect {
        guard let anchor else { return .zero }
        if let rect { return ScreenSpace.rect(of: anchor, rect) }
        let r = ScreenSpace.rect(of: anchor)
        guard let point else { return r }
        return CGRect(x: r.minX + r.width * point.x, y: r.minY + r.height * point.y, width: 0, height: 0)
    }

    func place() {
        guard let parent = anchor?.window else { return }
        let r = control
        let side: PanelPlacement.Side = switch edge {
        case .top: .above
        case .bottom: .below
        case .leading: .leading
        case .trailing: .trailing
        }
        let spot = PanelPlacement.attached(size, to: r, side: side, gap: 6, window: ScreenSpace.area(parent), screen: ScreenSpace.screen(at: r, parent))
        window.setFrame(ScreenSpace.flip(spot.frame.insetBy(dx: -PanelSurface.margin, dy: -PanelSurface.margin)), display: true)
        content.height = spot.scrolls ? spot.frame.height : nil
    }

    func close() {
        guard isOpen else { return }
        isOpen = false
        Self.open.filter { $0 !== self && $0.isInside(window) }.forEach { $0.close() }
        Self.open.removeAll { $0 === self }
        DesktopContextMenu.shared.dismiss(from: window)
        let parent = window.parent, wasKey = window.isKeyWindow
        parent?.removeChildWindow(window)
        window.orderOut(nil)
        if wasKey { parent?.makeKey() }
        closed()
    }

    private func isInside(_ w: NSWindow) -> Bool { Self.chain(window).contains { $0 === w } }

    /// A window and the ones it hangs from.
    private static func chain(_ w: NSWindow?) -> [NSWindow] {
        var out: [NSWindow] = [], next = w
        while let w = next { out.append(w); next = w.parent ?? w.sheetParent }
        return out
    }

    /// Escape closes the front popover. `false` when none is open.
    static func closeFront() -> Bool {
        guard let front = open.last, front.window.attachedSheet == nil else { return false }
        front.close()
        return true
    }

    static func closeAll() { open.reversed().forEach { $0.close() } }

    /// Clicks outside close it and go on to what was clicked, except on its own control, which
    /// would only open it again.
    static func handle(_ event: NSEvent) -> NSEvent? {
        guard !open.isEmpty, [.leftMouseDown, .rightMouseDown, .otherMouseDown].contains(event.type), let target = event.window,
              !(target is NSSavePanel), !(target is NSColorPanel), !(target is NSFontPanel) else { return event }
        let windows = chain(target)
        let at = ScreenSpace.point(event)
        var swallow = false
        for p in open.reversed() {
            // The shadow around the panel is outside too.
            let inside = target === p.window ? ScreenSpace.flip(p.window.frame).insetBy(dx: PanelSurface.margin, dy: PanelSurface.margin).contains(at)
                : windows.contains { $0 === p.window }
            if inside { break }
            if target === p.window || (p.point == nil && p.rect == nil && target === p.anchor?.window && p.control.contains(at)) { swallow = true }
            p.close()
        }
        return swallow ? nil : event
    }
}

final class PopoverPanelWindow: NSPanel {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }
}

@MainActor @Observable
private final class PanelPopoverContent {
    var view = AnyView(EmptyView())
    /// Set when the content is taller than the screen allows.
    var height: CGFloat?
    @ObservationIgnored var resized: @MainActor (CGSize) -> Void = { _ in }
}

private struct PanelPopoverRoot: View {
    let content: PanelPopoverContent

    var body: some View {
        content.view
            .fixedSize()
            .onGeometryChange(for: CGSize.self) { $0.size } action: { content.resized($0) }
            .frame(height: content.height, alignment: .top)
            .panelSurface()
            .padding(PanelSurface.margin)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .ignoresSafeArea()
    }
}

/// Sits behind the control while its popover is open, and closes it when the control goes away.
struct PanelPopoverHost<Panel: View>: View {
    @Binding var isPresented: Bool
    let point: UnitPoint?
    let edge: Edge
    @ViewBuilder let panel: () -> Panel
    @Environment(\.self) private var environment

    var body: some View {
        PopoverAnchor(isPresented: $isPresented, point: point, edge: edge, view: AnyView(
            panel().environment(\.closePanel) { isPresented = false }.environment(\.self, environment)))
            .accessibilityHidden(true)
    }
}

private struct PopoverAnchor: NSViewRepresentable {
    @Binding var isPresented: Bool
    let point: UnitPoint?
    let edge: Edge
    let view: AnyView

    final class Anchor: NSView {
        var view = AnyView(EmptyView())
        var open: ((Anchor) -> PanelPopover?)?
        var popover: PanelPopover?
        private var gone = false

        override func hitTest(_ point: NSPoint) -> NSView? { nil }
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            // After this layout pass, when the control has its place.
            if window != nil { DispatchQueue.main.async { [weak self] in self?.show() } }
        }
        private func show() {
            guard !gone, popover == nil, window != nil else { return }
            popover = open?(self)
        }
        func close() {
            gone = true
            popover?.close()
            popover = nil
        }
    }

    func makeNSView(context: Context) -> Anchor {
        let v = Anchor()
        v.view = view
        let (binding, point, edge) = ($isPresented, point, edge)
        v.open = { anchor in
            PanelPopover(from: anchor, at: point, edge: edge, view: anchor.view) { if binding.wrappedValue { binding.wrappedValue = false } }
        }
        return v
    }

    func updateNSView(_ v: Anchor, context: Context) {
        v.view = view
        v.popover?.update(view)
    }

    static func dismantleNSView(_ v: Anchor, coordinator: ()) {
        // Not while SwiftUI is updating: closing writes the binding.
        DispatchQueue.main.async { v.close() }
    }
}

/// The button of a `PanelMenu`, to open below.
@MainActor
final class PanelAnchor { weak var view: NSView? }

struct PanelAnchorView: NSViewRepresentable {
    let anchor: PanelAnchor
    final class Spot: NSView { override func hitTest(_ point: NSPoint) -> NSView? { nil } }
    func makeNSView(context: Context) -> Spot { let v = Spot(); anchor.view = v; return v }
    func updateNSView(_ v: Spot, context: Context) { anchor.view = v }
}

// MARK: - The app's part

/// Watches the mouse for menus and popovers in every window of the app.
@MainActor
enum InAppPanels {
    private static var token: Any?

    static func install() {
        guard token == nil else { return }
        MenuCapture.install()
        let mouse: NSEvent.EventTypeMask = [.leftMouseDown, .rightMouseDown, .otherMouseDown, .leftMouseUp, .rightMouseUp, .leftMouseDragged, .rightMouseDragged, .scrollWheel]
        token = NSEvent.addLocalMonitorForEvents(matching: mouse) { event in
            DesktopContextMenu.shared.handle(event).flatMap(PanelPopover.handle)
        }
    }

    /// Going somewhere else, or opening the command menu, closes what floats over the page.
    static func closeAll() {
        DesktopContextMenu.shared.dismiss()
        PanelPopover.closeAll()
    }
}

struct InAppPanelsHost: ViewModifier {
    @Environment(AppModel.self) private var app

    func body(content: Content) -> some View {
        content
            #if DEBUG
            .overlay { MenuGalleryHost() }  // `menus gallery` (Automation+Menus.swift)
            #endif
            .environment(DesktopContextMenu.shared)
            .onAppear { InAppPanels.install() }
            .onChange(of: app.destination) { InAppPanels.closeAll() }
            .onChange(of: app.accounts.activeId) { InAppPanels.closeAll() }
            .onChange(of: app.palette) { _, new in if new != nil { InAppPanels.closeAll() } }
            .onChange(of: app.newIssue == nil) { _, none in if !none { InAppPanels.closeAll() } }
            .onReceive(NotificationCenter.default.publisher(for: NSApplication.didResignActiveNotification)) { _ in DesktopContextMenu.shared.dismiss() }
            .onReceive(NotificationCenter.default.publisher(for: NSWindow.didResignKeyNotification)) { DesktopContextMenu.shared.dismiss(from: $0.object as? NSWindow) }
            .onReceive(NotificationCenter.default.publisher(for: NSWindow.willCloseNotification)) { DesktopContextMenu.shared.dismiss(from: $0.object as? NSWindow) }
            .onReceive(NotificationCenter.default.publisher(for: NSWindow.didResizeNotification)) { note in
                guard let window = note.object as? NSWindow, !(window is NSPanel) else { return }
                DesktopContextMenu.shared.dismiss(from: window)
                PanelPopover.open.forEach { $0.place() }
            }
    }
}
