#if DEBUG
import Foundation
import TangentKit

/// Automation verbs for Settings › Integrations › Zendesk, Intercom and Front (SupportViews.swift).
/// `<p>` is `zendesk`, `intercom` or `front`.
///
///     support <p>                         reload the section: "connected <account> <status>: <summary> · reopen … · notes … · ai … · templates …"
///     support-show <p>                    open Settings › Integrations scrolled to the section
///     support-connect <p>|k=v|k=v…        the Connect button with those fields (`api_url=` points at another API host)
///     support-disconnect <p>              its Disconnect button
///     support-set <p>|<switch>|on|off     a switch: reopen_on_completed, reopen_on_canceled, reopen_on_comment,
///                                         note_on_created, note_on_closed, note_on_status, note_on_comment, ai_drafting
///     support-notes <p>|<text>            the routing notes field and its Save button
///     support-template <p>|<name>         tick or untick a template in the Templates menu
///     support-package zendesk|<abs path>  "Download package…" saved to that path: "<bytes> bytes: <files>"
///
/// Salesforce's own rows (SalesforceViews.swift), the same calls as their switches and menus:
///
///     support-sf                          reload them: "restrict … · reopen to … · notes … · mapping … · statuses …"
///     support-sf-set <key>|<value>        restrict_search|reopen_on_completed|reopen_on_canceled|note_on_closed on|off,
///                                         or reopen_status|<case status> (the "Reopen to status" menu)
///     support-sf-map <attribute>|<field>  owner|tier|status|revenue|size to an Account field's API name, or `none`
///     support-sf-show                     open Settings › Integrations scrolled to the customer attributes
extension Automation {
    func supportVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "support" || command.hasPrefix("support-") else { return nil }
        if command.hasPrefix("support-sf") { return await salesforceVerb(command, arg) }
        let f = arg.components(separatedBy: "|")
        guard let p = SupportProvider(rawValue: f[0].trimmingCharacters(in: .whitespaces).lowercased()) else { return "error usage: \(command) zendesk|intercom|front|salesforce…" }
        let ui = SupportUI.shared
        let switches: [String: WritableKeyPath<SupportSettings, Bool>] = [
            "reopen_on_completed": \.reopenOnCompleted, "reopen_on_canceled": \.reopenOnCanceled, "reopen_on_comment": \.reopenOnComment,
            "note_on_created": \.noteOnCreated, "note_on_closed": \.noteOnClosed, "note_on_status": \.noteOnStatus, "note_on_comment": \.noteOnComment,
            "ai_drafting": \.aiDrafting,
        ]
        switch command {
        case "support": await ui.load(app, p)
        case "support-show":
            app.go(.settings(.integrations))
            await ui.load(app, p)
            // Let the page mount its sections before asking it to scroll.
            try? await Task.sleep(for: .milliseconds(700))
            app.settingsScrollTarget = "integrations-\(p.rawValue)"
            return "ok scrolled to integrations-\(p.rawValue)"
        case "support-connect":
            var fields: [String: String] = [:]
            var api: String?
            for pair in f.dropFirst() {
                let kv = pair.split(separator: "=", maxSplits: 1).map(String.init)
                guard kv.count == 2 else { continue }
                if kv[0] == "api_url" { api = kv[1] } else { fields[kv[0]] = kv[1] }
            }
            await ui.connect(app, p, credentials: fields, apiURL: api)
        case "support-disconnect": await ui.disconnect(app, p)
        case "support-package":
            guard p == .zendesk, f.count == 2, f[1].hasPrefix("/") else { return "error usage: support-package zendesk|<absolute path>" }
            await ui.savePackage(app, to: URL(fileURLWithPath: f[1]))
            if let e = ui.errors[p] { return "error \(e)" }
            guard let saved = ui.savedPackage else { return "error nothing saved" }
            return "ok \(saved.bytes) bytes: \(saved.files.joined(separator: ", "))"
        case "support-set":
            guard f.count == 3, let path = switches[f[1]] else { return "error usage: support-set <p>|<switch>|on|off" }
            if ui.states[p] == nil { await ui.load(app, p) }
            await ui.set(app, p, path, f[2] == "on")
        case "support-notes":
            await ui.update(app, p, ["routing_notes": f.dropFirst().joined(separator: "|")])
        case "support-template":
            guard f.count == 2 else { return "error usage: support-template <p>|<name>" }
            if ui.states[p] == nil { await ui.load(app, p) }
            guard let t = ui.states[p]?.templates.first(where: { $0.name.lowercased() == f[1].lowercased() }) else { return "error no template '\(f[1])'" }
            await ui.toggleTemplate(app, p, t.id)
        default: return "error unknown command \(command)"
        }
        if let e = ui.errors[p] { return "error \(e)" }
        guard let s = ui.states[p], s.connected else { return "not connected" }
        let on = switches.keys.sorted().filter { s.settings[keyPath: switches[$0]!] }
        let names = s.settings.templateIds.compactMap { id in s.templates.first { $0.id == id }?.name }
        return "connected \(s.account ?? "-") \(s.status ?? "-"): \(s.summary) · on: \(on.isEmpty ? "none" : on.joined(separator: ",")) · routing notes: \(s.settings.routingNotes.isEmpty ? "-" : s.settings.routingNotes) · \(s.templatesLine): \(names.isEmpty ? "-" : names.joined(separator: ", ")) · app \(s.appURL ?? "-") · setup \([s.packageURL, s.initializeURL, s.submitURL, s.pluginURL, s.componentURL].compactMap { $0 }.joined(separator: " "))"
    }
}

extension Automation {
    func salesforceVerb(_ command: String, _ arg: String) async -> String? {
        let ui = SalesforceUI.shared
        let f = arg.components(separatedBy: "|")
        switch command {
        case "support-sf": await ui.load(app)
        case "support-sf-show":
            // Settings › Integrations scrolled to Salesforce's customer attributes.
            app.go(.settings(.integrations))
            await ui.load(app)
            try? await Task.sleep(for: .milliseconds(700))
            app.settingsScrollTarget = "integrations-salesforce-mapping"
        case "support-sf-set":
            guard f.count == 2 else { return "error usage: support-sf-set <key>|<value>" }
            if f[0] == "reopen_status" {
                await ui.update(app, ["reopen_status": f[1]])
            } else {
                guard ["restrict_search", "reopen_on_completed", "reopen_on_canceled", "note_on_closed"].contains(f[0]) else { return "error unknown setting \(f[0])" }
                await ui.update(app, [f[0]: f[1] == "on"])
            }
        case "support-sf-map":
            guard f.count == 2, SalesforceConfig.attributes.contains(where: { $0.key == f[0] }) else { return "error usage: support-sf-map owner|tier|status|revenue|size|<field>|none" }
            if ui.config == nil { await ui.load(app) }
            await ui.map(app, f[0], to: f[1] == "none" ? nil : f[1])
        default: return "error unknown command \(command)"
        }
        if let e = ui.error { return "error \(e)" }
        guard let c = ui.config else { return "error not loaded" }
        return "ok \(c.summary)"
    }
}
#endif
