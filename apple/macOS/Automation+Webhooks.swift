import Foundation
import TangentKit

/// Automation verbs for Settings › API › Webhooks (`WebhookSettings.swift`). They call the same
/// model methods the section's buttons, menus and switch do. Reached from `apiAccessVerb`.
///
///   webhooks                                open Settings › API at Webhooks and load them
///   webhooks-list                           title|scope|types|enabled|failures, one per line
///   webhook-new <label>|<url>|<TEAM or all>|<Type,Type…>   the New webhook form's Create
///   webhook-open <title>                    open a webhook's details (its row's chevron)
///   webhook-close                           close the open details
///   webhook-types <title>|<Type,Type…>      the Data change events menu
///   webhook-edit <title>|<label|url>|<value>  the Label or URL field in its details
///   webhook-enabled <title>|<on|off>        the switch on its row
///   webhook-rotate <title>                  Rotate beside the signing secret
///   webhook-secret <title>                  the secret the details show (first 18 characters)
///   webhook-delete <title>                  Delete, confirmed
///   webhook-form <label>|<url>|<TEAM or all>|<Type,Type…>   fill the New webhook form without sending it
extension Automation {
    func webhooksVerb(_ command: String, _ arg: String) async -> String? {
        let model = app.apiAccess.webhooks
        let ws = app.workspace
        func outcome(_ ok: Bool) -> String { ok ? "ok" : "error \(model.error ?? "failed")" }
        func find(_ title: String) -> Webhook? { model.hooks.first { $0.title == title } }
        func fill(_ f: [String]) {
            model.formOpen = true
            model.label = f[0]
            model.url = f.count > 1 ? f[1] : ""
            model.teamId = f.count > 2 && f[2] != "all" ? ws.teams.values.first { $0.key == f[2] }?.id : nil
            model.types = f.count > 3 ? Set(f[3].split(separator: ",").map(String.init)) : ["Issue"]
        }
        switch command {
        case "webhooks":
            app.go(.settings(.api))
            await app.apiAccess.load(app)
            await model.load(app)
            try? await Task.sleep(for: .milliseconds(300))
            app.apiAccess.scrollTarget = "webhooks"
            try? await Task.sleep(for: .milliseconds(300))
            return model.error.map { "error \($0)" } ?? "ok \(model.hooks.count) webhooks"
        case "webhooks-list":
            return model.hooks.map { "\($0.title)|\($0.scope)|\($0.resourceTypes.joined(separator: ","))|\($0.enabled ? "on" : "off")|\($0.failureStreak)" }.joined(separator: "\n")
        case "webhook-form":
            fill(arg.components(separatedBy: "|"))
            return model.formProblem.map { "ok form problem: \($0)" } ?? "ok form ready"
        case "webhook-new":
            fill(arg.components(separatedBy: "|"))
            guard let h = await model.create(app) else { return outcome(false) }
            return "ok \(h.title) \(h.secret.map { String($0.prefix(14)) + "…" } ?? "")"
        case "webhook-open":
            guard let h = find(arg) else { return "error no webhook \(arg)" }
            model.openId = h.id
            return "ok"
        case "webhook-close":
            model.openId = nil
            return "ok"
        case "webhook-types":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let h = find(f[0]) else { return "error usage: webhook-types <title>|<Type,Type…>" }
            return outcome(await model.setTypes(h, f[1].split(separator: ",").map(String.init), app))
        case "webhook-edit":
            let f = arg.components(separatedBy: "|")
            guard f.count == 3, ["label", "url"].contains(f[1]), let h = find(f[0]) else { return "error usage: webhook-edit <title>|<label|url>|<value>" }
            return outcome(await model.update(h, [f[1]: f[2]], app))
        case "webhook-enabled":
            let f = arg.components(separatedBy: "|")
            guard f.count == 2, let h = find(f[0]) else { return "error usage: webhook-enabled <title>|<on|off>" }
            return outcome(await model.setEnabled(h, f[1] == "on", app))
        case "webhook-rotate":
            guard let h = find(arg) else { return "error no webhook \(arg)" }
            model.openId = h.id
            let ok = await model.rotate(h, app)
            return ok ? "ok \(String(model.rotated?.secret.prefix(18) ?? ""))…" : outcome(false)
        case "webhook-secret":
            guard let h = find(arg) else { return "error no webhook \(arg)" }
            let s = model.rotated?.id == h.id ? model.rotated?.secret : h.secret
            return "ok \(String((s ?? "").prefix(18)))…"
        case "webhook-delete":
            guard let h = find(arg) else { return "error no webhook \(arg)" }
            model.confirmDelete = h
            return outcome(await model.delete(h, app))
        default:
            return nil
        }
    }
}
