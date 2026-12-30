import AppKit
import Observation
import ServiceManagement
import SwiftUI
import TangentKit

/// Tangent without a window. Closing the last one keeps sync, alerts and local agent work going:
/// the Dock icon goes, a small menu bar item stays, and what only the window needed is let go of.
/// Nothing here polls: it follows windows opening and closing, and the workspace changing.
@MainActor
@Observable
final class BackgroundMode {
    static let shared = BackgroundMode()

    /// On unless switched off: closing the last window then quits Tangent instead.
    var keepsRunning = UserDefaults.standard.object(forKey: "background.keepRunning") as? Bool ?? true {
        didSet { UserDefaults.standard.set(keepsRunning, forKey: "background.keepRunning") }
    }
    /// Off until switched on. The system owns the setting; System Settings can change it too.
    private(set) var startsAtLogin = SMAppService.mainApp.status == .enabled
    /// Why "Start at login" did not take, in words.
    private(set) var loginProblem: String?
    /// No window is open.
    private(set) var isActive = false
    /// Sync is paused from the menu bar, until resumed or a window opens.
    private(set) var isPaused = false

    /// Automated runs keep their window; the `background` test command asks for this mode.
    #if DEBUG
    static var testing = false
    var hasItem: Bool { item != nil }
    #else
    private static let testing = false
    #endif

    @ObservationIgnored private weak var app: AppModel?
    @ObservationIgnored private var item: NSStatusItem?
    @ObservationIgnored private let menu = BackgroundMenu()
    @ObservationIgnored private var activity: NSObjectProtocol?
    /// SwiftUI's way to make a window, from the last one that was open.
    @ObservationIgnored var openWindow: (() -> Void)?

    func start(_ app: AppModel) {
        guard self.app == nil else { return }
        self.app = app
        let center = NotificationCenter.default
        center.addObserver(forName: NSWindow.willCloseNotification, object: nil, queue: .main) { _ in
            // The window is still listed while it closes.
            DispatchQueue.main.async { MainActor.assumeIsolated { BackgroundMode.shared.windowsChanged() } }
        }
        center.addObserver(forName: NSWindow.didBecomeMainNotification, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { BackgroundMode.shared.windowsChanged() }
        }
    }

    /// Tangent's own windows: open, minimized or hidden with the app. Panels and sheets don't count.
    static var windows: [NSWindow] {
        NSApp.windows.filter { !($0 is NSPanel) && $0.canBecomeMain && ($0.isVisible || $0.isMiniaturized || NSApp.isHidden) }
    }

    fileprivate func windowsChanged() {
        if Self.windows.isEmpty { if !isActive { enter() } } else if isActive { leave() }
    }

    /// The last window closed, or Tangent started at login.
    func enter() {
        guard let app, !AppModel.automated || Self.testing else { return }
        guard keepsRunning else { NSApp.terminate(nil); return }
        isActive = true
        NSApp.setActivationPolicy(.accessory)
        // Without this macOS may slow a windowless app down until alerts and agents' output lag.
        activity = ProcessInfo.processInfo.beginActivity(options: .userInitiatedAllowingIdleSystemSleep, reason: "Syncing and running agents in the background")
        showItem()
        // Once the window's views are gone.
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak self, weak app] in
            MainActor.assumeIsolated {
                guard self?.isActive == true, let app else { return }
                app.workspace.releaseMemory()
                MediaCache.shared.releaseMemory()
                PRDetailCache.shared.releaseMemory()
                GitHubTextCache.releaseMemory()
                RichEmbedCache.shared.releaseMemory()
                malloc_zone_pressure_relief(nil, 0)
            }
        }
    }

    private func leave() {
        isActive = false
        NSApp.setActivationPolicy(.regular)
        if let item { NSStatusBar.system.removeStatusItem(item) }
        item = nil
        if let activity { ProcessInfo.processInfo.endActivity(activity) }
        activity = nil
        if isPaused { togglePause() }
    }

    /// Brings a window forward, making one when there is none.
    func open() {
        if let window = Self.windows.first {
            NSApp.activate()
            window.deminiaturize(nil)
            window.makeKeyAndOrderFront(nil)
            return
        }
        // The Dock icon comes first, so the window opens in front.
        NSApp.setActivationPolicy(.regular)
        NSApp.activate()
        if let openWindow { openWindow(); return }
        // No window was ever open (started at login): ask the way a second launch would.
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = true
        NSWorkspace.shared.openApplication(at: Bundle.main.bundleURL, configuration: configuration)
    }

    func togglePause() {
        guard let app else { return }
        isPaused.toggle()
        if isPaused { app.sync.disconnect() } else if let config = app.sync.config, !app.needsConnection { app.sync.connect(config) }
        refreshItem()
    }

    func setStartsAtLogin(_ on: Bool) {
        do {
            if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() }
            loginProblem = nil
        } catch {
            loginProblem = "macOS didn’t allow it. Check Login Items in System Settings."
        }
        refreshLogin()
        if on, SMAppService.mainApp.status == .requiresApproval { loginProblem = "Allow Tangent under Login Items in System Settings." }
    }

    func refreshLogin() { startsAtLogin = SMAppService.mainApp.status == .enabled }

    // MARK: Menu bar item

    /// The ribbon T of the app icon (brand/README.md) in one colour, which the menu bar picks.
    private static let mark: NSImage = {
        let image = NSImage(size: NSSize(width: 16, height: 16), flipped: true) { _ in
            let scale = 16.0 / 68
            func p(_ x: Double, _ y: Double) -> NSPoint { NSPoint(x: (x + 1.5) * scale, y: (y + 4.5) * scale) }
            let path = NSBezierPath()
            path.move(to: p(8, 16)); path.curve(to: p(57, 9), controlPoint1: p(20, -1), controlPoint2: p(38, 25))
            path.move(to: p(35, 16)); path.line(to: p(30, 43)); path.curve(to: p(49, 46), controlPoint1: p(28, 58), controlPoint2: p(44, 59))
            path.lineWidth = 11 * scale
            path.lineCapStyle = .round
            path.lineJoinStyle = .round
            NSColor.black.setStroke()
            path.stroke()
            return true
        }
        image.isTemplate = true
        return image
    }()

    private func showItem() {
        guard item == nil else { return }
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        item.button?.image = Self.mark
        item.button?.imagePosition = .imageLeading
        item.button?.setAccessibilityLabel("Tangent")
        item.menu = menu.menu
        self.item = item
        refreshItem()
    }

    /// The unread count, which the Dock icon can't carry now, and whether sync is paused.
    func refreshItem() {
        guard let item else { return }
        item.button?.title = isPaused ? "" : DockBadge.text.isEmpty ? "" : " " + DockBadge.text
        item.button?.appearsDisabled = isPaused
        item.button?.toolTip = isPaused ? "Tangent is paused" : "Tangent"
    }

    fileprivate func newIssue() {
        open()
        app?.startNewIssue()
    }
}

/// Open, new issue, pause, quit.
@MainActor
private final class BackgroundMenu: NSObject, NSMenuDelegate {
    let menu = NSMenu()

    override init() {
        super.init()
        menu.delegate = self
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        func add(_ title: String, _ action: Selector) { menu.addItem(withTitle: title, action: action, keyEquivalent: "").target = self }
        add("Open Tangent", #selector(open))
        add("New Issue", #selector(newIssue))
        menu.addItem(.separator())
        add(BackgroundMode.shared.isPaused ? "Resume" : "Pause", #selector(pause))
        menu.addItem(.separator())
        add("Quit Tangent", #selector(quit))
    }

    @objc private func open() { BackgroundMode.shared.open() }
    @objc private func newIssue() { BackgroundMode.shared.newIssue() }
    @objc private func pause() { BackgroundMode.shared.togglePause() }
    @objc private func quit() { NSApp.terminate(nil) }
}

/// Gives `BackgroundMode` SwiftUI's own way to open the window again.
struct BackgroundModeHost: ViewModifier {
    @Environment(\.openWindow) private var openWindow

    func body(content: Content) -> some View {
        content.onAppear {
            BackgroundMode.shared.openWindow = { openWindow(id: "main") }
            // The window may never become the main one, when it opens behind another app.
            DispatchQueue.main.async { BackgroundMode.shared.windowsChanged() }
        }
    }
}

/// Settings: what closing the window does, and starting at login. Self-contained; put it in any
/// settings section.
struct BackgroundModeSettings: View {
    private var mode: BackgroundMode { .shared }

    var body: some View {
        SettingsRow(label: "Keep running in the background", detail: "Closing the window leaves Tangent in the menu bar, so alerts, sync and your agents carry on.") {
            Toggle("Keep running in the background", isOn: Binding(get: { mode.keepsRunning }, set: { mode.keepsRunning = $0 }))
                .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
        }
        SettingsRow(label: "Start at login", detail: mode.loginProblem ?? "Opens in the menu bar when you sign in to this Mac.", last: true) {
            Toggle("Start at login", isOn: Binding(get: { mode.startsAtLogin }, set: { mode.setStartsAtLogin($0) }))
                .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
        }
        .onAppear { mode.refreshLogin() }
    }
}

// MARK: App delegate (`LinkDelegate`, ConnectLink.swift)

extension LinkDelegate {
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationDidFinishLaunching(_ notification: Notification) {
        // Started by the system at login: straight to the menu bar.
        let event = NSAppleEventManager.shared().currentAppleEvent
        let atLogin = event?.eventID == AEEventID(kAEOpenApplication)
            && event?.paramDescriptor(forKeyword: AEKeyword(keyAEPropData))?.enumCodeValue == OSType(keyAELaunchedAsLogInItem)
        MainActor.assumeIsolated {
            guard let model = Self.model else { return }
            BackgroundMode.shared.start(model)
            guard atLogin, BackgroundMode.shared.keepsRunning, !model.needsConnection else {
                // Whatever macOS remembers, someone who opens Tangent gets a window.
                DispatchQueue.main.asyncAfter(deadline: .now() + 1) {
                    MainActor.assumeIsolated { if BackgroundMode.windows.isEmpty { BackgroundMode.shared.open() } }
                }
                return
            }
            BackgroundMode.windows.forEach { $0.close() }
            BackgroundMode.shared.enter()
        }
    }
}
