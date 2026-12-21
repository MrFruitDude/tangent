#if DEBUG
import Foundation
import TangentKit

/// Automation verbs for GitHub Issues sync (GitHubIssueSyncViews.swift): the same calls the
/// Settings › Integrations › GitHub Issues rows and the issue banner make.
///
///     ghsync                                  reload; the linked repositories
///     ghsync-show                             open Settings › Integrations scrolled to GitHub Issues
///     ghsync-link <owner/name>|<TEAM>|one_way|two_way   the Link a repository row
///     ghsync-direction <owner/name>|one_way|two_way     the One-way / Two-way menu on a link
///     ghsync-edit <owner/name>|<new owner/name>         Edit link… then Save
///     ghsync-remove <owner/name>              Remove link
///     ghsync-banner <ISSUE-ID>                open the issue; what its GitHub banner shows
extension Automation {
    func gitHubIssueSyncVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "ghsync" || command.hasPrefix("ghsync-") else { return nil }
        let f = arg.components(separatedBy: "|").map { $0.trimmingCharacters(in: .whitespaces) }
        let ui = GitHubIssueSyncUI.shared
        if ui.state == nil { await ui.load(app) }
        func mapping(_ repo: String) -> GitHubIssueMapping? { ui.state?.mappings.first { $0.repo.caseInsensitiveCompare(repo) == .orderedSame } }
        switch command {
        case "ghsync": await ui.load(app)
        case "ghsync-show":
            app.go(.settings(.integrations))
            await ui.load(app)
            try? await Task.sleep(for: .milliseconds(700))
            app.settingsScrollTarget = "integrations-github-issues"
            return "ok scrolled to integrations-github-issues"
        case "ghsync-link":
            guard f.count == 3 else { return "error usage: ghsync-link <owner/name>|<TEAM>|one_way|two_way" }
            guard let repo = ui.state?.repos.first(where: { $0.repo.caseInsensitiveCompare(f[0]) == .orderedSame }) else { return "error the app isn't installed on \(f[0])" }
            guard let team = app.workspace.sortedTeams.first(where: { $0.key.lowercased() == f[1].lowercased() }) else { return "error no team '\(f[1])'" }
            await ui.add(app, repo: repo, team: team.id, direction: f[2])
        case "ghsync-direction":
            guard f.count == 2, let m = mapping(f[0]) else { return "error usage: ghsync-direction <owner/name>|one_way|two_way" }
            await ui.setDirection(app, m.id, f[1])
        case "ghsync-edit":
            guard f.count == 2, let m = mapping(f[0]) else { return "error usage: ghsync-edit <owner/name>|<new owner/name>" }
            ui.editing = m.id
            await ui.moveRepo(app, m.id, to: f[1])
        case "ghsync-remove":
            guard let m = mapping(f[0]) else { return "error no link for '\(f[0])'" }
            await ui.remove(app, m.id)
        case "ghsync-banner":
            let ws = app.workspace
            guard let i = ws.issues.values.first(where: { ws.identifier($0).lowercased() == f[0].lowercased() }) else { return "error unknown issue" }
            app.clearSelection()
            app.open(i.id)
            await ui.item(app, i.id)
            guard let s = ui.items[i.id], s.linked else { return "no banner (not synced)" }
            return "banner \(s.isError ? "error" : s.state ?? "synced"): \(s.title)\(s.detail.map { " — \($0)" } ?? "") [\(s.direction ?? "-")] \(s.url ?? "-")"
        default: return "error unknown command \(command)"
        }
        if let e = ui.error { return "error \(e)" }
        guard let s = ui.state else { return "error nothing loaded" }
        let maps = s.mappings.map { "\($0.repo)->\($0.teamKey ?? "?") \($0.direction) synced=\($0.synced) errors=\($0.errors)" }.joined(separator: ", ")
        return "links: \(maps.isEmpty ? "-" : maps) · repos=\(s.repos.map(\.repo).joined(separator: ",")) · manage=\(s.mayManage)"
    }
}
#endif
