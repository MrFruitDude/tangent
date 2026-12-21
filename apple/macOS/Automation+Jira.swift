#if DEBUG
import Foundation
import TangentKit

/// Automation verbs for Settings › Integrations › Jira and the Jira banners (JiraViews.swift).
/// `<host>` matches a connected site's host (or a part of it).
///
///     jira                                   reload: sites, mappings and your linked account
///     jira-show                              open Settings › Integrations scrolled to Jira
///     jira-scroll                            scroll to the end of the Jira section
///     jira-connect k=v|k=v…                  the Connect button (host, kind, email, username, token, service_account, manual_webhook)
///     jira-secret <host>|<secret>            the webhook secret field and Save
///     jira-jql <host>|<jql>                  the JQL filter field and Save (empty clears it)
///     jira-refresh <host>                    the Refresh button on the synced spaces list
///     jira-map <host>|<SPACE>|<TEAM-KEY>|jira|both   the Link a space row
///     jira-direction <SPACE>|jira|both       the One-way / Two-way menu on a mapping
///     jira-unmap <SPACE>                     the remove button on a mapping
///     jira-link <host>|<email>|<token>       Your Atlassian account: Link account
///     jira-unlink <host>                     Your Atlassian account: Unlink
///     jira-disconnect <host>                 the site's Disconnect button
///     jira-banner <ISSUE-ID>                 open the issue; what its Jira banner shows
///     jira-project-banner <project name>     open the project; what its Jira banner shows
extension Automation {
    func jiraVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "jira" || command.hasPrefix("jira-") else { return nil }
        let f = arg.components(separatedBy: "|")
        let ui = JiraUI.shared
        if ui.overview == nil { await ui.load(app) }
        func site(_ h: String) -> JiraSite? {
            let h = h.trimmingCharacters(in: .whitespaces).lowercased()
            return ui.overview?.sites.first { $0.host.lowercased() == h } ?? ui.overview?.sites.first { $0.host.lowercased().contains(h) && !h.isEmpty }
        }
        func mapping(_ key: String) -> JiraMapping? { ui.overview?.mappings.first { $0.spaceKey.lowercased() == key.lowercased() } }
        func banner(_ s: JiraItemStatus?) -> String {
            guard let s, s.linked else { return "no banner (not synced)" }
            return "banner \(s.isError ? "error" : "synced"): \(s.title)\(s.detail.map { " — \($0)" } ?? "") [\(s.host ?? "-")] \(s.url ?? "-")"
        }
        switch command {
        case "jira": await ui.load(app)
        case "jira-show":
            app.go(.settings(.integrations))
            await ui.load(app)
            try? await Task.sleep(for: .milliseconds(700))
            app.settingsScrollTarget = "integrations-jira"
            return "ok scrolled to integrations-jira"
        case "jira-connect":
            var fields: [String: Any] = [:]
            for pair in f {
                let kv = pair.split(separator: "=", maxSplits: 1).map(String.init)
                guard kv.count == 2 else { continue }
                fields[kv[0]] = ["service_account", "manual_webhook"].contains(kv[0]) ? (kv[1] == "true" || kv[1] == "on") : kv[1]
            }
            await ui.connect(app, fields)
            if ui.error == nil, let url = ui.pendingWebhookURL { return "ok connected; give the Jira admin \(url)" }
        case "jira-secret":
            guard f.count == 2, let s = site(f[0]) else { return "error usage: jira-secret|<host>|<secret>" }
            await ui.saveSecret(app, site: s.id, f[1])
        case "jira-jql":
            guard f.count >= 1, let s = site(f[0]) else { return "error usage: jira-jql|<host>|<jql>" }
            await ui.setJQL(app, site: s.id, f.dropFirst().joined(separator: "|"))
        case "jira-scroll":
            // The end of the Jira section (the last connected sites and the Connect form).
            app.settingsScrollTarget = "integrations-jira-end"
            try? await Task.sleep(for: .milliseconds(400))
            return "ok"
        case "jira-refresh":
            guard let s = site(f[0]) else { return "error no site '\(f[0])'" }
            await ui.refresh(app, site: s.id)
        case "jira-map":
            guard f.count == 4, let s = site(f[0]) else { return "error usage: jira-map|<host>|<SPACE>|<TEAM-KEY>|jira|both" }
            guard let team = app.workspace.sortedTeams.first(where: { $0.key.lowercased() == f[2].lowercased() }) else { return "error no team '\(f[2])'" }
            await ui.addMapping(app, site: s.id, space: f[1].uppercased(), team: team.id, direction: f[3])
        case "jira-direction":
            guard f.count == 2, let m = mapping(f[0]) else { return "error usage: jira-direction|<SPACE>|jira|both" }
            await ui.setDirection(app, mapping: m.id, f[1])
        case "jira-unmap":
            guard let m = mapping(f[0]) else { return "error no mapping for '\(f[0])'" }
            await ui.removeMapping(app, mapping: m.id)
        case "jira-link":
            guard f.count == 3, let s = site(f[0]) else { return "error usage: jira-link|<host>|<email>|<token>" }
            await ui.linkAccount(app, site: s.id, email: f[1], token: f[2])
        case "jira-unlink":
            guard let s = site(f[0]) else { return "error no site '\(f[0])'" }
            await ui.unlinkAccount(app, site: s.id)
        case "jira-disconnect":
            guard let s = site(f[0]) else { return "error no site '\(f[0])'" }
            await ui.disconnect(app, site: s.id)
        case "jira-banner":
            let ws = app.workspace
            guard let i = ws.issues.values.first(where: { ws.identifier($0).lowercased() == f[0].lowercased() }) else { return "error unknown issue" }
            app.clearSelection()
            app.open(i.id)
            await ui.item(app, "issues", i.id)
            return banner(ui.items["issues:\(i.id)"])
        case "jira-project-banner":
            guard let p = app.workspace.projects.values.first(where: { $0.name.lowercased() == f[0].lowercased() }) else { return "error unknown project" }
            app.go(.project(p.id))
            await ui.item(app, "projects", p.id)
            return banner(ui.items["projects:\(p.id)"])
        default: return "error unknown command \(command)"
        }
        if let e = ui.error { return "error \(e)" }
        guard let o = ui.overview else { return "error nothing loaded" }
        if o.sites.isEmpty { return "not connected" }
        let sites = o.sites.map { s in
            "\(s.host) [\(s.summary)] webhook=\(s.webhook ?? "-") jql=\(s.jql ?? "-") spaces=\(s.spaces.map(\.key).joined(separator: ",")) you=\(s.myAccount ?? "-")"
        }.joined(separator: " ; ")
        let maps = o.mappings.map { "\($0.spaceKey)->\($0.teamKey ?? "?") \($0.direction) synced=\($0.synced) errors=\($0.errors)" }.joined(separator: ", ")
        return "sites: \(sites) · mappings: \(maps.isEmpty ? "-" : maps)"
    }
}
#endif
