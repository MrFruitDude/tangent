#if DEBUG
import Foundation
import TangentKit

/// Automation verbs for Settings › Notifications and intake email. They call the same
/// workspace and SyncEngine code as the switches, menus and buttons on those pages.
///
///     notif                                   my channel choices and what the server can deliver
///     notif-open [desktop|mobile|email|slack] Settings › Notifications, on a channel's page (none: the list)
///     notif-set <channel> on|off              a channel's switch (slack: Slack direct messages)
///     notif-category <channel> <group> on|off a group on a channel's page
///     notif-format digest|each                Email › Notification format
///     notif-schedule off | <days> <HH:MM>-<HH:MM> [time zone]   Mobile › Reachable hours (days: 1,2,3,4,5)
///     notif-news <changelog|announcements|policy> on|off        Updates from your server
///     intake                                  the team and template intake addresses
///     intake-team <KEY> on|off                team settings › Create issues by email
///     intake-template <name> on|off [KEY]     a template's Configure email address / Turn off
///     open-titled <title>                     open the newest issue with this exact title
extension Automation {
    func notificationsVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        let ui = NotificationSettingsUI.shared
        let words = arg.split(separator: " ").map(String.init)
        func onOff(_ s: String?) -> Bool? { s == "on" ? true : s == "off" ? false : nil }
        switch command {
        case "notif":
            await ui.loadStatus(app)
            await app.loadSlack()
            let c = ws.notificationChannels
            let total = NotificationCategory.all.count
            var parts: [String] = []
            for ch in NotificationChannel.allCases where ch != .slack {
                let off = c.offCategories(ch).sorted()
                parts.append("\(ch.rawValue)=\(c.isEnabled(ch) ? "on" : "off")(\(c.enabledCount(ch))/\(total)\(off.isEmpty ? "" : " off:" + off.joined(separator: ",")))")
            }
            parts.append("format=\(c.emailDigest ? "digest" : "each")")
            parts.append("schedule=\(c.schedule.enabled ? "\(c.schedule.days.sorted().map(String.init).joined(separator: ",")) \(c.schedule.start)-\(c.schedule.end) \(c.schedule.timeZone)" : "any")")
            parts.append("slack=\(slackDirectMessages(app) ? "on" : "off") linked=\(slackLinked(app))")
            parts.append("news=" + ServerMailKind.allCases.map { "\($0.rawValue):\(c.wantsMail($0) ? "on" : "off")" }.joined(separator: ","))
            parts.append("page=\(ui.channel?.rawValue ?? "list")")
            if let s = ui.status { parts.append("server=email:\(s.email),push:\(s.push),devices:\(s.pushDevices)") } else { parts.append("server=\(ui.statusError ?? "?")") }
            return parts.joined(separator: " | ")
        case "notif-open":
            ui.channel = arg.isEmpty ? nil : NotificationChannel(rawValue: arg)
            if !arg.isEmpty && ui.channel == nil { return "error: no channel '\(arg)'" }
            app.go(.settings(.notifications))
            return "ok"
        case "notif-set":
            guard words.count == 2, let ch = NotificationChannel(rawValue: words[0]), let on = onOff(words[1]) else { return "error: notif-set <channel> on|off" }
            if ch == .slack {
                await app.loadSlack()
                guard let w = app.slack.install?.workspaceId, slackLinked(app) else { return "error: Slack is not linked" }
                return await app.slackChange { _ = try await self.app.sync.slackSetDirectMessages(on, workspace: w) } ?? "ok slack=\(slackDirectMessages(app))"
            }
            ws.updateNotificationChannels { $0.setEnabled(ch, on) }
            return "ok \(ch.rawValue)=\(ws.notificationChannels.isEnabled(ch))"
        case "notif-category":
            guard words.count == 3, let ch = NotificationChannel(rawValue: words[0]), ch != .slack,
                  NotificationCategory.all.contains(where: { $0.id == words[1] }), let on = onOff(words[2]) else {
                return "error: notif-category <desktop|mobile|email> <\(NotificationCategory.all.map(\.id).joined(separator: "|"))> on|off"
            }
            ws.updateNotificationChannels { $0.setCategory(words[1], for: ch, on: on) }
            return "ok \(ch.rawValue) \(ws.notificationChannels.enabledCount(ch))/\(NotificationCategory.all.count)"
        case "notif-format":
            guard arg == "digest" || arg == "each" else { return "error: notif-format digest|each" }
            ws.updateNotificationChannels { $0.setEmailDigest(arg == "digest") }
            return "ok"
        case "notif-schedule":
            var h = ws.notificationChannels.schedule
            if arg == "off" {
                h.enabled = false
            } else {
                guard words.count >= 2, let dash = words[1].firstIndex(of: "-") else { return "error: notif-schedule off | 1,2,3,4,5 09:00-18:00 [Europe/Zurich]" }
                h.enabled = true
                h.days = words[0].split(separator: ",").compactMap { Int($0) }.filter { (1...7).contains($0) }
                h.start = String(words[1][..<dash])
                h.end = String(words[1][words[1].index(after: dash)...])
                if words.count > 2 { h.timeZone = words[2] }
            }
            ws.updateNotificationChannels { $0.setSchedule(h) }
            return "ok \(ws.notificationChannels.schedule.summary)"
        case "notif-news":
            guard words.count == 2, let k = ServerMailKind(rawValue: words[0]), let on = onOff(words[1]) else { return "error: notif-news <changelog|announcements|policy> on|off" }
            ws.updateNotificationChannels { $0.setMail(k, on) }
            return "ok"
        case "intake":
            let intake = IntakeEmailUI.shared
            await intake.load(app)
            guard let list = intake.list else { return "error: \(intake.error ?? "not loaded")" }
            let rows = list.addresses.map { a in "\(a.kind ?? "?"):\(a.teamKey)\(a.templateName.map { "/" + $0 } ?? "")=\(a.display)" }
            return "domain=\(list.domain ?? "none") smtp=\(list.smtp ?? "off") webhook=\(list.webhook) | " + (rows.isEmpty ? "none" : rows.joined(separator: " | "))
        case "intake-team":
            guard words.count == 2, let team = ws.team(forKey: words[0]), let on = onOff(words[1]) else { return "error: intake-team <KEY> on|off" }
            if let e = await IntakeEmailUI.shared.setTeam(app, team: team.id, on: on) { return "error: \(e)" }
            return "ok \(IntakeEmailUI.shared.list?.team(team.id)?.display ?? "off")"
        case "intake-template":
            guard words.count >= 2 else { return "error: intake-template <name> on|off [KEY]" }
            // The name may have spaces: on/off is the first word after it.
            guard let i = words.firstIndex(where: { $0 == "on" || $0 == "off" }), i > 0 else { return "error: say on or off" }
            let name = words[..<i].joined(separator: " ").lowercased()
            guard let t = ws.templates.values.first(where: { $0.name.lowercased() == name }) else { return "error: no template '\(name)'" }
            let team = words.count > i + 1 ? ws.team(forKey: words[i + 1])?.id : t.teamId
            if let e = await IntakeEmailUI.shared.setTemplate(app, template: t.id, on: words[i] == "on", team: team) { return "error: \(e)" }
            return "ok \(IntakeEmailUI.shared.list?.template(t.id)?.display ?? "off")"
        case "open-titled":
            guard let issue = ws.issues.values.filter({ $0.title == arg }).max(by: { $0.createdAt < $1.createdAt }) else { return "error: no issue titled '\(arg)'" }
            app.clearSelection()
            app.open(issue.id)
            return "ok \(ws.identifier(issue))"
        default:
            return nil
        }
    }
}
#endif
