#if DEBUG
import Foundation
import TangentKit

/// Settings › Integrations › Figma, through the same calls the view makes.
///
///     figma state                 the connection as loaded (account, email, kind, editable, oauth)
///     figma form <token>          fills the token field (no save)
///     figma connect <token>       the token form's Connect
///     figma sign-in               "Connect Figma" with Figma sign-in (prints the page; no browser under automation)
///     figma disconnect            Disconnect
///     figma scroll                scrolls Settings › Integrations to the Figma section
extension Automation {
    func figmaVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "figma" else { return nil }
        let ui = FigmaUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: figma <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        switch sub {
        case "state":
            await ui.load(app)
            guard let s = ui.state else { return ui.forbidden ? "error forbidden" : "error \(ui.status ?? "not loaded")" }
            let c = s.connection.map { "account=\($0.account ?? "-") email=\($0.email ?? "-") kind=\($0.kind) status=\($0.status ?? "-") by=\($0.connectedBy ?? "-")" } ?? "none"
            return "figma=[\(c)] oauth=\(s.oauthAvailable) editable=\(s.editable)"
        case "form":
            if ui.state == nil { await ui.load(app) }
            ui.token = rest
            return "ok form filled (\(rest.count) characters)"
        case "connect":
            if ui.state == nil { await ui.load(app) }
            ui.token = rest
            let ok = await ui.connectToken(app)
            return ok ? "ok \(ui.status ?? "")" : "error \(ui.status ?? "failed")"
        case "sign-in":
            await ui.signIn(app, open: false)
            return ui.signInURL.map { "ok \($0.absoluteString)" } ?? "error \(ui.status ?? "")"
        case "disconnect":
            await ui.disconnect(app)
            return "ok \(ui.status ?? "")"
        case "scroll":
            app.settingsScrollTarget = "integrations-figma"
            return "ok"
        default:
            return "error unknown figma command \(sub)"
        }
    }
}
#endif
