#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Settings › Asks › Slack (SlackAsksSettings.swift), driven through the calls the page makes.
/// One verb, `sasks <sub> <args>`:
///
///     sasks state                                   options, workspaces, channels and channel options as the server sent them
///     sasks load                                    reload from the server
///     sasks set <agent|auto_join|external_actions|unfurls>|on|off   a "Behaviour in Slack" switch
///     sasks visibility <tangent_users|slack_members|members_and_guests_template>   "Customer field in Slack"
///     sasks configure <channel id>                  a channel row's "Configure"
///     sasks emoji <intake id|public|name>|on|off    a card's "Create Asks with a ticket"
///     sasks pings <intake>|<left_triage,completed,canceled|none>   a card's "Update the requester" checkboxes
///     sasks customer <intake>|<customer id|none>    a card's "Customer"
///     sasks scroll <slack|channels|card <intake>>   scrolls the Asks page
///     sasks refresh                                 "Refresh"
extension Automation {
    func slackAsksVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "sasks" else { return nil }
        let ui = SlackAsksUI.shared
        let ws = app.workspace
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: sasks <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|").map { $0.trimmingCharacters(in: .whitespaces) }
        func intake(_ name: String) -> String? {
            if name == "public" { return ui.config?.publicChannelId ?? "slack-public" }
            if name == "private" { return IntakeChannel.privateId }
            return ws.intakeChannels.first { $0.id == name || $0.name.lowercased() == name.lowercased() || $0.externalRef == name }?.id
        }
        func state() -> String {
            guard let c = ui.config else { return "not loaded" + (ui.error.map { " error=\($0)" } ?? "") }
            var lines = ["options agent=\(c.options.agent) auto_join=\(c.options.autoJoin) external_actions=\(c.options.externalActions) customer_visibility=\(c.options.customerVisibility.rawValue) unfurls=\(c.options.unfurls)"]
            for w in c.workspaces { lines.append("workspace \(w.title) \(w.workspaceId) allowed=\(w.asksAllowed)") }
            for ch in c.channels { lines.append("channel \(ch.label) \(SlackAsksRules.channelKind(ch)) config=\(ch.intakeChannelId.flatMap { ws.intakeChannel($0)?.name } ?? "-")") }
            for (id, o) in c.channelOptions.sorted(by: { $0.key < $1.key }) {
                let name = ws.intakeChannel(id)?.name ?? id
                lines.append("options \(name) emoji=\(o.emoji) pings=\(o.pings.map(\.rawValue).joined(separator: ",")) customer=\(o.customerId.flatMap { ws.customers[$0]?.name } ?? "-")")
            }
            if let e = ui.error { lines.append("error \(e)") }
            return lines.joined(separator: "\n")
        }
        switch sub {
        case "state": return state()
        case "load":
            await ui.load(app)
            return state()
        case "set":
            guard f.count == 2 else { return "error usage: sasks set <key>|on|off" }
            await ui.setOption(f[0], f[1] == "on" || f[1] == "true", app)
            return state()
        case "visibility":
            await ui.setOption("customer_visibility", rest, app)
            return state()
        case "configure":
            guard let ch = ui.config?.channels.first(where: { $0.channelId == rest || $0.name == rest.trimmingCharacters(in: CharacterSet(charactersIn: "#")) }) else { return "error unknown channel" }
            let id = await ui.configure(ch, app)
            try? await Task.sleep(for: .milliseconds(600))
            return id.map { "configured \($0)\n" + state() } ?? "error \(ui.error ?? "-")"
        case "emoji":
            guard f.count == 2, let id = intake(f[0]) else { return "error usage: sasks emoji <intake>|on|off" }
            await ui.setChannel(id, "emoji", f[1] == "on", app)
            return state()
        case "pings":
            guard f.count == 2, let id = intake(f[0]) else { return "error usage: sasks pings <intake>|<list>" }
            let list = f[1] == "none" ? [] : f[1].components(separatedBy: ",")
            await ui.setChannel(id, "pings", list, app)
            return state()
        case "customer":
            guard f.count == 2, let id = intake(f[0]) else { return "error usage: sasks customer <intake>|<id|none>" }
            let value: Any = f[1] == "none" ? NSNull() : (ws.customers.values.first { $0.name == f[1] }?.id ?? f[1])
            await ui.setChannel(id, "customer_id", value, app)
            return state()
        case "scroll":
            if rest.hasPrefix("card "), let id = intake(String(rest.dropFirst(5))) {
                AsksUI.shared.expanded.insert(id)
                try? await Task.sleep(for: .milliseconds(300))
                app.settingsScrollTarget = "asks-card-" + id
            } else {
                app.settingsScrollTarget = rest == "channels" ? "asks-slack-channels" : "asks-slack"
            }
            try? await Task.sleep(for: .milliseconds(600))
            return "scrolled \(rest)"
        case "refresh":
            await ui.refresh(app)
            return state()
        default:
            return "error unknown sub \(sub)"
        }
    }
}
#endif
