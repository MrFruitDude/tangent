import AppKit
import TangentKit
import UserNotifications

/// Native alerts for new inbox items (INBOX-17). An alert goes out only when Tangent is not the
/// active app: whoever is at the keyboard in Tangent already sees the inbox. Whether the desktop
/// channel is on, and for which groups, is my synced choice in Settings › Notifications
/// (INBOX-15, TangentKit `NotificationChannels`). Automation runs never post anything; they
/// record what would have been posted, for `tangentctl alerts`.
@MainActor
final class DesktopAlerts: NSObject, UNUserNotificationCenterDelegate {
    static let shared = DesktopAlerts()

    struct Alert { var title: String; var body: String; var issueId: String?; var wouldPost: Bool; var off = false }

    private weak var app: AppModel?
    private(set) var recorded: [Alert] = []
    private var authorized: Bool?

    func attach(_ app: AppModel) {
        self.app = app
        app.workspace.onNewNotifications = { [weak self] items in self?.handle(items) }
        DockBadge.start(app)
        if !AppModel.automated { UNUserNotificationCenter.current().delegate = self }
        // The old per-Mac switch: off stays off, now in my synced settings (TangentKit
        // `LegacyDesktopAlerts`). Waits for the first sync; automation runs leave it alone.
        if !AppModel.automated, UserDefaults.standard.object(forKey: LegacyDesktopAlerts.key) != nil {
            Task { [weak self] in
                for _ in 0..<600 {
                    guard let self, let app = self.app else { return }
                    if UserDefaults.standard.object(forKey: LegacyDesktopAlerts.key) == nil { return }
                    LegacyDesktopAlerts.migrate(.standard, into: app.workspace)
                    try? await Task.sleep(for: .seconds(1))
                }
            }
        }
    }

    private func handle(_ items: [InboxNotification]) {
        guard let app else { return }
        if !AppModel.automated { LegacyDesktopAlerts.migrate(.standard, into: app.workspace) }  // before the first alert decision
        let channels = app.workspace.notificationChannels
        for n in items {
            let text = app.workspace.alertText(n)
            let wanted = channels.wants(n.kind.rawValue, on: .desktop)
            let wouldPost = wanted && !NSApp.isActive
            if AppModel.automated {
                recorded.append(Alert(title: text.title, body: text.body, issueId: n.issueId, wouldPost: wouldPost, off: !wanted))
                continue
            }
            if wouldPost { post(id: n.id, title: text.title, body: text.body, issueId: n.issueId) }
        }
    }

    private func post(id: String, title: String, body: String, issueId: String?) {
        let center = UNUserNotificationCenter.current()
        Task {
            if authorized == nil {
                authorized = (try? await center.requestAuthorization(options: [.alert, .sound])) ?? false
            }
            guard authorized == true else { return }
            let content = UNMutableNotificationContent()
            content.title = title
            content.body = body
            content.sound = .default
            content.threadIdentifier = issueId ?? "inbox"
            content.userInfo = ["notificationId": id, "issueId": issueId ?? ""]
            try? await center.add(UNNotificationRequest(identifier: id, content: content, trigger: nil))
        }
    }

    // Clicking an alert brings Tangent forward on that issue and marks the item read.
    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        let info = response.notification.request.content.userInfo
        let issueId = info["issueId"] as? String
        let notificationId = info["notificationId"] as? String
        await MainActor.run {
            guard let app = self.app else { return }
            BackgroundMode.shared.open()
            if let notificationId { app.workspace.markRead([notificationId]) }
            if let issueId, !issueId.isEmpty, app.workspace.issues[issueId] != nil { app.open(issueId) } else { app.go(.inbox) }
        }
    }
}
