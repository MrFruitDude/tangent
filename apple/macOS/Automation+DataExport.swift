#if DEBUG
import Foundation
import TangentKit

/// Automation verbs for Settings › Integrations › Google Sheets and Airbyte (INT-67..69, INT-80).
///
///     gsheets                   reload the section: "connected <account> projects on|off initiatives on|off: <summary> | <title> <rows line> <url>; … | last <ISO time>"
///     gsheets-connect           the Connect Google account button, without opening the browser: "ok <Google consent URL>"
///     gsheets-projects on|off   the Projects switch
///     gsheets-initiatives on|off  the Initiatives switch
///     gsheets-sync              the Update now button: "ok <notice>"
///     gsheets-palette           runs the command menu's "Update Google Sheets" item (the same code): "ok <notice>" or "error not in the menu"
///     gsheets-disconnect        the Disconnect button
///     airbyte                   reload the section: "<summary> | key <shown key or hidden> | url <server URL>"
///     airbyte-on                Turn on / Regenerate key
///     airbyte-off               Turn off
extension Automation {
    func dataExportVerb(_ command: String, _ arg: String) async -> String? {
        let ui = DataExportUI.shared
        func sheets() -> String {
            guard let s = ui.sheets else { return "error: \(ui.error ?? "not loaded")" }
            var out = "\(s.connected ? "connected" : "not connected") \(s.account ?? "-") projects \(s.projects ? "on" : "off") initiatives \(s.initiatives ? "on" : "off"): \(s.summary)"
            if !s.sheets.isEmpty { out += " | " + s.sheets.map { "\($0.title) \($0.rowsLine) \($0.url?.absoluteString ?? "-")\($0.enabled ? "" : " (not updated)")" }.joined(separator: "; ") }
            if let d = s.lastSyncAt { out += " | last \(ISO8601DateFormatter().string(from: d))" }
            if let e = ui.error { out += " | error: \(e)" }
            return out
        }
        func onOff(_ a: String) -> Bool? { a == "on" ? true : a == "off" ? false : nil }
        switch command {
        case "gsheets":
            await ui.load(app)
            return sheets()
        case "gsheets-connect":
            await ui.connect(app, open: false)
            return ui.error.map { "error: \($0)" } ?? "ok \(ui.consentURL?.absoluteString ?? "")"
        case "gsheets-projects", "gsheets-initiatives":
            guard let on = onOff(arg) else { return "error: on|off" }
            if command == "gsheets-projects" { await ui.settings(app, projects: on) } else { await ui.settings(app, initiatives: on) }
            return sheets()
        case "gsheets-sync":
            await ui.syncNow(app)
            return ui.error.map { "error: \($0)" } ?? "ok \(ExportUI.shared.notice ?? "")"
        case "gsheets-palette":
            guard let item = CommandPalette.dataExportCommands(app).first(where: { $0.id == "google-sheets-sync" }) else { return "error not in the menu" }
            _ = item.run()
            for _ in 0..<50 {
                try? await Task.sleep(for: .milliseconds(100))
                if !ui.busy { break }
            }
            return ui.error.map { "error: \($0)" } ?? "ok \(item.title): \(ExportUI.shared.notice ?? "")"
        case "gsheets-disconnect":
            await ui.disconnect(app)
            return sheets()
        case "airbyte":
            await ui.load(app)
            let a = ui.airbyte ?? AirbyteStatus()
            return "\(a.summary) | key \(a.apiKey ?? "hidden") | url \(a.graphqlURL)" + (ui.airbyteError.map { " | error: \($0)" } ?? "")
        case "airbyte-on":
            await ui.airbyteOn(app)
            return ui.airbyteError.map { "error: \($0)" } ?? "ok \(ui.airbyte?.summary ?? "") key \(ui.airbyte?.apiKey ?? "-")"
        case "airbyte-off":
            await ui.airbyteOff(app)
            return ui.airbyteError.map { "error: \($0)" } ?? "ok \(ui.airbyte?.summary ?? "")"
        default:
            return nil
        }
    }
}
#endif
