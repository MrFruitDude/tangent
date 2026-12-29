#if DEBUG
import Foundation
import TangentKit

/// Automation verbs for the Slack connector (Settings › Integrations › Slack, team settings,
/// the Slack button on projects and initiatives). They call the same AppModel/SyncEngine code as
/// the buttons and menus.
///
///     slack                              reloads; "workspace=… reauthorize=… unfurls=… me=linked dm=… routes=… asks=…"
///     slack-install                      the Slack page Connect/Reauthorize opens (not opened)
///     slack-unfurls on|off               the Link previews switch
///     slack-dm on|off                    Notifications as direct messages
///     slack-route <kind> <name> <#channel> [event,event…]   route a team (key), project or initiative (name); no events: all
///     slack-unroute <kind> <name> <#channel>
///     slack-asks <#channel> <TEAMKEY>    add an Asks channel
///     slack-open [n]                     open the n-th newest issue filed from Slack
///     slack-paste-link <ID> <url> [title]  add a link to an issue (the issue's Add link) and open it
///     slack-scroll [team|extras|agent]   scroll Settings › Integrations (or the open team's settings) to Slack
///                                        (extras: to Agent guidance and the workspace-wide Slack settings;
///                                        agent: to "Enable the agent in Slack" and "Allow automations")
///     slack-workspace <id>               Settings acts on this installed Slack workspace
///     bell <project|initiative> <name>   the bell menu: label, following, Slack channels (and a
///                                        project's Microsoft Teams channels)
///     slack-setting <key> <value>        a workspace-wide Slack setting: agent_guidance <text>, or
///                                        workflow_mentions|issue_id_links|project_channels on|off
///     slack-template add|remove <name>   offer a template in Slack's Create issue form, or stop
///     slack-route view <name> <#channel> [events]   a saved view's Slack notifications (its menu)
extension Automation {
    func slackVerb(_ command: String, _ arg: String) async -> String? {
        switch command {
        case "slack":
            await app.loadSlack()
            guard let s = app.slack.status else { return "error: \(app.slack.error ?? "not loaded")" }
            let routes = s.subscriptions.map { "\($0.targetKind.rawValue):\($0.targetName ?? $0.targetId)->\($0.channelLabel)[\($0.events.joined(separator: ","))]" }
            return [
                "workspace=\(app.slack.install?.workspaceName ?? "none")",
                "installs=\(s.allInstalls.map { $0.workspaceName ?? $0.workspaceId }.joined(separator: ","))",
                "reauthorize=\(s.install?.needsReauthorize ?? false)",
                "unfurls=\(s.install?.unfurls ?? false)",
                "me=\(s.me.linked ? "linked" : "unlinked") dm=\(s.me.dm)",
                "routes=\(routes.joined(separator: " "))",
                "asks=\(s.asks.map { "\($0.channelLabel)->\($0.teamKey)" }.joined(separator: " "))",
                "channels=\(app.slack.channels.count)",
                "summary=\(s.summary)",
                s.settings.map { x in
                    "settings=guidance:\(x.agentGuidance.isEmpty ? "none" : "\(x.agentGuidance.count) chars") workflow:\(x.workflowMentions) idlinks:\(x.issueIdLinks) projectchannels:\(x.projectChannels) templates:[\(x.templates.map(\.name).joined(separator: ","))] mcp:\(x.mcpUrl)"
                } ?? "settings=none",
            ].joined(separator: " | ")
        case "slack-install":
            do { return "ok \(try await app.sync.slackInstallURL().absoluteString)" } catch { return "error: \(error.localizedDescription)" }
        case "slack-unfurls":
            let on = arg == "on", w = app.slack.install?.workspaceId
            return await app.slackChange { _ = try await self.app.sync.slackSetUnfurls(on, workspace: w) } ?? "ok unfurls=\(app.slack.status?.install?.unfurls ?? false)"
        case "slack-dm":
            let on = arg == "on", w = app.slack.install?.workspaceId
            return await app.slackChange { _ = try await self.app.sync.slackSetDirectMessages(on, workspace: w) } ?? "ok dm=\(app.slack.status?.me.dm ?? false)"
        case "slack-route", "slack-unroute":
            let parts = arg.split(separator: " ").map(String.init)
            guard parts.count >= 3, let kind = SlackRoute.Kind(rawValue: parts[0]) else { return "error: slack-route <team|project|initiative> <name> <#channel> [events]" }
            // The name may have spaces: the channel is the first word starting with '#'.
            guard let hash = parts.firstIndex(where: { $0.hasPrefix("#") }), hash > 1 else { return "error: name a #channel" }
            let name = parts[1..<hash].joined(separator: " ")
            let channelName = String(parts[hash].dropFirst())
            await app.loadSlack()
            guard let channel = app.slack.channels.first(where: { $0.name == channelName }) else { return "error: no channel #\(channelName)" }
            let ws = app.workspace
            let target: String?
            switch kind {
            case .team: target = ws.team(forKey: name)?.id
            case .project: target = ws.projects.values.first { $0.name.lowercased() == name.lowercased() }?.id
            case .initiative: target = ws.initiatives.values.first { $0.name.lowercased() == name.lowercased() }?.id
            case .view: target = ws.views.values.first { $0.name.lowercased() == name.lowercased() }?.id
            }
            guard let target else { return "error: no \(kind.rawValue) '\(name)'" }
            let events: [String]
            if command == "slack-unroute" { events = [] }
            else if parts.count > hash + 1 { events = parts[hash + 1].split(separator: ",").map(String.init) }
            else { events = SlackRoute.events(for: kind, projectView: kind == .view && ws.views[target]?.kind == .projects).map(\.id) }
            if let e = await app.slackRoute(kind, target, channel: channel, events: events) { return "error: \(e)" }
            let r = app.slack.status?.routes(kind, target) ?? []
            return "ok " + r.map { "\($0.channelLabel)[\($0.eventsSummary)]" }.joined(separator: " ")
        case "slack-asks":
            let parts = arg.split(separator: " ").map(String.init)
            guard parts.count == 2 else { return "error: slack-asks <#channel> <TEAMKEY>" }
            await app.loadSlack()
            guard let channel = app.slack.channels.first(where: { $0.name == parts[0].trimmingCharacters(in: CharacterSet(charactersIn: "#")) }) else { return "error: no channel \(parts[0])" }
            guard let team = app.workspace.team(forKey: parts[1]) else { return "error: no team \(parts[1])" }
            let w = app.slack.install?.workspaceId
            return await app.slackChange { _ = try await self.app.sync.slackSaveAsks(channel: channel, teamId: team.id, workspace: w) } ?? "ok asks=\(app.slack.status?.asks.map(\.channelLabel).joined(separator: ",") ?? "")"
        case "slack-open":
            // The n-th newest issue filed from Slack (1: newest), opened like a row click.
            let n = max(Int(arg) ?? 1, 1)
            let filed = app.workspace.issues.values.filter { $0.source == "slack" }.sorted { $0.createdAt > $1.createdAt }
            guard filed.count >= n else { return "error: \(filed.count) issues filed from Slack" }
            let i = filed[n - 1]
            app.open(i.id)
            return "ok \(app.workspace.identifier(i)) \(i.title) by \(APIAccessRules.byline(app.workspace.author(i.creatorId, agent: i.agentId)?.signature, i.createdAs))"
        case "slack-paste-link":
            // INT-12: a Slack message link added to an issue (the issue's "Add link" call). It is a
            // plain link: the server names its source Slack and sends nothing to Slack.
            let parts = arg.split(separator: " ", maxSplits: 2).map(String.init)
            guard parts.count >= 2, let i = app.workspace.issues.values.first(where: { app.workspace.identifier($0).lowercased() == parts[0].lowercased() }) else { return "error: slack-paste-link <ID> <url> [title]" }
            guard let id = app.addIssueLink(i.id, parts[1], title: parts.count > 2 ? parts[2] : nil) else { return "error: not a web address" }
            app.open(i.id)
            return "ok \(id)"
        case "slack-setting":
            // The same call as the Settings rows (AppModel.slackSetting).
            let parts = arg.split(separator: " ", maxSplits: 1).map(String.init)
            guard let key = parts.first else { return "error: slack-setting <key> <value>" }
            let rest = parts.count > 1 ? parts[1] : ""
            let value: JSON = key == "agent_guidance" ? .string(rest) : .bool(rest == "on")
            if let e = await app.slackSetting(key, value) { return "error: \(e)" }
            let x = app.slack.status?.settings
            return "ok guidance=\(x?.agentGuidance.count ?? 0) workflow=\(x?.workflowMentions ?? false) idlinks=\(x?.issueIdLinks ?? false) projectchannels=\(x?.projectChannels ?? false)"
        case "slack-template":
            // "Add template" / "Remove" in Settings › Slack › Templates in Slack.
            let parts = arg.split(separator: " ", maxSplits: 1).map(String.init)
            guard parts.count == 2, ["add", "remove"].contains(parts[0]) else { return "error: slack-template add|remove <name>" }
            await app.loadSlack()
            guard let x = app.slack.status?.settings else { return "error: no Slack settings" }
            guard let t = app.workspace.templates.values.first(where: { $0.name.lowercased() == parts[1].lowercased() }) else { return "error: no template '\(parts[1])'" }
            let offered = x.templates.contains { $0.id == t.id }
            if (parts[0] == "add") == offered { return "ok unchanged" }
            if let e = await app.slackSetting("templates", .array(x.templateIds(toggling: t.id).map(JSON.string))) { return "error: \(e)" }
            return "ok templates=\(app.slack.status?.settings?.templates.map(\.name).joined(separator: ",") ?? "")"
        case "slack-workspace":
            await app.chooseSlackWorkspace(arg)
            return "ok chosen=\(app.slack.install?.workspaceId ?? "none")"
        case "bell":
            let parts = arg.split(separator: " ", maxSplits: 1).map(String.init)
            guard parts.count == 2, let kind = SlackRoute.Kind(rawValue: parts[0]), kind != .team else { return "error: bell <project|initiative> <name>" }
            let ws = app.workspace
            let target = kind == .project ? ws.projects.values.first { $0.name.lowercased() == parts[1].lowercased() }?.id
                : ws.initiatives.values.first { $0.name.lowercased() == parts[1].lowercased() }?.id
            guard let target else { return "error: no \(kind.rawValue) '\(parts[1])'" }
            if app.slack.status == nil { await app.loadSlack() }
            let b = app.notificationBell(kind, target)
            let following: String
            switch b.following {
            case .toggle(let on): following = on ? "following" : "not following"
            case .automatic(let who): following = who
            }
            var out = "ok label=\(b.label) | \(following) | \(b.slackTitle): \(b.routes.map { "\($0.channelLabel)[\($0.eventsSummary)]" }.joined(separator: " ")) | addable=\(b.addable.count)"
            // The bell's Microsoft Teams section (INT-26), from the same `bell(project:)` the menu draws.
            if kind == .project {
                let chat = ChatConnectorsUI.shared
                if chat.teams == nil { await chat.load(app) }
                if let t = chat.teams, t.configured, !t.tenants.isEmpty || t.canManage {
                    let tb = t.bell(project: target, myChannels: chat.teamsChannels)
                    out += " | Microsoft Teams: \(tb.connected.map(\.label).joined(separator: ", ")) | teams_addable=\(tb.addable.map(\.label).joined(separator: ", "))\(tb.note.map { " | note=\($0)" } ?? "")"
                }
            }
            return out
        case "slack-scroll":
            // Settings › Integrations' Slack section, or (`team`) a team's Slack notifications.
            app.settingsScrollTarget = arg == "team" ? "slack" : arg == "extras" ? "integrations-slack-extras" : arg == "agent" ? "integrations-slack-agent" : "integrations-slack"
            return "ok"
        default:
            return nil
        }
    }
}
#endif
