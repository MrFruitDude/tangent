import AppKit
import Observation
import TangentKit

/// The red count on Tangent's Dock icon (INBOX-20): unread inbox items, or only priority ones
/// (inbox display options › Badge counts). Settings › Preferences turns it off on this device.
@MainActor
enum DockBadge {
    private static var app: AppModel?

    static var enabled: Bool {
        get { UserDefaults.standard.object(forKey: "dockBadge") as? Bool ?? true }
        set { UserDefaults.standard.set(newValue, forKey: "dockBadge"); refresh() }
    }

    /// What the badge shows now ("" when hidden).
    static var label: String { NSApplication.shared.dockTile.badgeLabel ?? "" }
    /// The count as text, for the menu bar item too (BackgroundMode.swift).
    private(set) static var text = ""
    private static var wake: Timer?

    static func start(_ app: AppModel) {
        self.app = app
        // The app object is not up yet while the model is created; start once it is.
        DispatchQueue.main.async { MainActor.assumeIsolated { observe() } }
    }

    /// A snoozed item counts again when its time comes: look then, not every minute.
    private static func waitForSnoozed(_ app: AppModel) {
        let now = Date()
        let next = app.workspace.notifications.values.compactMap(\.snoozedUntil).filter { $0 > now }.min()
        guard next != wake?.fireDate else { return }
        wake?.invalidate()
        wake = next.map { at in
            let timer = Timer(fire: at, interval: 0, repeats: false) { _ in MainActor.assumeIsolated { wake = nil; refresh() } }
            timer.tolerance = 5
            RunLoop.main.add(timer, forMode: .common)
            return timer
        }
    }

    private static func observe() {
        withObservationTracking { refresh() } onChange: {
            DispatchQueue.main.async { MainActor.assumeIsolated { observe() } }
        }
    }

    static func refresh() {
        guard let app else { return }
        let count = enabled ? app.workspace.inboxBadgeCount() : 0
        waitForSnoozed(app)
        text = count == 0 ? "" : (count > 999 ? "999+" : "\(count)")
        if NSApplication.shared.dockTile.badgeLabel ?? "" != text { NSApplication.shared.dockTile.badgeLabel = text }
        BackgroundMode.shared.refreshItem()
    }
}
