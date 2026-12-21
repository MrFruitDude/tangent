#if DEBUG
import Foundation
import TangentKit

/// Automation verbs for the Microsoft Teams and Discord connectors (Settings › Integrations,
/// an issue's Add link › Discord message, the command menu's "Link Discord message…"). They call
/// the same ChatConnectorsUI and SyncEngine code as the buttons.
///
///     teams                                   reloads; "tenants=… me=… projects=… channels=…"
///     teams-connect                           the admin consent page Connect opens (not opened)
///     teams-connect-me                        the sign-in page Connect account opens (not opened)
///     teams-project <project>|<Team › Channel or channel name>   connect a project to a channel
///     teams-project-remove <project>          remove a project's channels
///     discord                                 reloads; "guilds=… me=…"
///     discord-link-open <ID>                  open the issue with Add link › Discord message showing
///     discord-link <ID> <url>                 link a Discord message to the issue (the field's call)
///     chat-open <ID>|teams|discord            open an issue (teams/discord: the newest filed there)
///     chat-scroll teams|discord               scroll Settings › Integrations to that section
///     teams-package-save <path>               the "Download app package" button's fetch and save, to <path>
///     teams-bell-add <project>|<channel>      the project bell's "Post updates to a Teams channel…" item
///     discord-link-state                      which issue's Discord link field is open ("-": none)
extension Automation {
    func chatConnectorsVerb(_ command: String, _ arg: String) async -> String? {
        let ui = ChatConnectorsUI.shared
        switch command {
        case "teams":
            await ui.load(app)
            guard let s = ui.teams else { return "error: \(ui.error ?? "not loaded")" }
            return [
                "tenants=\(s.tenants.map { "\($0.title)[\($0.teams.map { $0.name ?? $0.id }.joined(separator: ","))]" }.joined(separator: " "))",
                "me=\(s.me.linked ? "linked:\(s.me.tenantName ?? "")" : "unlinked")",
                "projects=\(s.projectChannels.map { "\($0.projectName ?? $0.projectId)->\($0.label)" }.joined(separator: " "))",
                "channels=\(ui.teamsChannels.map(\.label).joined(separator: ","))",
                "summary=\(s.summary)",
            ].joined(separator: " | ")
        case "teams-connect":
            do { return "ok \(try await app.sync.teamsConnectTenantURL().absoluteString)" } catch { return "error: \(error.localizedDescription)" }
        case "teams-connect-me":
            do { return "ok \(try await app.sync.teamsConnectMeURL().absoluteString)" } catch { return "error: \(error.localizedDescription)" }
        case "teams-project", "teams-project-remove":
            let parts = arg.split(separator: "|", maxSplits: 1).map { $0.trimmingCharacters(in: .whitespaces) }
            guard let name = parts.first, let project = app.workspace.projects.values.first(where: { $0.name.lowercased() == name.lowercased() }) else { return "error: no project '\(parts.first ?? "")'" }
            if ui.teams == nil { await ui.load(app) }
            if command == "teams-project-remove" {
                for pc in ui.teams?.channels(forProject: project.id) ?? [] {
                    if let e = await ui.change(app, { try await self.app.sync.teamsDisconnectProjectChannel(pc.id) }) { return "error: \(e)" }
                }
                return "ok removed"
            }
            guard parts.count == 2 else { return "error: teams-project <project>|<channel>" }
            let wanted = parts[1].lowercased()
            guard let channel = ui.teamsChannels.first(where: { $0.label.lowercased() == wanted || ($0.channelName ?? "").lowercased() == wanted }) else { return "error: no channel '\(parts[1])' among \(ui.teamsChannels.map(\.label))" }
            if let e = await ui.change(app, { try await self.app.sync.teamsConnectProject(project.id, channel: channel.channelId) }) { return "error: \(e)" }
            return "ok " + (ui.teams?.channels(forProject: project.id).map(\.label).joined(separator: ",") ?? "")
        case "discord":
            await ui.load(app)
            guard let s = ui.discord else { return "error: \(ui.error ?? "not loaded")" }
            return "guilds=\(s.guilds.map(\.title).joined(separator: ",")) | me=\(s.me.linked ? "linked:\(s.me.username ?? "")" : "unlinked") | summary=\(s.summary)"
        case "chat-open":
            // Open an issue like a row click (for captures of what Teams or Discord filed).
            // `teams` or `discord`: the newest issue filed from there.
            let ws = app.workspace
            let filed = ws.issues.values.filter { $0.source == arg }.sorted { $0.createdAt > $1.createdAt }.first?.id
            guard let i = filed ?? chatIssue(arg) else { return "error: no issue \(arg)" }
            app.clearSelection()
            app.open(i)
            return "ok \(ws.issues[i].map { ws.identifier($0) + " " + $0.title } ?? i)"
        case "discord-link-open":
            guard let i = chatIssue(arg) else { return "error: no issue \(arg)" }
            app.open(i)
            ui.discordLinkIssue = i
            return "ok"
        case "discord-link":
            let parts = arg.split(separator: " ", maxSplits: 1).map(String.init)
            guard parts.count == 2, let i = chatIssue(parts[0]) else { return "error: discord-link <ID> <url>" }
            guard DiscordMessageLink.parse(parts[1]) != nil else { return "error: not a Discord message link" }
            switch await ui.linkDiscord(app, issueId: i, url: parts[1]) {
            case .success(let r):
                ui.discordLinkIssue = nil
                app.open(i)
                return "ok \(r.created ? "created" : "unchanged") \(r.title ?? "") · \(r.subtitle ?? "")"
            case .failure(let e):
                return "error: \(e.localizedDescription)"
            }
        case "teams-package-save":
            guard !arg.isEmpty else { return "error: teams-package-save <path>" }
            let url = URL(fileURLWithPath: arg)
            if let e = await ui.saveTeamsPackage(app, to: url) { return "error: \(e)" }
            return "ok \(ui.teamsPackageNotice ?? "")"
        case "teams-bell-add":
            let parts = arg.split(separator: "|", maxSplits: 1).map { $0.trimmingCharacters(in: .whitespaces) }
            guard parts.count == 2, let project = app.workspace.projects.values.first(where: { $0.name.lowercased() == parts[0].lowercased() }) else { return "error: teams-bell-add <project>|<channel>" }
            if ui.teams == nil { await ui.load(app) }
            guard let t = ui.teams else { return "error: \(ui.error ?? "not loaded")" }
            let wanted = parts[1].lowercased()
            guard let c = t.bell(project: project.id, myChannels: ui.teamsChannels).addable.first(where: { $0.label.lowercased() == wanted || ($0.channelName ?? "").lowercased() == wanted }) else { return "error: no addable channel '\(parts[1])'" }
            if let e = await ui.connectProject(app, project.id, channel: c) { return "error: \(e)" }
            return "ok " + (ui.teams?.channels(forProject: project.id).map(\.label).joined(separator: ",") ?? "")
        case "discord-link-state":
            return "open=\(ui.discordLinkIssue.flatMap { id in app.workspace.issues[id].map { app.workspace.identifier($0) } } ?? "-")"
        case "chat-scroll":
            app.settingsScrollTarget = arg == "discord" ? "integrations-discord" : "integrations-teams"
            return "ok"
        default:
            return nil
        }
    }

    private func chatIssue(_ ident: String) -> String? {
        let ws = app.workspace
        return ws.issues.values.first { ws.identifier($0).lowercased() == ident.lowercased() }?.id
    }
}
#endif
