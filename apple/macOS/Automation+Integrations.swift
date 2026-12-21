#if DEBUG
import Foundation
import TangentKit

/// Automation verbs for the integration directory (Settings › Integrations).
///
///     directory                 reloads it; one line per listing shown: "Name [first|third] state: detail"
///     directory-search <text>   the search field ("" clears)
///     directory-category <id>   a category pill (`all` clears)
///     directory-setup <id>      what a listing's button does (opens its adapter panel, scrolls to its section, or names the URL/guide)
///     adapter                   the open adapter panel: "<id> team <key> · addresses: <label> (signed|not signed) … · shown: <url> · error: …"
///     adapter-team <key>        the panel's team menu
///     adapter-secret <text>     the signing secret field (`generate`: the Generate button)
///     adapter-create            its Create address button
///     adapter-rotate [n]        Rotate secret on the n-th address (1-based, default 1)
///     adapter-revoke [n]        Revoke on the n-th address
///     clockify                  reload Settings › Integrations › Clockify: "connected <account> <status>: <summary>"
///     clockify-connect <key>|<workspace>[|<base url>]   the section's Connect button
///     clockify-sync             its Sync now button
///     clockify-disconnect       its Disconnect button
///     gong                      reload Settings › Integrations › Gong: "connected <account> <status> team <key> intake on|off mention on|off: <summary> | guidance: … | calls: <title>: <outcome>; …"
///     gong-connect <key>|<secret>[|<base url>]   the section's Connect button
///     gong-team <key>           its Team menu
///     gong-intake on|off        its Recording intake switch
///     gong-mention on|off       its Mention call participants switch
///     gong-guidance <text>      types into Routing guidance and presses Save guidance
///     gong-sync                 its Check now button
///     gong-disconnect           its Disconnect button
extension Automation {
    func integrationsVerb(_ command: String, _ arg: String) async -> String? {
        switch command {
        case "directory":
            await app.loadIntegrationDirectory()
            let s = app.integrationDirectory
            guard let d = s.directory else { return "error: \(s.error ?? "not loaded")" }
            return d.grouped(query: s.query, category: s.category).flatMap { g in
                g.entries.map { "\($0.name) [\($0.party)] \($0.health.state.rawValue): \($0.health.detail)" }
            }.joined(separator: " | ")
        case "directory-search":
            app.integrationDirectory.query = arg
            return "ok"
        case "directory-category":
            app.integrationDirectory.category = arg == "all" || arg.isEmpty ? nil : arg
            return "ok"
        case "directory-setup":
            guard let e = app.integrationDirectory.directory?.entries.first(where: { $0.id == arg }) else { return "error: no listing '\(arg)'" }
            if InboundSetup.adapter(for: e) != nil {
                await app.toggleAdapterSetup(e)
                return app.integrationDirectory.expanded == e.id ? "ok opened adapter setup for \(e.id)" : "ok closed"
            }
            if e.install.kind == "setup" || e.reviewed != nil {
                let open = app.integrationDirectory.expanded == e.id
                app.integrationDirectory.expanded = open ? nil : e.id
                return open ? "ok closed" : "ok " + (e.setup?.method ?? "published") + " " + e.install.target
            }
            switch e.install.kind {
            case "settings":
                app.settingsScrollTarget = "integrations-\(e.install.target)"
                return "ok scrolled to integrations-\(e.install.target)"
            default:
                return "ok \(e.install.kind) \(e.install.target)"
            }
        case "directory-link":
            let state = app.integrationDirectory
            if arg == "marketplace" { return state.directory?.marketplaceURL?.absoluteString ?? "error no marketplace" }
            guard let id = state.expanded, let e = state.directory?.entries.first(where: { $0.id == id }),
                  let server = app.sync.serverURL else { return "error no setup panel open" }
            if arg == "register" { return e.setup?.registrationURL(on: server)?.absoluteString ?? "error no registration" }
            guard let client = e.reviewed?.first(where: { $0.name == arg }) else { return "error no approved app" }
            return client.url(on: server, install: true)?.absoluteString ?? "error invalid client"
        case "adapter-sre-fixture":
            guard app.integrationDirectory.expanded == "betterstack", let port = UInt16(arg), port > 1024 else { return "error invalid local fixture" }
            app.integrationDirectory.adapter.sreFixturePort = port
            return "ok"
        case "adapter", "adapter-team", "adapter-allquiet", "adapter-secret", "adapter-create", "adapter-rotate", "adapter-revoke":
            guard let id = app.integrationDirectory.expanded,
                  let e = app.integrationDirectory.directory?.entries.first(where: { $0.id == id }) else { return "error: no adapter panel open (directory-setup <id>)" }
            let n = max(1, Int(arg) ?? 1) - 1
            let addresses = app.integrationDirectory.adapter.addresses
            switch command {
            case "adapter-team":
                guard let t = app.workspace.sortedTeams.first(where: { $0.key.lowercased() == arg.lowercased() }) else { return "error: no team '\(arg)'" }
                app.integrationDirectory.adapter.team = t.id
            case "adapter-allquiet":
                guard id == "allquiet", ["us", "eu"].contains(arg) else { return "error: expected us or eu" }
                app.integrationDirectory.adapter.allQuietRegion = arg
                app.integrationDirectory.adapter.allQuietKey = "tangent-fixture-allquiet"
            case "adapter-secret":
                app.integrationDirectory.adapter.secret = arg == "generate" ? InboundSetup.generateSecret() : arg
            case "adapter-create": await app.createAdapterAddress(e)
            case "adapter-rotate":
                guard n < addresses.count else { return "error: no address \(n + 1)" }
                await app.rotateAdapterSecret(e, address: addresses[n].id)
            case "adapter-revoke":
                guard n < addresses.count else { return "error: no address \(n + 1)" }
                await app.revokeAdapterAddress(e, address: addresses[n].id)
            default: await app.loadAdapterAddresses(e)
            }
            let s = app.integrationDirectory.adapter
            let team = s.team.flatMap { app.workspace.teams[$0]?.key } ?? "-"
            var parts = ["\(id) team \(team)", "addresses: " + (s.addresses.isEmpty ? "none" : s.addresses.map { "\($0.label ?? "?") \($0.teamKey ?? "") (\($0.signed == true ? "signed" : "not signed"))" }.joined(separator: ", "))]
            if let made = s.created, let adapter = InboundSetup.adapter(for: e) { parts.append("shown: \(InboundSetup.adapterURL(made, adapter: adapter) ?? "-")") }
            if let r = s.rotated { parts.append("rotated: \(r.label ?? "?") (same address) secret \(s.rotatedSecret ?? "-")") }
            if let err = s.error { parts.append("error: \(err)") }
            return parts.joined(separator: " · ")
        case "tmetric-connect", "tmetric-disconnect":
            if command == "tmetric-connect" { await app.tmetric.connect(app, token: "local-timer-test") }
            else { app.tmetric.disconnect(app) }
            return app.tmetric.error.map { "error " + $0 } ?? (app.tmetric.connected ? "ok connected" : "ok disconnected")
        case "clockify", "clockify-connect", "clockify-sync", "clockify-disconnect":
            let ui = ClockifyUI.shared
            switch command {
            case "clockify-connect":
                let f = arg.components(separatedBy: "|")
                guard f.count >= 2 else { return "error usage: clockify-connect <key>|<workspace>[|<base url>]" }
                await ui.connect(app, key: f[0], workspace: f[1], base: f.count > 2 ? f[2] : nil)
            case "clockify-sync": await ui.syncNow(app)
            case "clockify-disconnect": await ui.disconnect(app)
            default: await ui.load(app)
            }
            if let e = ui.error { return "error \(e)" }
            guard let s = ui.status, s.connected else { return "not connected" }
            return "connected \(s.account ?? "-") \(s.status ?? "-"): \(s.summary)"
        case "gong", "gong-connect", "gong-team", "gong-intake", "gong-mention", "gong-guidance", "gong-sync", "gong-disconnect":
            let ui = GongUI.shared
            switch command {
            case "gong-connect":
                let f = arg.components(separatedBy: "|")
                guard f.count >= 2 else { return "error usage: gong-connect <key>|<secret>[|<base url>]" }
                await ui.connect(app, key: f[0], secret: f[1], base: f.count > 2 ? f[2] : nil)
            case "gong-team":
                guard let t = app.workspace.sortedTeams.first(where: { $0.key.lowercased() == arg.lowercased() }) else { return "error: no team '\(arg)'" }
                await ui.settings(app, teamId: t.id)
            case "gong-intake": await ui.settings(app, intake: arg == "on")
            case "gong-mention": await ui.settings(app, mention: arg == "on")
            case "gong-guidance":
                ui.guidanceDraft = arg
                await ui.settings(app, guidance: ui.guidanceDraft)
            case "gong-sync": await ui.syncNow(app)
            case "gong-disconnect": await ui.disconnect(app)
            default: await ui.load(app)
            }
            if let e = ui.error { return "error \(e)" }
            guard let s = ui.status, s.connected else { return "not connected" }
            let team = s.settings.teamId.flatMap { app.workspace.teams[$0]?.key } ?? "-"
            var out = "connected \(s.account ?? "-") \(s.status ?? "-") team \(team) intake \(s.settings.intake ? "on" : "off") mention \(s.settings.mentionParticipants ? "on" : "off"): \(s.summary)"
            if !s.settings.guidance.isEmpty { out += " | guidance: \(s.settings.guidance)" }
            if let w = s.lastSync?.waiting { out += " | waiting: \(w)" }
            if !s.recent.isEmpty { out += " | calls: " + s.recent.map { "\($0.title): \($0.outcome)" }.joined(separator: "; ") }
            return out
        default:
            return nil
        }
    }
}
#endif
