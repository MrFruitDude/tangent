import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#endif

extension EnvironmentValues {
    /// Off inside an agent's own card, and wherever a card would be in the way.
    @Entry var showsAgentCards = true
}

extension View {
    /// On the Mac, resting the pointer here shows what the agent is and runs on. There is no
    /// pointer on iPhone: tapping the name opens the same card (`AuthorName`).
    @ViewBuilder func agentHoverCard(_ author: Author?) -> some View {
        #if os(macOS)
        if let author, author.isAgent { modifier(AgentHoverModifier(author: author)) } else { self }
        #else
        self
        #endif
    }
}

#if os(macOS)
private struct AgentHoverModifier: ViewModifier {
    @Environment(AppModel.self) private var app
    @Environment(\.showsAgentCards) private var on
    let author: Author

    func body(content: Content) -> some View {
        if on { content.background(AgentHoverArea(author: author, app: app)) } else { content }
    }
}

private struct AgentHoverArea: NSViewRepresentable {
    let author: Author
    let app: AppModel

    func makeNSView(context: Context) -> AgentHoverAnchor { AgentHoverAnchor() }
    func updateNSView(_ v: AgentHoverAnchor, context: Context) { (v.author, v.app) = (author, app) }
    static func dismantleNSView(_ v: AgentHoverAnchor, coordinator: ()) { AgentHoverCard.shared.close(from: v) }
}

/// Watches the pointer over a name or avatar. Clicks go to what is in front of it.
final class AgentHoverAnchor: NSView {
    var author: Author?
    weak var app: AppModel?

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect], owner: self))
    }

    override func mouseEntered(with event: NSEvent) { AgentHoverCard.shared.entered(self) }
    override func mouseExited(with event: NSEvent) { AgentHoverCard.shared.left() }
}

/// The one card on screen. It is a panel that never becomes key, so that typing goes on
/// undisturbed while the pointer crosses a name.
@MainActor
final class AgentHoverCard {
    static let shared = AgentHoverCard()

    private final class Panel: NSPanel {
        override var canBecomeKey: Bool { false }
        override var canBecomeMain: Bool { false }
    }

    /// The panel is never key, and a view in such a window ignores clicks unless it says otherwise.
    private final class CardView<Content: View>: NSHostingView<Content> {
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    }

    private var panel: Panel?
    private weak var anchor: AgentHoverAnchor?
    private var pending: Task<Void, Never>?
    private var monitor: Any?

    func entered(_ v: AgentHoverAnchor) {
        pending?.cancel()
        // From one name to the next the card follows at once.
        let wait: Duration = panel == nil ? .milliseconds(450) : .milliseconds(120)
        if panel != nil, anchor?.author == v.author, anchor === v { return }
        pending = Task { [weak self, weak v] in
            try? await Task.sleep(for: wait)
            guard !Task.isCancelled, let v else { return }
            self?.show(v)
        }
    }

    /// Time to move the pointer from the name onto the card.
    func left() {
        pending?.cancel()
        pending = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(220))
            if !Task.isCancelled { self?.close() }
        }
    }

    func show(_ v: AgentHoverAnchor) {
        guard let author = v.author, let app = v.app, let window = v.window, window.isVisible else { return }
        close()
        let card = CardView(rootView: AgentProfileCard(author: author)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(Color.cBorder, lineWidth: 1))
            .onHover { inside in inside ? AgentHoverCard.shared.pending?.cancel() : AgentHoverCard.shared.left() }
            .environment(app))
        let size = card.fittingSize
        let p = Panel(contentRect: NSRect(origin: .zero, size: size), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        p.contentView = card
        p.isOpaque = false
        p.backgroundColor = .clear
        p.hasShadow = true
        p.isReleasedWhenClosed = false
        p.appearance = window.effectiveAppearance
        p.setFrameOrigin(Self.origin(size, below: window.convertToScreen(v.convert(v.bounds, to: nil)), on: (window.screen ?? NSScreen.main)?.visibleFrame))
        window.addChildWindow(p, ordered: .above)
        (panel, anchor) = (p, v)
        // Scrolling moves the name away from under the card, and a click is about something else.
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.scrollWheel, .leftMouseDown, .rightMouseDown, .keyDown]) { [weak p] e in
            if e.window !== p { MainActor.assumeIsolated { AgentHoverCard.shared.close() } }
            return e
        }
    }

    func close(from v: AgentHoverAnchor) { if anchor === v { close() } }

    func close() {
        pending?.cancel()
        if let monitor { NSEvent.removeMonitor(monitor) }
        if let panel { panel.parent?.removeChildWindow(panel); panel.orderOut(nil) }
        (panel, monitor, anchor) = (nil, nil, nil)
    }

    /// Below the name, or above it when there is no room, and always on the screen.
    static func origin(_ size: NSSize, below name: NSRect, on screen: NSRect?) -> NSPoint {
        var at = NSPoint(x: name.minX - 8, y: name.minY - 6 - size.height)
        guard let screen else { return at }
        if at.y < screen.minY + 8 { at.y = name.maxY + 6 }
        at.x = min(max(at.x, screen.minX + 8), screen.maxX - size.width - 8)
        return at
    }

    /// For the automation: the card of the first agent on screen with this name.
    func show(named name: String, in window: NSWindow) -> Bool {
        func find(_ v: NSView) -> AgentHoverAnchor? {
            if let a = v as? AgentHoverAnchor, a.author?.name.lowercased() == name.lowercased(), !a.visibleRect.isEmpty { return a }
            return v.subviews.lazy.compactMap(find).first
        }
        guard let root = window.contentView, let v = find(root) else { return false }
        show(v)
        return panel != nil
    }

    var frame: NSRect? { panel?.frame }
    /// For the automation, to press the name on it.
    var window: NSWindow? { panel }
}
#endif
