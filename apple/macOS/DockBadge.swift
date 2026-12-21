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

    static func start(_ app: AppModel) {
        self.app = app
        // The app object is not up yet while the model is created; start once it is.
        DispatchQueue.main.async { MainActor.assumeIsolated { observe() } }
        // Snoozed items come back on their own; look again every minute.
        Timer.scheduledTimer(withTimeInterval: 60, repeats: true) { _ in MainActor.assumeIsolated { refresh() } }
    }

    private static func observe() {
        withObservationTracking { refresh() } onChange: {
            DispatchQueue.main.async { MainActor.assumeIsolated { observe() } }
        }
    }

    static func refresh() {
        guard let app else { return }
        let count = enabled ? app.workspace.inboxBadgeCount() : 0
        let text = count == 0 ? "" : (count > 999 ? "999+" : "\(count)")
        if NSApplication.shared.dockTile.badgeLabel ?? "" != text { NSApplication.shared.dockTile.badgeLabel = text }
    }
}
