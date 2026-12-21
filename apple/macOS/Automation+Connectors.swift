import Foundation
import TangentKit

/// Automation verbs for MCP connectors (AgentConnectorsViews.swift, AutomationConnectorsViews.swift).
/// They call the same model methods as the pages' toggles, panels, rows and menus.
///
///   connectors                                 one line per connector: name|scope|team|allowed|account|tools
///   connectors-admin                           open Settings › MCP connectors
///   connectors-policy <on|off>[|all|directory] the admin page's Enable connectors and Manage connectors
///   connector-add-form <workspace|personal|KEY>[|custom|<url>|<name>|<oauth|custom_oauth|headers>]
///                                              open the add panel (filled in, for the custom form)
///   connector-add <workspace|personal|KEY>|<url or catalog:KEY>[|<name>][|<auth>][|<client id>|<secret>]
///                                              add one, as the panel's Add connector or a catalog pick does
///   connector-connect <name>[|Header: value]   Connect: an OAuth sign-in page is followed without a browser
///                                              (as the browser would: the provider's redirect back to Tangent)
///   connector-open <name> / connector-show-all  open a row's details / its Show all
///   connector-disconnect <name> / connector-remove <name>
///   automation-connector-attach <name>         the editor's Add connector menu
///   automation-connector-manage <name>         the row's ⋯ › Manage tools…
///   automation-connector-tool <name>|<tool>|<use on|off>[|<approved on|off>]
///   automation-connector-auto <name>|<on|off>  Automatically approve all tool calls
///   run-approval <approve|deny>[|n]            the selected run's n-th waiting call (1 = first): Approve or Deny
extension Automation {
    func connectorsVerb(_ command: String, _ arg: String) async -> String? {
        let model = ConnectorsModel.shared
        let ws = app.workspace
        let f = arg.components(separatedBy: "|")
        func settle(_ ms: Int = 300) async { try? await Task.sleep(for: .milliseconds(ms)) }
        func named(_ n: String) -> MCPConnector? { model.state.connectors.first { $0.name.lowercased() == n.trimmingCharacters(in: .whitespaces).lowercased() } }
        func scope(_ s: String) -> (String, String?) {
            switch s.lowercased() {
            case "workspace": ("workspace", nil)
            case "personal": ("personal", nil)
            default: ("team", ws.team(forKey: s)?.id)
            }
        }
        switch command {
        case "connectors":
            await model.load(app)
            let p = model.state.policy
            var lines = ["policy|\(p.enabled ? "on" : "off")|\(p.mode)"]
            for k in model.state.connectors {
                lines.append("\(k.name)|\(k.scope)|\(k.team?.key ?? "-")|\(k.allowed ? "allowed" : "not-allowed")|\(k.account?.status ?? "-")|\(k.account?.tools.map(\.name).joined(separator: ",") ?? "-")")
            }
            if let e = model.error { lines.append("error|\(e)") }
            return lines.joined(separator: "\n")
        case "connectors-admin":
            app.go(.settings(.mcpConnectors))
            await model.load(app)
            return "ok"
        case "connectors-policy":
            await model.setPolicy(app, enabled: f[0] == "on", mode: f.count > 1 ? f[1] : nil)
            return model.error.map { "error \($0)" } ?? "ok \(model.state.policy.enabled ? "on" : "off") \(model.state.policy.mode)"
        case "connector-add-form":
            let (sc, team) = scope(f[0])
            var form = ConnectorsModel.AddForm(scope: sc, teamId: team)
            if f.count > 1, f[1] == "custom" {
                form.custom = true
                if f.count > 2 { form.url = f[2] }
                if f.count > 3 { form.name = f[3] }
                if f.count > 4 { form.advanced = true; form.auth = f[4] }
            }
            model.adding = nil
            await settle(100)
            model.adding = form
            await settle()
            return "ok"
        case "connector-add":
            guard f.count >= 2 else { return "error usage: connector-add <scope>|<url or catalog:KEY>[|name]" }
            let (sc, team) = scope(f[0])
            var form = ConnectorsModel.AddForm(scope: sc, teamId: team)
            form.custom = !f[1].hasPrefix("catalog:")
            form.url = f[1]
            if f.count > 2 { form.name = f[2] }
            if f.count > 3, !f[3].isEmpty { form.advanced = true; form.auth = f[3] }
            if f.count > 5 { form.clientId = f[4]; form.clientSecret = f[5] }
            model.adding = form
            // Not connected right away here: `connector-connect` does that, headless.
            model.connectAfterAdd = false
            let k = await model.add(app, form: form, catalogKey: f[1].hasPrefix("catalog:") ? String(f[1].dropFirst(8)) : nil)
            model.connectAfterAdd = true
            return k.map { "ok \($0.name) \($0.scope)" } ?? "error \(model.adding?.error ?? model.error ?? "not added")"
        case "connector-connect":
            guard let k = named(f[0]) else { return "error no connector '\(f[0])'" }
            let headers = f.count > 1 ? ConnectorRules.headers(f[1...].joined(separator: "\n")) : [:]
            let saved = model.openSignIn
            model.openSignIn = { url in Task { await Self.followSignIn(url) } }
            await model.connect(app, k, headers: headers)
            model.openSignIn = saved
            let after = named(f[0])
            return after?.account.map { "ok \($0.status) \($0.tools.count) tools" } ?? "error \(model.error ?? "not connected")"
        case "connector-open":
            guard let k = named(arg) else { return "error no connector '\(arg)'" }
            model.expanded = k.id
            model.showAllTools = false
            await settle()
            return "ok \(k.account?.tools.count ?? 0) tools"
        case "connector-show-all":
            model.showAllTools = true
            await settle()
            return "ok"
        case "connector-disconnect", "connector-remove":
            guard let k = named(arg) else { return "error no connector '\(arg)'" }
            if command == "connector-disconnect" { await model.disconnect(app, k) } else { await model.remove(app, k) }
            return model.error.map { "error \($0)" } ?? "ok"
        case "automation-connector-attach":
            if !model.loaded { await model.load(app) }
            guard let k = named(arg) else { return "error no connector '\(arg)'" }
            AutomationConnectorRules.attach(k.id)
            await settle()
            return "ok \(AutomationsUI.shared.draft.capabilities.connectors.count) attached"
        case "automation-connector-manage":
            guard let k = named(arg) else { return "error no connector '\(arg)'" }
            AutomationConnectorsUI.shared.managing = k.id
            await settle()
            return "ok"
        case "automation-connector-tool":
            guard f.count >= 3, let k = named(f[0]) else { return "error usage: automation-connector-tool <name>|<tool>|<on|off>[|<on|off>]" }
            let all = k.account?.tools.map(\.name) ?? []
            AutomationConnectorRules.update(k.id) { a in
                a.setUses(f[1], f[2] == "on", all: all)
                if f.count > 3 { a.setAlwaysApproved(f[1], f[3] == "on") }
            }
            let a = AutomationsUI.shared.draft.capabilities.connectors.first { $0.id == k.id }
            return "ok \(a?.summary(toolCount: all.count) ?? "-")"
        case "automation-connector-auto":
            guard f.count == 2, let k = named(f[0]) else { return "error usage: automation-connector-auto <name>|<on|off>" }
            AutomationConnectorRules.update(k.id) { $0.autoApprove = f[1] == "on" }
            return "ok"
        case "run-approval":
            let ui = AutomationsUI.shared
            guard let runId = ui.selectedRun, let run = ws.automationRuns.first(where: { $0.id == runId }) else { return "error no run selected" }
            let waiting = run.steps.filter(\.waitingForApproval)
            let n = f.count > 1 ? (Int(f[1]) ?? 1) : 1
            guard waiting.indices.contains(n - 1), let id = waiting[n - 1].approvalId else { return "error no waiting call \(n)" }
            let ok = await model.decide(app, run: runId, approval: id, approve: f[0] == "approve")
            return ok ? "ok" : "error \(model.error ?? "")"
        default:
            return nil
        }
    }

    /// What a browser does with a sign-in page in these runs: the provider (a local fixture that
    /// signs in at once) redirects back to Tangent's callback, which is then loaded.
    private static func followSignIn(_ url: URL) async {
        final class Stop: NSObject, URLSessionTaskDelegate {
            func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest) async -> URLRequest? { nil }
        }
        // One ephemeral session with its own cookies plays the browser: Tangent's start page
        // gives it the sign-in cookie, its Continue link goes to the provider, and the provider's
        // redirect comes back to Tangent with that cookie.
        let session = URLSession(configuration: .ephemeral, delegate: Stop(), delegateQueue: nil)
        guard let (page, _) = try? await session.data(from: url), let html = String(data: page, encoding: .utf8),
              let link = html.components(separatedBy: "data-continue href=\"").dropFirst().first?.components(separatedBy: "\"").first,
              let provider = URL(string: link.replacingOccurrences(of: "&amp;", with: "&").replacingOccurrences(of: "&quot;", with: "\"").replacingOccurrences(of: "&#39;", with: "'")),
              let (_, r) = try? await session.data(from: provider), let http = r as? HTTPURLResponse,
              let loc = http.value(forHTTPHeaderField: "Location"), let back = URL(string: loc) else { return }
        _ = try? await session.data(from: back)
    }
}
