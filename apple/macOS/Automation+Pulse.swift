#if DEBUG
import AppKit
import Foundation
import TangentKit

/// The update feed (PulseViews.swift), driven through the calls its controls make. One verb,
/// `pulse <sub> <args>`:
///
///     pulse open [for_me|popular|recent|feed:<name>]   the sidebar's Updates page on a tab or one of my feeds
///     pulse state                                     workspace switch, my schedule, zone, subscriptions, feeds, badge
///     pulse list                                      the cards on screen, in order: kind, source, author, health
///     pulse admin <on|off>|<daily|weekly|never>        Settings › Update feed (admins)
///     pulse settings                                  opens Settings › Update feed
///     pulse schedule <daily|weekly|never|default>      the bell menu's "Summaries in your inbox"
///     pulse timezone <IANA name>|auto                 Settings › Notifications › Time zone (a zone I choose, or the device's)
///     pulse device-zone <IANA name>                   what opening the page records for a device in that zone
///     pulse subscribe <initiative|team>|<name or key> the bell menu's Initiatives / Teams items (toggle)
///     pulse sidebar <always|badged|never>             the sidebar row's context menu
///     pulse feed-new <name>|<key=a,b;key=c>           "New feed" (keys: kinds, health, teams (keys), initiatives (names))
///     pulse feed-delete <name>                        a feed pill's "Delete feed"
///     pulse digest-open                               selects the newest summary in the inbox
///     pulse digest                                    that summary's items and the narration text
///     pulse play | pulse stop                         the summary's Play / Stop button
///     pulse speech                                    the speaker's state
extension Automation {
    func pulseVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "pulse" else { return nil }
        let ws = app.workspace
        let ui = PulseUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: pulse <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|").map { $0.trimmingCharacters(in: .whitespaces) }
        func settle(_ ms: Int = 600) async { try? await Task.sleep(for: .milliseconds(ms)) }
        func source(_ e: InitiativeFeedUpdate) -> String {
            switch e {
            case .project(let u):
                return "project \(ws.projects[u.projectId]?.name ?? u.projectId) by \(ws.author(u.userId, agent: u.agentId)?.signature ?? "-") \(u.health.rawValue)"
            case .initiative(let u):
                return "initiative \(ws.initiatives[u.initiativeId]?.name ?? u.initiativeId) by \(ws.author(u.userId, agent: u.agentId)?.signature ?? "-") \(u.health.rawValue)"
            }
        }
        func state() -> String {
            let p = ws.pulsePrefs
            return [
                "workspace enabled=\(ui.settings.enabled) default=\(ui.settings.schedule.rawValue) loaded=\(ui.loaded)",
                "me schedule=\(p.schedule?.rawValue ?? "default") effective=\(ws.effectivePulseSchedule(workspace: ui.settings).rawValue) timezone=\(p.timezone ?? "-") sidebar=\(p.sidebar.rawValue) badge=\(ws.pulseBadge()) inSidebar=\(PulseUI.showsInSidebar(ws))",
                "subscriptions initiatives=\(p.initiatives.compactMap { ws.initiatives[$0]?.name }.joined(separator: ",")) teams=\(p.teams.compactMap { ws.teams[$0]?.key }.joined(separator: ","))",
                "feeds " + (p.feeds.isEmpty ? "-" : p.feeds.map { "\($0.name)[\(filterText($0.filter))]" }.joined(separator: " ")),
                "page destination=\(app.destination == .pulse ? "pulse" : "other") tab=\(ui.tab.rawValue) feed=\(ui.feedId.flatMap { id in p.feeds.first { $0.id == id }?.name } ?? "-")",
            ].joined(separator: "\n")
        }
        func filterText(_ x: PulseFilter) -> String {
            var parts: [String] = []
            if !x.kinds.isEmpty { parts.append("kinds=" + x.kinds.joined(separator: ",")) }
            if !x.health.isEmpty { parts.append("health=" + x.health.joined(separator: ",")) }
            if !x.teams.isEmpty { parts.append("teams=" + x.teams.compactMap { ws.teams[$0]?.key }.joined(separator: ",")) }
            if !x.initiatives.isEmpty { parts.append("initiatives=" + x.initiatives.compactMap { ws.initiatives[$0]?.name }.joined(separator: ",")) }
            if !x.projects.isEmpty { parts.append("projects=" + x.projects.compactMap { ws.projects[$0]?.name }.joined(separator: ",")) }
            if !x.authors.isEmpty { parts.append("authors=" + x.authors.compactMap { ws.users[$0]?.name }.joined(separator: ",")) }
            return parts.joined(separator: ";")
        }
        func list() -> String {
            let entries = ui.entries(ws)
            if entries.isEmpty { return "(empty)" }
            return entries.enumerated().map { "\($0.offset + 1). \(source($0.element))" }.joined(separator: "\n")
        }
        func latestDigest() -> InboxNotification? {
            ws.notifications.values.filter { $0.kind == .pulseDigest && $0.deletedAt == nil }.max { $0.createdAt < $1.createdAt }
        }

        func speech() -> String {
            let s = ui.speaker
            return "speaking=\(s.isSpeaking) synthesizer=\(s.synthesizerSpeaking) notification=\(s.playingId ?? "-") spokenChars=\(s.spoken)/\(s.text.count) started=\(s.started) finished=\(s.finished) muted=\(AppModel.automated)"
        }

        switch sub {
        case "open":
            app.go(.pulse)
            await ui.refresh(app)
            if rest.hasPrefix("feed:") {
                let name = String(rest.dropFirst(5))
                guard let feed = ws.pulsePrefs.feeds.first(where: { $0.name.lowercased() == name.lowercased() }) else { return "error no feed \(name)" }
                ui.feedId = feed.id
            } else if !rest.isEmpty {
                guard let t = PulseTab(rawValue: rest) else { return "error tab must be for_me, popular or recent" }
                ui.feedId = nil
                ui.tab = t
            }
            await settle()
            return state() + "\n" + list()
        case "state":
            await ui.refresh(app)
            return state()
        case "list":
            return list()
        case "admin":
            guard f.count >= 1, let s = f.count > 1 ? PulseSchedule(rawValue: f[1]) : ui.settings.schedule else { return "error usage: pulse admin <on|off>|<daily|weekly|never>" }
            await ui.save(PulseSettings(enabled: f[0] == "on", schedule: s), app)
            await settle()
            return ui.lastError.map { "error \($0)" } ?? state()
        case "settings":
            app.go(.settings(.pulse))
            await ui.refresh(app)
            await settle()
            return state()
        case "schedule":
            if rest == "default" { ws.updatePulsePrefs { $0.schedule = nil } } else {
                guard let s = PulseSchedule(rawValue: rest) else { return "error schedule must be daily, weekly, never or default" }
                ws.updatePulsePrefs { $0.schedule = s }
            }
            await settle()
            return state()
        case "timezone":
            if rest == "auto" { ws.setPulseTimeZone(nil) } else {
                guard TimeZone(identifier: rest) != nil else { return "error unknown time zone \(rest)" }
                ws.setPulseTimeZone(rest)
            }
            await settle()
            return state() + "\nzone automatic=\(ws.pulsePrefs.timezoneIsAutomatic)"
        case "device-zone":
            guard let zone = TimeZone(identifier: rest) else { return "error unknown time zone \(rest)" }
            ws.notePulseTimeZone(zone)
            await settle()
            return state() + "\nzone automatic=\(ws.pulsePrefs.timezoneIsAutomatic)"
        case "subscribe":
            guard f.count == 2 else { return "error usage: pulse subscribe <initiative|team>|<name>" }
            if f[0] == "initiative" {
                guard let i = ws.initiatives.values.first(where: { $0.name.lowercased() == f[1].lowercased() }) else { return "error no initiative \(f[1])" }
                ws.togglePulseSubscription(initiative: i.id)
            } else {
                guard let t = ws.team(forKey: f[1].uppercased()) ?? ws.teams.values.first(where: { $0.name.lowercased() == f[1].lowercased() }) else { return "error no team \(f[1])" }
                ws.togglePulseSubscription(team: t.id)
            }
            await settle()
            return state()
        case "sidebar":
            guard let s = PulseSidebar(rawValue: rest) else { return "error sidebar must be always, badged or never" }
            ws.updatePulsePrefs { $0.sidebar = s }
            await settle()
            return state()
        case "feed-new":
            guard !f[0].isEmpty else { return "error usage: pulse feed-new <name>|<key=a,b;key=c>" }
            var filter = PulseFilter()
            for pair in (f.count > 1 ? f[1] : "").split(separator: ";") {
                let kv = pair.split(separator: "=", maxSplits: 1).map { String($0).trimmingCharacters(in: .whitespaces) }
                guard kv.count == 2 else { continue }
                let values = kv[1].split(separator: ",").map { String($0).trimmingCharacters(in: .whitespaces) }
                switch kv[0] {
                case "kinds": filter.kinds = values
                case "health": filter.health = values
                case "teams": filter.teams = values.compactMap { ws.team(forKey: $0.uppercased())?.id }
                case "initiatives": filter.initiatives = values.compactMap { n in ws.initiatives.values.first { $0.name.lowercased() == n.lowercased() }?.id }
                case "projects": filter.projects = values.compactMap { n in ws.projects.values.first { $0.name.lowercased() == n.lowercased() }?.id }
                default: return "error unknown filter key \(kv[0])"
                }
            }
            let id = ws.addPulseFeed(name: f[0], filter: filter)
            if app.destination == .pulse { ui.feedId = id }
            await settle()
            return state() + "\n" + list()
        case "feed-delete":
            guard let feed = ws.pulsePrefs.feeds.first(where: { $0.name.lowercased() == rest.lowercased() }) else { return "error no feed \(rest)" }
            if ui.feedId == feed.id { ui.feedId = nil }
            ws.removePulseFeed(feed.id)
            await settle()
            return state()
        case "digest-open":
            guard let n = latestDigest() else { return "error no summary in the inbox" }
            app.go(.inbox)
            app.openNotification(n.id)
            await ui.refresh(app)
            await settle()
            return "ok \(n.id) \(PulseDigest(n)?.title ?? "-")"
        case "digest":
            guard let n = latestDigest(), let d = PulseDigest(n) else { return "error no summary in the inbox" }
            var lines = ["\(d.title) \(d.localDate) \(d.timezone) items=\(d.items.count) tally=\(d.tally.map { "\($0.0.rawValue):\($0.1)" }.joined(separator: ","))"]
            lines += d.items.map { "- \($0.kind) \($0.targetName) \($0.health.rawValue) by \($0.userId.flatMap { ws.users[$0]?.name } ?? "-"): \($0.excerpt)" }
            lines.append("narration:")
            lines.append(ws.pulseNarration(d))
            return lines.joined(separator: "\n")
        case "play":
            guard let n = app.inboxSelection.flatMap({ ws.notifications[$0] }) ?? latestDigest(), let d = PulseDigest(n) else { return "error no summary selected" }
            ui.speaker.play(n.id, text: ws.pulseNarration(d))  // the Play button's call
            await settle(900)
            return speech()
        case "stop":
            ui.speaker.stop()
            await settle(300)
            return speech()
        case "speech":
            return speech()
        default:
            return "error unknown pulse command \(sub)"
        }

    }
}
#endif
