#if DEBUG
import Foundation
import TangentKit

/// Settings › Integrations › GitHub and a pull request's changes, through the same calls the
/// views make. One verb, `github <sub> <args>`:
///
///     github state                         hosts, organizations, settings and autolinks as loaded
///     github form k=v …                    fills and opens the "Add a GitHub App" form (no save)
///     github host-add k=v …                the form's Save: kind=github|ghe_cloud|ghes domain= app_id= slug=
///                                          key=<path to .pem> secret= client_id= client_secret= api_url=
///     github host-remove <domain>          a host row's Remove
///     github set k=v …                     linkbacks / linkbacks_private / ai_drafts = true|false, commit=<installation id>
///     github code <owner/name> on|off [host]  a repository's code access switch (host: the installation's)
///     github autolinks <owner/name>        "Create them for me"
///     github diff <ISSUE-ID>               the changes button on the issue's pull request row: line count and first lines
///     github open-placeholder              opens the newest issue a TEAM-NEW placeholder filed and reads it back
///     github scroll github|code|linkbacks|autolinks|account-connected (open Settings › Account first)
extension Automation {
    func gitHubVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "github" else { return nil }
        let ui = GitHubUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: github <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        func pairs(_ s: String) -> [String: String] {
            var out: [String: String] = [:]
            for p in s.split(separator: " ") {
                let kv = p.split(separator: "=", maxSplits: 1).map(String.init)
                if kv.count == 2 { out[kv[0]] = kv[1] }
            }
            return out
        }
        func draft(_ p: [String: String]) -> GitHubHostDraft {
            let key = p["key"].flatMap { try? String(contentsOfFile: $0, encoding: .utf8) } ?? ""
            return GitHubHostDraft(kind: GitHubHost.Kind(rawValue: p["kind"] ?? "github") ?? .github, domain: p["domain"] ?? "", appId: p["app_id"] ?? "", appSlug: p["slug"] ?? "",
                                   privateKey: key, webhookSecret: p["secret"] ?? "", clientId: p["client_id"] ?? "", clientSecret: p["client_secret"] ?? "", apiUrl: p["api_url"] ?? "")
        }

        switch sub {
        case "state":
            await ui.load(app)
            guard let s = ui.state else { return "error \(ui.status ?? "not loaded")" }
            let hosts = s.hosts.map { "\($0.kindRaw):\($0.domain) app=\($0.appId) api=\($0.apiUrl) features=\($0.features.joined(separator: ","))\($0.addOrgUrl.map { " add=\($0)" } ?? "")" }
            let orgs = s.installations.map { o in "\(o.accountLogin)@\(o.host)#\(o.installationId)\(o.commitLinking ? " commits" : "")\(o.enterpriseServer ? " ghes" : "") repos=\(o.repositories.map { "\($0.fullName)\($0.codeAccess ? "(code)" : "")" }.joined(separator: ","))" }
            let st = s.settings
            return "hosts=[\(hosts.joined(separator: " | "))] orgs=[\(orgs.joined(separator: " | "))] linkbacks=\(st.linkbacks) private=\(st.linkbacksPrivate) ai_drafts=\(st.aiDrafts) code_access=\(st.codeAccess.map(\.description).joined(separator: ",")) autolinks=\(s.autolinks.map(\.keyPrefix).joined(separator: ",")) editable=\(s.editable)"
        case "form":
            GitHubAppAutomation.shared.formRequest = draft(pairs(rest))
            return "ok form \(GitHubAppAutomation.shared.formRequest?.kind.rawValue ?? "")"
        case "host-add":
            let d = draft(pairs(rest))
            let updating = ui.state?.hosts.contains { $0.domain == d.normalizedDomain } ?? false
            let ok = await ui.saveHost(app, d, updating: updating)
            if ok { GitHubAppAutomation.shared.formRequest = nil }
            return ok ? "ok \(ui.status ?? "")" : "error \(ui.status ?? "failed")"
        case "host-remove":
            await ui.load(app)
            guard let h = ui.state?.hosts.first(where: { $0.domain == rest }) else { return "error no host \(rest)" }
            await ui.removeHost(app, h.id)
            return "ok hosts=\(ui.state?.hosts.map(\.domain).joined(separator: ",") ?? "")"
        case "set":
            var changes: [String: Any] = [:]
            for (k, v) in pairs(rest) {
                if k == "commit" { changes["commit_installation"] = Int(v) ?? NSNull() } else { changes[k] = v == "true" }
            }
            let ok = await ui.setSettings(app, changes)
            let s = ui.state?.settings
            return ok ? "ok linkbacks=\(s?.linkbacks ?? false) private=\(s?.linkbacksPrivate ?? false) ai_drafts=\(s?.aiDrafts ?? false) commit=\(ui.state?.installations.first { $0.commitLinking }?.accountLogin ?? "-")" : "error \(ui.status ?? "")"
        case "code":
            // `github code <owner/name> on|off [host]`: without a host, the host of the
            // installation that has the repository.
            let p = rest.split(separator: " ").map(String.init)
            guard p.count == 2 || p.count == 3 else { return "error usage: github code <owner/name> on|off [host]" }
            if ui.state == nil { await ui.load(app) }
            let host = p.count == 3 ? p[2] : ui.state?.hosts(of: p[0]).first
            let ok = await ui.setCodeAccess(app, repo: p[0], host: host, enabled: p[1] == "on")
            return ok ? "ok code_access=\(ui.state?.settings.codeAccess.map(\.description).joined(separator: ",") ?? "")" : "error \(ui.status ?? "")"
        case "autolinks":
            await ui.createAutolinks(app, repo: rest)
            return ui.autolinkStatus ?? "error"
        case "diff":
            let ws = app.workspace
            guard let issue = ws.issues.values.first(where: { ws.identifier($0).lowercased() == rest.lowercased() }) else { return "error unknown issue" }
            guard let a = ws.visibleAttachments(for: issue.id).first(where: { $0.kind == .pullRequest }) else { return "error no pull request" }
            if ui.state == nil { await ui.load(app) }
            if ui.diffOpen == a.id { ui.diffOpen = nil }
            await ui.toggleDiff(app, a)
            if let s = ui.diffStatus { return "status \(s)" }
            return "ok lines=\(ui.diff.count) " + ui.diff.prefix(6).map(\.text).joined(separator: " ¶ ")
        case "open-placeholder":
            // The newest issue a TEAM-NEW placeholder filed: opens it and reads it back.
            let ws = app.workspace
            let filed = ws.issues.values.filter { i in ws.attachments(for: i.id).contains { $0.fromPlaceholder } }.max { $0.createdAt < $1.createdAt }
            guard let i = filed else { return "error no placeholder issue" }
            app.clearSelection(); app.open(i.id)
            let labels = i.labelIds.compactMap { ws.labels[$0]?.name }.joined(separator: ",")
            return "ok \(ws.identifier(i)) \"\(i.title)\" state=\(ws.states[i.stateId]?.name ?? "-") assignee=\(i.assigneeId.flatMap { ws.users[$0]?.name } ?? "-") labels=\(labels) project=\(i.projectId.flatMap { ws.projects[$0]?.name } ?? "-")"
        case "scroll":
            app.settingsScrollTarget = rest == "github" ? "integrations-github" : rest.hasPrefix("account") || rest.hasPrefix("preferences") ? rest : "integrations-github-\(rest)"
            return "ok"
        default:
            return "error unknown github command \(sub)"
        }
    }
}
#endif
