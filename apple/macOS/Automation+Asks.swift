#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Settings › Asks and the Ask card on issues, driven through the calls the page makes
/// (AsksSettings.swift). One verb, `asks <sub> <args>`:
///
///     asks open                                   Settings › Asks
///     asks state                                  the settings row, the manage permission and every channel as the replica holds them
///     asks set <enabled|level|web_forms|slack_advanced>|<value>   a General row (on|off, basic|advanced)
///     asks manage admin|member                    "Manage Asks configuration" picker
///     asks new <name>|<kind>|<ref>                "New channel" sheet, Create (kind slack, email, portal, api)
///     asks scroll channels | tokens <channel>     scrolls the page to the Channels list, or a channel's Intake tokens
///     asks expand <channel>                       opens a channel card (name, or "private")
///     asks connect <channel>|<TEAM>               "Connect team"
///     asks disconnect <channel>|<TEAM>            "Disconnect"
///     asks template <channel>|<TEAM>|<template>   a template's checkbox (toggles)
///     asks default <channel>|<template|none>      "Set as default" / "Clear"
///     asks free <channel>|on|off                  "Create Asks without a template"
///     asks auto <channel>|on|off                  a Slack channel's "Create an Ask from every message"
///     asks token <channel>                        "New token" with the default name; prints the URL shown once
///     asks tokens <channel>                       the channel's tokens: name|vouches|detail (or "hidden")
///     asks token-new <channel>|<name>|vouch|plain  the "New token" form, filled and created
///     asks token-revoke <channel>|<name>          a token's "Revoke"
///     asks card <KEY-n>                           opens the issue; prints its Ask card
extension Automation {
    func asksVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "asks" else { return nil }
        let ws = app.workspace
        let ui = AsksUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: asks <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let f = rest.components(separatedBy: "|").map { $0.trimmingCharacters(in: .whitespaces) }
        func settle() async { try? await Task.sleep(for: .milliseconds(600)) }
        func channel(_ name: String) -> IntakeChannel? {
            let n = name.lowercased()
            if n == "private" { return ws.intakeChannel(IntakeChannel.privateId) }
            return ws.intakeChannels.first { $0.name.lowercased() == n || $0.id == name }
        }
        func team(_ key: String) -> Team? { ws.team(forKey: key.uppercased()) }
        func state() -> String {
            let s = ws.asksSettings
            var lines = ["settings enabled=\(s?.enabled ?? false) level=\(s?.level ?? "-") web_forms=\(s?.webForms ?? false) slack_advanced=\(s?.slackAdvanced ?? false)",
                         "manage_asks=\(app.memberAdmin.permissions?.permissions["manage_asks"] ?? "-") canManage=\(ui.canManage(app))"]
            for c in ws.intakeChannels {
                let teams = c.teams.map { t in
                    let names = t.templateIds.compactMap { ws.templates[$0]?.name }.joined(separator: ",")
                    return "\(ws.teams[t.teamId]?.key ?? t.teamId)[\(names)]"
                }.joined(separator: " ")
                lines.append("channel \(c.name) kind=\(c.kind.rawValue) teams=\(teams.isEmpty ? "-" : teams) default=\(c.defaultTemplateId.flatMap { ws.templates[$0]?.name } ?? "-") free=\(c.allowNoTemplate)"
                             + (c.kind == .slack ? " auto=\(c.autoCreate) autoState=\(AsksRules.autoCreate(c, settings: s)) creates=\(AsksRules.autoCreates(c, settings: s))" : ""))
            }
            lines.append("asks \(ws.asks.count)")
            return lines.joined(separator: "\n")
        }

        switch sub {
        case "open":
            app.go(.settings(.asks))
            await app.memberAdmin.refresh(app)
            await settle()
            return state()
        case "state":
            return state()
        case "set":
            guard f.count == 2 else { return "error usage: asks set <key>|<value>" }
            switch f[0] {
            case "enabled", "web_forms", "slack_advanced": ws.updateAsksSettings([f[0]: .bool(f[1] == "on" || f[1] == "true")])
            case "level": ws.updateAsksSettings(["level": .string(f[1])])
            default: return "error unknown setting \(f[0])"
            }
            await settle()
            return state()
        case "manage":
            await app.memberAdmin.setPermission("manage_asks", rest, app)
            await settle()
            return state()
        case "new":
            guard let kind = IntakeChannelKind(rawValue: f.count > 1 ? f[1] : "slack"), !f[0].isEmpty else { return "error usage: asks new <name>|<kind>|<ref>" }
            let id = ws.createIntakeChannel(name: f[0], kind: kind, externalRef: f.count > 2 ? f[2] : nil)
            ui.expanded.insert(id)
            await settle()
            return state()
        case "scroll":
            // "channels", or "tokens <channel>": that channel's Intake tokens block.
            if rest.hasPrefix("tokens "), let c = channel(String(rest.dropFirst("tokens ".count))) {
                app.settingsScrollTarget = "asks-tokens-" + c.id
            } else {
                app.settingsScrollTarget = rest == "top" ? nil : "asks-channels"
            }
            await settle()
            return "scrolled \(rest)"
        case "expand":
            guard let c = channel(rest) else { return "error unknown channel" }
            ui.expanded.insert(c.id)
            return "expanded \(c.name)"
        case "connect", "disconnect":
            guard f.count == 2, let c = channel(f[0]), let t = team(f[1]) else { return "error usage: asks \(sub) <channel>|<TEAM>" }
            if sub == "connect" {
                if let p = AsksRules.connectProblem(c, team: t, in: ws) { return "refused \(p)" }
                ws.connectTeam(t.id, to: c.id)
            } else {
                ws.disconnectTeam(t.id, from: c.id)
            }
            ui.expanded.insert(c.id)
            await settle()
            return state()
        case "template":
            guard f.count == 3, let c = channel(f[0]), let t = team(f[1]),
                  let tpl = AsksRules.eligibleTemplates(team: t.id, in: Array(ws.templates.values)).first(where: { $0.name.lowercased() == f[2].lowercased() })
            else { return "error usage: asks template <channel>|<TEAM>|<team template name>" }
            ws.toggleAskTemplate(tpl.id, team: t.id, in: c.id)
            await settle()
            return state()
        case "default":
            guard f.count == 2, let c = channel(f[0]) else { return "error usage: asks default <channel>|<template|none>" }
            let enabled = c.teams.flatMap(\.templateIds).compactMap { ws.templates[$0] }
            let tpl = f[1] == "none" ? nil : enabled.first { $0.name.lowercased() == f[1].lowercased() }?.id
            if f[1] != "none", tpl == nil { return "error that template is not enabled in this channel" }
            ws.setDefaultAskTemplate(tpl, in: c.id)
            await settle()
            return state()
        case "free":
            guard f.count == 2, let c = channel(f[0]) else { return "error usage: asks free <channel>|on|off" }
            ws.updateIntakeChannel(c.id, ["allow_no_template": .bool(f[1] == "on")])
            await settle()
            return state()
        case "auto":
            guard f.count == 2, let c = channel(f[0]) else { return "error usage: asks auto <channel>|on|off" }
            guard ws.setAskAutoCreate(c.id, f[1] == "on") else { return "not-offered \(AsksRules.autoCreateDetail(c, settings: ws.asksSettings))" }
            await settle()
            return state()
        case "token", "token-new":
            let parts = command == "token" ? [rest] : f
            guard let c = channel(parts[0]) else { return "error unknown channel" }
            ui.expanded.insert(c.id)
            ui.tokenFormFor = c.id
            ui.tokenName = parts.count > 1 ? parts[1] : ""
            ui.tokenVouches = parts.count > 2 && parts[2] == "vouch"
            guard let t = await ui.createToken(c.id, app) else { return "error \(ui.error ?? "no token")" }
            return "ok \(t.name) vouches=\(t.vouchesForRequesters) \(t.url ?? "-")"
        case "tokens":
            guard let c = channel(rest) else { return "error unknown channel" }
            ui.expanded.insert(c.id)
            await ui.loadTokens(c.id, app)
            if ui.tokensHidden.contains(c.id) { return "hidden" }
            let list = ui.tokens[c.id] ?? []
            return list.isEmpty ? "none" : list.map { "\($0.name)|vouches=\($0.vouchesForRequesters)|\(AsksRules.tokenDetail($0, creator: $0.createdBy.flatMap { ws.users[$0]?.name }))" }.joined(separator: "\n")
        case "token-revoke":
            guard f.count == 2, let c = channel(f[0]) else { return "error usage: asks token-revoke <channel>|<name>" }
            await ui.loadTokens(c.id, app)
            guard let t = ui.tokens[c.id]?.first(where: { $0.name == f[1] }) else { return "error no token \(f[1])" }
            return await ui.revokeToken(c.id, t, app) ? "ok \(ui.tokens[c.id]?.count ?? 0) left" : "error \(ui.error ?? "")"
        case "card":
            guard let i = ws.issues.values.first(where: { ws.identifier($0).lowercased() == rest.lowercased() }) else { return "error unknown issue" }
            app.open(i.id)
            await settle()
            guard let a = ws.ask(forIssue: i.id) else { return "no ask" }
            let ch = a.channelId.flatMap { ws.intakeChannel($0) }?.name ?? "-"
            return "ask from=\(a.requesterLabel) email=\(a.requesterEmail ?? "-") via=\(ch) private=\(a.isPrivate) account=\(a.requesterUserId.flatMap { ws.users[$0]?.name } ?? "-") state=\(ws.states[i.stateId]?.name ?? "-")"
        default:
            return "error unknown asks command \(sub)"
        }
    }
}
#endif
