#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Automation verbs for Sentry and the monitoring connectors (MonitoringViews.swift) and the
/// Sentry indicator in list rows (RowRenderer, INT-45).
///
///     monitoring                          reload Settings › Integrations › Sentry and Monitoring: one line per vendor
///     monitoring-show [sentry]            open Settings › Integrations scrolled to Sentry or Monitoring
///     monitoring-connect <id>|k=v|k=v…    the Connect button with those fields (`api_url=` points at another API host)
///     monitoring-disconnect <id>          its Disconnect button
///     monitoring-set <id>|sync_status|sync_comments|on|off   a write-back switch
///     sentry-indicators                   list rows that draw the Sentry indicator: "TNG-1 → <url>"
///     sentry-click <identifier>           click the row's Sentry indicator (the list's own click handler, at the
///                                         indicator's drawn rect); prints the URL it opened
///     sentry-unlink <identifier>          the Remove item of the Sentry link's context menu (the same delete call)
extension Automation {
    func monitoringVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "monitoring" || command.hasPrefix("monitoring-") || command.hasPrefix("sentry-") else { return nil }
        let ui = MonitoringUI.shared
        let f = arg.components(separatedBy: "|").map { $0.trimmingCharacters(in: .whitespaces) }
        func listing() -> String {
            if let e = ui.loadError { return "error \(e)" }
            return ui.vendors.map { v in
                var line = "\(v.id): \(v.summary) · \(v.writesLine)"
                if v.hasSettings && v.connected { line += " · status \(v.syncStatus ? "on" : "off") · comments \(v.syncComments ? "on" : "off")" }
                if let e = ui.errors[v.id] { line += " · error \(e)" }
                return line
            }.joined(separator: " | ")
        }
        switch command {
        case "monitoring":
            await ui.load(app)
            return listing()
        case "monitoring-show":
            app.go(.settings(.integrations))
            await ui.load(app)
            try? await Task.sleep(for: .milliseconds(700))
            app.settingsScrollTarget = arg == "sentry" ? "integrations-sentry" : "integrations-monitoring"
            return "ok scrolled to \(app.settingsScrollTarget ?? "-")"
        case "monitoring-connect":
            guard let id = f.first, !id.isEmpty else { return "error usage: monitoring-connect <id>|k=v…" }
            var fields: [String: String] = [:]
            var api: String?
            for pair in f.dropFirst() {
                let kv = pair.split(separator: "=", maxSplits: 1).map(String.init)
                guard kv.count == 2 else { continue }
                if kv[0] == "api_url" { api = kv[1] } else { fields[kv[0]] = kv[1] }
            }
            if ui.vendors.isEmpty { await ui.load(app) }
            await ui.connect(app, id, fields: fields, apiURL: api)
            return ui.errors[id].map { "error \($0)" } ?? listing()
        case "monitoring-spike-fields":
            guard f.count == 2, let team = app.workspace.teams.values.first(where: { $0.key == f[0] }) else { return "error expected team key|incident ID" }
            ui.spikeTeam = team.id
            ui.spikeIncident = f[1]
            return "ok"
        case "monitoring-disconnect":
            await ui.disconnect(app, arg)
            return ui.errors[arg].map { "error \($0)" } ?? listing()
        case "monitoring-set":
            guard f.count == 3, ["sync_status", "sync_comments"].contains(f[1]) else { return "error usage: monitoring-set <id>|sync_status|sync_comments|on|off" }
            if ui.vendors.isEmpty { await ui.load(app) }
            await ui.set(app, f[0], f[1], f[2] == "on")
            return ui.errors[f[0]].map { "error \($0)" } ?? listing()
        case "sentry-indicators":
            guard app.display.fields.contains(.sentry) else { return "the Sentry display property is off" }
            let ws = app.workspace
            let rows = app.sections.flatMap(\.issues).compactMap { i in ws.sentryLink(i.id).map { "\(ws.identifier(i)) → \($0)" } }
            return rows.isEmpty ? "none" : rows.joined(separator: " | ")
        case "sentry-click":
            guard let c = IssueTableView.Coordinator.latest, let table = c.table else { return "error the list is not showing" }
            guard let row = c.rows.firstIndex(where: { if case .issue(let m) = $0 { return m.identifier.lowercased() == arg.lowercased() }; return false }) else { return "error \(arg) is not in the list" }
            guard let view = table.rowView(atRow: row, makeIfNecessary: true) as? DrawnRowView else { return "error no row view" }
            view.needsDisplay = true
            view.displayIfNeeded()
            guard let tip = view.tips.first(where: { $0.1 == RowRenderer.sentryTip }) else { return "error \(arg) draws no Sentry indicator" }
            DevPrefsUI.shared.lastOpened = nil
            let point = NSPoint(x: tip.0.midX, y: table.rect(ofRow: row).minY + tip.0.midY)
            c.click(row: row, point: point, modifiers: [], width: table.bounds.width)
            return "opened \(DevPrefsUI.shared.lastOpened?.absoluteString ?? "nothing") · detail \(app.openIssueId.flatMap { app.workspace.issues[$0] }.map { app.workspace.identifier($0) } ?? "closed")"
        case "sentry-unlink":
            let ws = app.workspace
            guard let issue = ws.issues.values.first(where: { ws.identifier($0).lowercased() == arg.lowercased() }) else { return "error no issue \(arg)" }
            let links = ws.attachments.values.filter { $0.issueId == issue.id && $0.source == "sentry" }
            guard let a = links.first else { return "error \(arg) links no Sentry issue" }
            ws.deleteAttachment(a.id)
            return "removed \(a.url ?? a.id)"
        default:
            return "error unknown command \(command)"
        }
    }
}
#endif
