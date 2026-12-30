import SwiftUI
import AppKit
import TangentKit

// The desktop shell's views: pinned tabs kept across restarts,
// the tab menu, the pending-sync clock behind "Syncing n", and the Desktop app settings rows for
// automatic updates and opening links in the app.

/// Keeps this account's pinned tabs: restores them after a launch or sign-in, saves them when they
/// change, and starts the updater once (MOB-25, MOB-06).
struct DesktopShellHost: ViewModifier {
    @Environment(AppModel.self) private var app

    func body(content: Content) -> some View {
        let account = "\(app.sync.config?.url.absoluteString ?? "")|\(app.workspace.meId ?? "")"
        let pinned = app.tabSet.tabs.filter(\.pinned).map { $0.id.uuidString + (LocationCodec.encode($0.location) ?? "") }.joined()
        content
            .task(id: account) {
                guard !app.needsConnection, app.workspace.meId != nil else { return }
                app.restorePinnedTabs()
            }
            .onChange(of: pinned) { app.savePinnedTabs() }
            // A pinned tab never navigates, but its place can change in place (a view tab, scope).
            .onChange(of: app.tabSet.activePinned ? app.location : nil) { app.savePinnedTabs() }
            .onAppear { AppUpdates.shared.start() }
    }
}

/// A tab's menu (right-click): pin, close in batches, reopen.
struct TabMenuItems: View {
    @Environment(AppModel.self) private var app
    let tab: BrowserTab

    var body: some View {
        let i = app.tabs.firstIndex { $0.id == tab.id } ?? 0
        Button(tab.pinned ? "Unpin Tab" : "Pin Tab") { app.setTabPinned(i, !tab.pinned) }
        Divider()
        Button("New Tab") { app.newTab() }
        Button("Close Tab") { app.closeTab(i) }.disabled(app.tabs.count < 2)
        Button("Close Other Tabs") { app.closeOtherTabs(i) }.disabled(app.tabs.count < 2)
        Button("Close Tabs to the Right") { app.closeTabsToRight(i) }.disabled(i >= app.tabs.count - 1)
        Divider()
        Button("Reopen Closed Tab") { app.reopenClosedTabs() }.disabled(!app.canReopenTabs)
    }
}

/// The compact form a pinned tab takes in the tab strip: its icon only.
struct PinnedTabButton: View {
    @Environment(AppModel.self) private var app
    let tab: BrowserTab
    let active: Bool
    @State private var hover = false

    var body: some View {
        let location = active ? app.location : tab.location
        Glyph(name: location.openIssueId == nil ? location.destination.glyph : "copy", size: 14)
            .foregroundStyle(active ? Color.cText : Color.cText3)
            .frame(width: 34, height: 26)
            .background {
                RoundedRectangle(cornerRadius: 6)
                    .fill(active ? Color.cPanelRaised : (hover ? Color.cSidebarSelected : Color.cHover))
                    .shadow(color: .black.opacity(active ? 0.06 : 0), radius: 0.5, y: 0.5)
            }
            .contentShape(Rectangle())
            .help(app.tabTitle(location))
            .onTapGesture { if let i = app.tabs.firstIndex(where: { $0.id == tab.id }) { app.selectTab(i) } }
            .onHover { hover = $0 }
            .contextMenu { TabMenuItems(tab: tab) }
            .accessibilityLabel("Pinned tab: \(app.tabTitle(location))")
    }
}

// MARK: - Pending sync (MOB-09)

/// Continue timing the outbox while Inbox is closed so its sidebar warning stays current.
@MainActor
@Observable
final class SyncBacklogWatch {
    static let shared = SyncBacklogWatch()
    private(set) var label: String?
    private(set) var pending = 0
    private(set) var notice: SyncInboxState.Notice?
    @ObservationIgnored private var inbox = SyncInboxState()
    @ObservationIgnored private var clock = SyncBacklogClock()
    @ObservationIgnored private var task: Task<Void, Never>?

    @ObservationIgnored private var started = false

    /// Follows edits and the connection (the app's launch). The clock runs only while something
    /// is waiting or wrong: an idle Tangent doesn't wake up for this.
    func start(_ app: AppModel) {
        guard !started else { return }
        started = true
        NotificationCenter.default.addObserver(forName: Workspace.didChange, object: app.workspace, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { if app.workspace.pendingCount > 0 || self?.pending != 0 { self?.run(app) } }
        }
        follow(app)
    }

    private func follow(_ app: AppModel) {
        withObservationTracking { _ = (app.sync.status, app.needsConnection, app.accounts.activeId) } onChange: { [weak self] in
            DispatchQueue.main.async { MainActor.assumeIsolated { self?.follow(app) } }
        }
        run(app)
    }

    private func run(_ app: AppModel) {
        guard task == nil else { return }
        task = Task { @MainActor [weak self] in
            while let self, !Task.isCancelled {
                self.tick(app)
                // Settled: nothing to send, nothing to show. A lost connection changes nothing
                // further by itself either; its next change starts this again.
                if self.pending == 0, self.label == nil { break }
                try? await Task.sleep(for: .milliseconds(500), tolerance: .milliseconds(200))
            }
            self?.task = nil
        }
    }

    func tick(_ app: AppModel, now: Date = Date()) {
        let text = clock.tick(pending: app.workspace.pendingCount, now: now)
        if clock.pending != pending { pending = clock.pending }
        if text != label { label = text }
        let issue = inbox.update(account: app.needsConnection ? nil : app.accounts.activeId,
                                 status: app.sync.status, pending: pending, now: now)
        if issue != notice { notice = issue }
    }
}

// MARK: - Settings › Preferences › Desktop app (MOB-06, PREF-10)

/// "Update automatically" and the update state, then "Open links in the app".
struct DesktopAppSettingsRows: View {
    @Environment(AppModel.self) private var app
    private var updates: AppUpdates { .shared }

    var body: some View {
        SettingsRow(label: "Update automatically", detail: updates.managed
                    ? "Managed by your organization. \(updates.statusText)"
                    : "Download new versions in the background and install them when Tangent quits. \(updates.statusText)", last: true) {
            HStack(spacing: 8) {
                if case .ready = updates.phase {
                    Button("Restart to update") { updates.restartToUpdate() }.controlSize(.small)
                } else {
                    Button("Check now") { updates.checkNow() }.controlSize(.small)
                        .disabled({ if case .notConfigured = updates.phase { return true }; return updates.phase == .checking }())
                }
                Toggle("Update automatically", isOn: Binding(get: { updates.automatic }, set: { updates.setAutomatic($0) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(updates.managed)
            }
        }
        .accessibilityIdentifier("desktop-updates")
    }
}

extension AppModel {
    /// The server's "Open in desktop app" page (PREF-10), where a browser keeps its choice.
    var openInAppPreferenceURL: URL? { sync.config?.url.appendingPathComponent("open-in-app") }

    func openInAppPreferencePage() {
        guard let url = openInAppPreferenceURL else { return }
        DesktopShellUI.shared.lastOpened = url
        guard !AppModel.automated else { return }
        NSWorkspace.shared.open(url)
    }
}

@MainActor
@Observable
final class DesktopShellUI {
    static let shared = DesktopShellUI()
    /// The address opened in the browser last (automated runs don't open the browser).
    var lastOpened: URL?
    /// The sidebar header's drawn width (it must stay the sidebar's own).
    var sidebarHeaderWidth: CGFloat = 0
    /// Its top in the window: the same on every page (a page taller than the window must not
    /// push the window's content up).
    var sidebarHeaderTop: CGFloat = 0
}

// Window-specific presentation, independent of the workspace replica. Only a completed
// drag changes the saved preference. Narrow windows temporarily constrain the inbox.
@MainActor @Observable
final class DesktopPanes {
    enum Pane: String { case navigation, inbox }
    private(set) var navigation: CGFloat = 281
    private(set) var inbox: CGFloat = 558
    private var prefix = ""
    static let navigationRange: ClosedRange<CGFloat> = 229...330

    func load(_ account: String?) {
        prefix = "desktop.panes.\(account ?? "local")."
        let saved = AppModel.tabDefaults
        navigation = Self.clamp(saved.object(forKey: prefix + "navigation") as? Double ?? 281, to: Self.navigationRange)
        inbox = Self.clamp(saved.object(forKey: prefix + "inbox") as? Double ?? 558, to: 300...820)
    }

    func width(_ pane: Pane, available: CGFloat) -> CGFloat {
        pane == .navigation ? navigation : Self.clamp(inbox, to: range(available))
    }

    private func range(_ available: CGFloat) -> ClosedRange<CGFloat> {
        let limit = max(240, min(820, available - 400))
        return min(300, limit)...limit
    }

    private static func clamp(_ value: CGFloat, to range: ClosedRange<CGFloat>) -> CGFloat {
        min(max(value.rounded(), range.lowerBound), range.upperBound)
    }

    func resize(_ pane: Pane, to proposed: CGFloat, available: CGFloat, commit: Bool) {
        let value = Self.clamp(proposed, to: pane == .navigation ? Self.navigationRange : range(available))
        if pane == .navigation { navigation = value } else { inbox = value }
        if commit { AppModel.tabDefaults.set(Double(value), forKey: prefix + pane.rawValue) }
    }
}

/// A divider uses window coordinates so resizing the view under the mouse never
/// changes its drag origin. AppKit owns tracking until mouseUp, including outside the grip.
struct PaneGrip: NSViewRepresentable {
    let pane: DesktopPanes.Pane
    let panes: DesktopPanes
    var available: CGFloat = 0

    func makeNSView(context: Context) -> Grip { Grip(self) }
    func updateNSView(_ view: Grip, context: Context) { view.config = self }

    final class Grip: NSView {
        var config: PaneGrip
        private var origin: (x: CGFloat, width: CGFloat)?
        private var tracking: NSTrackingArea?
        private var over = false { didSet { needsDisplay = true } }
        init(_ config: PaneGrip) {
            self.config = config
            super.init(frame: .zero)
            setAccessibilityElement(true)
            setAccessibilityRole(.splitter)
            setAccessibilityLabel(config.pane == .navigation ? "Navigation width" : "Inbox width")
            toolTip = "Drag to resize"
        }
        required init?(coder: NSCoder) { fatalError() }
        override var mouseDownCanMoveWindow: Bool { false }
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
        override func resetCursorRects() { addCursorRect(bounds, cursor: .resizeLeftRight) }
        override func updateTrackingAreas() {
            super.updateTrackingAreas()
            if let tracking { removeTrackingArea(tracking) }
            let area = NSTrackingArea(rect: .zero, options: [.inVisibleRect, .activeInKeyWindow, .mouseEnteredAndExited], owner: self)
            addTrackingArea(area)
            tracking = area
        }
        override func mouseEntered(with event: NSEvent) { over = true }
        override func mouseExited(with event: NSEvent) { over = false }
        override func draw(_ dirtyRect: NSRect) {
            guard over || origin != nil else { return }
            Tokens.text3.withAlphaComponent(origin == nil ? 0.32 : 0.6).setFill()
            NSRect(x: bounds.midX - 1, y: 0, width: 2, height: bounds.height).fill()
        }
        private var width: CGFloat { config.panes.width(config.pane, available: config.available) }
        override func mouseDown(with event: NSEvent) {
            origin = (event.locationInWindow.x, width)
            needsDisplay = true
        }
        override func mouseDragged(with event: NSEvent) { adjust(event, commit: false) }
        override func mouseUp(with event: NSEvent) {
            adjust(event, commit: true)
            origin = nil
            needsDisplay = true
        }
        private func adjust(_ event: NSEvent, commit: Bool) {
            guard let origin else { return }
            let delta = event.locationInWindow.x - origin.x
            if delta == 0 && width == origin.width { return }
            config.panes.resize(config.pane, to: origin.width + delta, available: config.available, commit: commit)
        }
        override func accessibilityValue() -> Any? { Int(width) }
        override func accessibilityPerformIncrement() -> Bool { step(10) }
        override func accessibilityPerformDecrement() -> Bool { step(-10) }
        private func step(_ by: CGFloat) -> Bool {
            config.panes.resize(config.pane, to: width + by, available: config.available, commit: true)
            return true
        }
    }
}

/// Limit the window gesture to unused chrome. Tab, button and divider input stays local.
struct WindowGrip: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView { Surface() }
    func updateNSView(_ view: NSView, context: Context) {}
    final class Surface: NSView {
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
        override func mouseDown(with event: NSEvent) { window?.performDrag(with: event) }
    }
}

struct AgentBar: View {
    @Environment(AppModel.self) private var app
    var body: some View {
        HStack(spacing: 8) {
            WindowGrip()
            Button { KeyMonitor.toggleAgent(app) } label: {
                HStack(spacing: 6) { Glyph(name: "ribbon.agents", size: 14); Text("Agent") }
            }.help("Ask Tangent (⌘J)")
            Button {
                let model = AgentChatModel.shared
                model.open = true
                model.state.ensureTab()
                model.showHistory = true
                Task { await model.prepare(app) }
            } label: { Glyph(name: "history", size: 14).frame(width: 28, height: 28) }
            .accessibilityLabel("Chat history").help("Chat history")
        }
        .buttonStyle(.plain).foregroundStyle(Color.cText2).font(.inter(12.5, .medium))
        .frame(height: 36).padding(.trailing, 10)
    }
}

/// Track in window coordinates even while the tab moves. Leave secondary clicks,
/// control-clicks and the close button to SwiftUI.
struct TabGrip: NSViewRepresentable {
    let onClick: () -> Void
    let onMove: (CGFloat, Bool) -> Void
    func makeNSView(context: Context) -> Grip { Grip(self) }
    func updateNSView(_ view: Grip, context: Context) { view.config = self }

    final class Grip: NSView {
        var config: TabGrip
        private var origin: CGFloat?
        private var moving = false
        init(_ config: TabGrip) { self.config = config; super.init(frame: .zero) }
        required init?(coder: NSCoder) { fatalError() }
        override var mouseDownCanMoveWindow: Bool { false }
        override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
        override func hitTest(_ point: NSPoint) -> NSView? {
            if let event = NSApp.currentEvent, event.type == .rightMouseDown || event.modifierFlags.contains(.control) { return nil }
            return super.hitTest(point)
        }
        override func mouseDown(with event: NSEvent) {
            origin = event.locationInWindow.x
            moving = false
        }
        override func mouseDragged(with event: NSEvent) {
            guard let origin else { return }
            let dx = event.locationInWindow.x - origin
            if abs(dx) >= 4 { moving = true }
            if moving { config.onMove(dx, false) }
        }
        override func mouseUp(with event: NSEvent) {
            guard let origin else { return }
            self.origin = nil
            if moving { config.onMove(event.locationInWindow.x - origin, true) }
            else if bounds.contains(convert(event.locationInWindow, from: nil)) { config.onClick() }
        }
    }
}
