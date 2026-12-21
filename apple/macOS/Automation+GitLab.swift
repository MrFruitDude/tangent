#if DEBUG
import Foundation
import TangentKit

/// Settings › Integrations › GitLab and Origin, through the same calls the views make.
///
///     gitlab state                          the connection, webhook, triggers, linkbacks and autolink values as loaded
///     gitlab form k=v …                     fills the "Connect GitLab" form (no save): self_hosted=true base= token= secret=
///     gitlab connect k=v …                  the form's Connect (same keys)
///     gitlab disconnect                     the connection row's Disconnect
///     gitlab set linkbacks=… linkbacks_private=…   the linkback switches
///     gitlab autolinks <group/project>      "Set it up for me"
///     gitlab open-label <ISSUE-ID>          the context-menu title for the issue's first pull request ("Open on GitLab")
///     gitlab scroll gitlab|gitlab-linkbacks|gitlab-autolinks|origin|origin-linkbacks
///     origin state                          the app, webhook URL, events and linkbacks as loaded
///     origin form k=v …                     fills "Turn on Origin" (no save): app_id= key=<path to .pem> api_url=
///     origin enable k=v …                   the form's Turn on (same keys)
///     origin disable                        Turn off
///     origin set linkbacks=… linkbacks_private=…
extension Automation {
    func gitLabVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "gitlab" || command == "origin" else { return nil }
        let ui = CodeHostConnectionsUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: \(command) <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        func pairs(_ s: String) -> [String: String] {
            var out: [String: String] = [:]
            for p in s.split(separator: " ") {
                let kv = p.split(separator: "=", maxSplits: 1).map(String.init)
                if kv.count == 2 { out[kv[0]] = kv[1] }
            }
            return out
        }
        func bools(_ s: String) -> [String: Bool] { pairs(s).mapValues { $0 == "true" } }
        if command == "origin" {
            switch sub {
            case "state":
                await ui.load(app)
                guard let s = ui.origin else { return "error \(ui.originStatus ?? "not loaded")" }
                let c = s.connection.map { "app=\($0.appId) api=\($0.apiUrl) status=\($0.status ?? "-")" } ?? "off"
                return "origin=[\(c)] webhook=\(s.webhookUrl) events=\(s.events.count) linkbacks=\(s.settings.linkbacks) private=\(s.settings.linkbacksPrivate) editable=\(s.editable)"
            case "form", "enable":
                if ui.origin == nil { await ui.load(app) }
                let p = pairs(rest)
                ui.originDraft = OriginDraft(appId: p["app_id"] ?? "", privateKey: p["key"].flatMap { try? String(contentsOfFile: $0, encoding: .utf8) } ?? "", apiUrl: p["api_url"] ?? "")
                if sub == "form" { return "ok form app_id=\(ui.originDraft.appId)" }
                let ok = await ui.enableOrigin(app)
                return ok ? "ok \(ui.originStatus ?? "")" : "error \(ui.originStatus ?? "failed")"
            case "disable":
                await ui.disableOrigin(app)
                return "ok \(ui.originStatus ?? "")"
            case "set":
                let ok = await ui.setOrigin(app, bools(rest))
                return ok ? "ok linkbacks=\(ui.origin?.settings.linkbacks ?? false) private=\(ui.origin?.settings.linkbacksPrivate ?? false)" : "error \(ui.originStatus ?? "")"
            default:
                return "error unknown origin command \(sub)"
            }
        }
        switch sub {
        case "state":
            await ui.load(app)
            guard let s = ui.gitlab else { return "error \(ui.gitlabStatus ?? "not loaded")" }
            let c = s.connection.map { "\($0.title) user=@\($0.username) version=\($0.version) scopes=\($0.scopes.joined(separator: ",")) can_write=\($0.canWrite) secret=\($0.webhookSecret == nil ? "hidden" : "shown") status=\($0.status ?? "-")" } ?? "not connected"
            return "gitlab=[\(c)] webhook=\(s.webhookUrl) triggers=\(s.triggers.joined(separator: ",")) min=\(s.minVersion) linkbacks=\(s.settings.linkbacks) private=\(s.settings.linkbacksPrivate) issues_url=\(s.autolinks.issuesUrl) editable=\(s.editable)"
        case "form", "connect":
            if ui.gitlab == nil { await ui.load(app) }
            let p = pairs(rest)
            ui.gitlabDraft = GitLabDraft(selfHosted: p["self_hosted"] == "true", baseUrl: p["base"] ?? "", token: p["token"] ?? "", webhookSecret: p["secret"] ?? "")
            if sub == "form" { return "ok form self_hosted=\(ui.gitlabDraft.selfHosted) base=\(ui.gitlabDraft.normalizedBase)" }
            let ok = await ui.connectGitLab(app)
            return ok ? "ok \(ui.gitlabStatus ?? "")" : "error \(ui.gitlabStatus ?? "failed")"
        case "disconnect":
            await ui.disconnectGitLab(app)
            return "ok \(ui.gitlabStatus ?? "")"
        case "set":
            let ok = await ui.setGitLab(app, bools(rest))
            return ok ? "ok linkbacks=\(ui.gitlab?.settings.linkbacks ?? false) private=\(ui.gitlab?.settings.linkbacksPrivate ?? false)" : "error \(ui.gitlabStatus ?? "")"
        case "autolinks":
            await ui.setUpAutolinks(app, project: rest)
            return ui.autolinkStatus ?? "error"
        case "open-label":
            let ws = app.workspace
            guard let issue = ws.issues.values.first(where: { ws.identifier($0).lowercased() == rest.lowercased() }) else { return "error unknown issue" }
            guard let a = ws.visibleAttachments(for: issue.id).first(where: { $0.kind == .pullRequest }) else { return "error no pull request" }
            return "Open on \(a.codeHostName)"
        case "scroll":
            app.settingsScrollTarget = "integrations-\(rest.isEmpty ? "gitlab" : rest)"
            return "ok"
        default:
            return "error unknown gitlab command \(sub)"
        }
    }
}
#endif
