#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Security & access automation (SEC-02, 03, 05, 07, 08, 09). Each verb calls what the page or the
/// connect screen calls; nothing opens a browser (the URL a button would open is returned instead).
///
///     security                          open Settings › Security & access and load it
///     sessions                          my sessions, one per line: id|title|detail|current
///     session-expand <id|index>         show a session's details (what clicking the row does)
///     session-revoke <id|index>         "Revoke access" on one session
///     sessions-revoke-others            "Revoke all" (every session but this one)
///     passkeys                          my passkeys, one per line
///     passkey-page                      "New passkey": the one-time page URL (not opened)
///     passkey-remove <name> | passkey-rename <name>|<new name>
///     ip-allowlist                      Settings › Security (admins): the IP restrictions as the page shows them
///     ip-allowlist-set <a,b,…|->        type the entries into the editor and Save (- clears)
///     logout-everywhere                 the page's "Log out everywhere" (the same as Log out)
///     signin-alt google|passkey         the connect screen's button: the page it would open, or its error
///     connect-pending | connect-confirm a tangent://connect link waiting for its confirmation; confirm it
extension Automation {
    func securityVerb(_ command: String, _ arg: String) async -> String? {
        let ui = SecurityUI.shared
        func session(_ key: String) -> SessionInfo? {
            if let i = Int(key), ui.sessions.indices.contains(i) { return ui.sessions[i] }
            return ui.sessions.first { $0.id == key || SecurityRules.title($0) == key }
        }
        switch command {
        case "security":
            app.go(.settings(.security))
            await ui.load(app)
            return ui.error.map { "error \($0)" } ?? "ok \(ui.sessions.count) sessions, \(ui.passkeys.count) passkeys"
        case "sessions":
            await ui.load(app)
            return ui.sessions.map { "\($0.id)|\(SecurityRules.title($0))|\(SecurityRules.detail($0))|\($0.current ? "current" : "")" }.joined(separator: "\n")
        case "session-expand":
            guard let s = session(arg) else { return "error no session \(arg)" }
            ui.expanded.insert(s.id)
            return SecurityRules.facts(s).map { "\($0.0): \($0.1)" }.joined(separator: "; ")
        case "session-revoke":
            guard let s = session(arg) else { return "error no session \(arg)" }
            guard !s.current else { return "error the current session has no Revoke access button" }
            return await ui.revoke(s, app) ? "ok \(ui.sessions.count) left" : "error \(ui.error ?? "")"
        case "sessions-revoke-others":
            guard let n = await ui.revokeOthers(app) else { return "error \(ui.error ?? "")" }
            return "ok revoked \(n), \(ui.sessions.count) left"
        case "passkeys":
            await ui.load(app)
            return ui.passkeys.map { "\($0.id)|\($0.name)|\($0.createdAt)|\($0.lastUsedAt ?? "never")" }.joined(separator: "\n")
        case "passkey-page":
            return await ui.passkeyPage(app).map(\.absoluteString) ?? "error \(ui.error ?? "")"
        case "passkey-remove":
            guard let p = ui.passkeys.first(where: { $0.name == arg }) else { return "error no passkey \(arg)" }
            return await ui.removePasskey(p, app) ? "ok \(ui.passkeys.count) left" : "error \(ui.error ?? "")"
        case "passkey-rename":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let p = ui.passkeys.first(where: { $0.name == f[0] }) else { return "error usage: passkey-rename <name>|<new name>" }
            return await ui.renamePasskey(p, to: f[1], app) ? "ok" : "error \(ui.error ?? "")"
        case "ip-allowlist":
            app.go(.settings(.workspaceSecurity))
            await ui.load(app)
            guard let l = ui.allowlist else { return ui.error.map { "error \($0)" } ?? "error admins only" }
            return "enabled=\(l.enabled) ranges=\(l.ranges.joined(separator: ",")) your_ip=\(l.yourIp ?? "?")"
        case "ip-allowlist-set":
            ui.allowlistDraft = arg == "-" ? "" : arg.replacingOccurrences(of: ",", with: "\n")
            guard await ui.saveAllowlist(app), let l = ui.allowlist else { return "error \(ui.error ?? "")" }
            return "ok enabled=\(l.enabled) ranges=\(l.ranges.joined(separator: ","))"
        case "logout-everywhere":
            guard app.sync.config != nil else { return "error not signed in" }
            app.signOut()
            try? await Task.sleep(for: .milliseconds(800))
            return app.needsConnection ? "ok signed out" : "ok switched account"
        case "signin-alt":
            guard arg == "google" || arg == "passkey" else { return "error usage: signin-alt google|passkey" }
            let other = OtherSignInUI.shared
            return await other.page(arg, server: app.connectForm.serverURL).map(\.absoluteString) ?? "error \(other.error ?? "")"
        case "connect-pending":
            return app.pendingConnection.map { "pending \($0.url.absoluteString)" } ?? "none"
        case "connect-confirm":
            guard app.pendingConnection != nil else { return "error nothing to confirm" }
            app.confirmPendingConnection()
            try? await Task.sleep(for: .milliseconds(1500))
            return app.needsConnection ? "error still signed out" : "ok \(app.sync.config?.url.absoluteString ?? "")"
        default:
            return nil
        }
    }
}
#endif
