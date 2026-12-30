import SwiftUI
import TangentKit

// MARK: Slack (INT-01, INT-02, INT-04 to INT-08, INT-13 to INT-20, DIR-171)

/// What the app knows about the Slack connector: the server's status and the workspace's
/// public channels (for pickers). Loaded on demand.
struct SlackState {
    var status: SlackStatus?
    /// Public channels per installed Slack workspace (its id).
    var channelsByWorkspace: [String: [SlackChannel]] = [:]
    /// The install Settings acts on (TangentKit `SlackStatus.chosen`): nil is the first.
    var selectedWorkspace: String?
    var error: String?

    /// The chosen install, as Settings and the bell menus act on it.
    var install: SlackStatus.Install? { status?.chosen(selectedWorkspace) }
    /// The chosen install's channels.
    var channels: [SlackChannel] { install.flatMap { channelsByWorkspace[$0.workspaceId] } ?? [] }
}

extension AppModel {
    func loadSlack() async {
        do {
            slack.status = try await sync.slackStatus()
            slack.error = nil
            if let i = slack.install, slack.channelsByWorkspace[i.workspaceId] == nil {
                slack.channelsByWorkspace[i.workspaceId] = (try? await sync.slackChannels(workspace: i.workspaceId)) ?? []
            }
        } catch {
            slack.error = "Couldn't load Slack: \(error.localizedDescription)"
        }
    }

    /// Change one workspace-wide Slack setting, then reload. Returns an error message, or nil.
    @discardableResult
    func slackSetting(_ key: String, _ value: JSON) async -> String? {
        await slackChange { _ = try await self.sync.slackSetSetting(key, value) }
    }

    /// Settings acts on another installed Slack workspace.
    func chooseSlackWorkspace(_ id: String) async {
        slack.selectedWorkspace = id
        await loadSlack()
    }

    /// Slack channel names this device knows (id → name), for link rows.
    var slackChannelNames: [String: String] {
        var out: [String: String] = [:]
        for list in slack.channelsByWorkspace.values { for c in list { out[c.id] = c.name } }
        for r in slack.status?.subscriptions ?? [] { if let n = r.channelName { out[r.channelId] = n } }
        for a in slack.status?.asks ?? [] { if let n = a.channelName { out[a.channelId] = n } }
        return out
    }

    /// Run a Slack change, then reload. Returns an error message, or nil.
    @discardableResult
    func slackChange(_ change: @escaping () async throws -> Void) async -> String? {
        do {
            try await change()
            await loadSlack()
            return nil
        } catch {
            slack.error = "Couldn't save: \(error.localizedDescription)"
            return slack.error
        }
    }

    /// Route (or re-route) a target to a channel with `events`; an empty list removes the route.
    @discardableResult
    func slackRoute(_ kind: SlackRoute.Kind, _ targetId: String, channel: SlackChannel, events: [String]) async -> String? {
        let workspace = slack.install?.workspaceId
        return await slackChange { try await self.sync.slackSaveRoute(kind: kind, targetId: targetId, channel: channel, events: events, workspace: workspace) }
    }

    func slackChannel(_ route: SlackRoute) -> SlackChannel {
        SlackChannel(id: route.channelId, name: route.channelName ?? slack.channels.first { $0.id == route.channelId }?.name ?? route.channelId)
    }
}

private func copyField(_ app: AppModel, _ text: String, width: CGFloat = 300) -> some View {
    HStack(spacing: 6) {
        Text(text).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).lineLimit(1).truncationMode(.middle)
            .textSelection(.enabled)
        Button { app.copy(text) } label: { Glyph(name: "copy", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain).help("Copy")
    }
    .padding(.horizontal, 9).frame(width: width, height: 28, alignment: .leading)
    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
}

private func smallToggle(_ label: String, _ isOn: Binding<Bool>) -> some View {
    Toggle(label, isOn: isOn).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
}

/// A channel picker shown as a chip.
struct SlackChannelMenu: View {
    @Environment(AppModel.self) private var app
    var title: String
    var exclude: Set<String> = []
    let pick: (SlackChannel) -> Void

    var body: some View {
        Menu {
            let list = app.slack.channels.filter { !exclude.contains($0.id) }
            if list.isEmpty { Text("No channels to pick") }
            ForEach(list) { c in Button("#\(c.name)") { pick(c) } }
        } label: {
            Chip { Glyph(name: "message-square", size: 12); Text(title).lineLimit(1) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

/// The events a route sends, as a menu of checkmarks.
struct SlackEventsMenu: View {
    @Environment(AppModel.self) private var app
    let route: SlackRoute

    var body: some View {
        Menu {
            ForEach(route.availableEvents, id: \.id) { e in
                Button {
                    let events = SlackRoute.toggled(route.events, e.id, kind: route.targetKind)
                    Task { await app.slackRoute(route.targetKind, route.targetId, channel: app.slackChannel(route), events: events) }
                } label: { Text(e.title) + Text(route.events.contains(e.id) ? "  ✓" : "") }
            }
        } label: {
            Chip { Text(route.eventsSummary).lineLimit(1) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("What this channel hears")
    }
}

/// Settings › Integrations › Slack.
struct SlackSettingsSection: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    @State private var asksChannel: SlackChannel?
    @State private var asksTeam: String?
    /// The agent guidance being edited (nil: what the server has).
    @State private var guidanceDraft: String?

    var body: some View {
        let s = app.slack.status
        SettingsSection(title: "Slack", detail: "File issues from Slack messages, keep a thread and an issue's comments in sync, send team, project and initiative activity to channels, get your notifications as direct messages, and preview Tangent links. " + (s?.summary ?? "")) {
            if let s {
                workspaceRows(s)
                if let i = s.chosen(app.slack.selectedWorkspace) {
                    agentRows(i)
                    if s.canManage { CodeChannelRow(slack: true) }
                    personalRows(s, i)
                    asksRows(s, i)
                    routesRows(s, i)
                    extrasRows(s)
                }
                if s.canManage { setupRows(s) }
            } else if let e = app.slack.error {
                SettingsRow(label: "Unavailable", detail: e, last: true) { EmptyView() }
            } else {
                SettingsRow(label: "Loading…", last: true) { ProgressView().controlSize(.small) }
            }
        }
        .task {
            await app.loadSlack()
            await AutomationsUI.shared.load(app)
        }
    }

    /// The agent and automations in this Slack workspace (AUTO-22): the
    /// same switches as Settings › Automations › Slack.
    @ViewBuilder private func agentRows(_ i: SlackStatus.Install) -> some View {
        let ui = AutomationsUI.shared
        if let w = ui.slack.workspaces.first(where: { $0.workspaceId == i.workspaceId }) {
            let manage = ui.slack.canManage
            SettingsRow(label: "Enable the agent in Slack", detail: "Mentions of the Tangent bot and /tangent questions get the agent's answers. When off, the bot only files and links issues.") {
                smallToggle("Enable the agent in Slack", Binding(get: { w.agent }, set: { on in Task { await ui.setSlack(app, workspace: w.workspaceId, agent: on) } })).disabled(!manage)
            }
            .id("integrations-slack-agent")
            SettingsRow(label: "Allow automations", detail: "Slack messages and reactions can start automations, and automations can post, react and send direct messages through the Slack app. Needs the agent too.") {
                smallToggle("Allow automations", Binding(get: { w.automations }, set: { on in Task { await ui.setSlack(app, workspace: w.workspaceId, automations: on) } })).disabled(!manage)
            }
        }
    }

    @ViewBuilder private func workspaceRows(_ s: SlackStatus) -> some View {
        let installs = s.allInstalls
        let chosen = s.chosen(app.slack.selectedWorkspace)
        if !installs.isEmpty {
            // One row per installed Slack workspace; the rows below act on the chosen one.
            ForEach(installs, id: \.workspaceId) { i in
                let isChosen = i.workspaceId == chosen?.workspaceId
                SettingsRow(label: (i.workspaceName ?? i.workspaceId) + (installs.count > 1 && isChosen ? "  ✓" : ""),
                            detail: i.needsReauthorize ? "Missing permissions: \(i.missingScopes.joined(separator: ", "))" : "Workspace connected\(i.installedBy.map { " by \($0)" } ?? "")") {
                    HStack(spacing: 8) {
                        if installs.count > 1 && !isChosen {
                            BarButton(title: "Manage") { Task { await app.chooseSlackWorkspace(i.workspaceId) } }.fixedSize()
                        }
                        if s.canManage {
                            BarButton(title: "Reauthorize", prominent: i.needsReauthorize) { install(i.workspaceId) }.fixedSize()
                            Button("Disconnect", role: .destructive) { Task { await app.slackChange { try await app.sync.slackDisconnect(workspace: i.workspaceId) } } }
                                .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                        }
                    }
                }
            }
            if let i = chosen {
                SettingsRow(label: installs.count > 1 ? "Link previews in \(i.workspaceName ?? i.workspaceId)" : "Link previews", detail: "Show a preview when a link to an issue, project, document or initiative in a public team is posted in Slack. Private teams and personal pages never preview.") {
                    smallToggle(installs.count > 1 ? "Link previews in \(i.workspaceName ?? i.workspaceId)" : "Link previews", Binding(get: { i.unfurls }, set: { on in Task { await app.slackChange { _ = try await app.sync.slackSetUnfurls(on, workspace: i.workspaceId) } } }))
                        .disabled(!s.canManage)
                }
            }
            if s.canManage && s.configured.install {
                SettingsRow(label: "Another Slack workspace", detail: "Connect a second Slack workspace to this Tangent workspace.") {
                    BarButton(title: "Connect") { install(nil) }.fixedSize()
                }
            }
        } else {
            SettingsRow(label: "Not connected", detail: s.configured.install && s.configured.signing ? "Connect your Slack workspace so people can file and link issues from messages." : "Set TANGENT_SLACK_CLIENT_ID, TANGENT_SLACK_CLIENT_SECRET and TANGENT_SLACK_SIGNING_SECRET on the server first.") {
                if s.canManage && s.configured.install {
                    BarButton(title: "Connect Slack", prominent: true) { install(nil) }.fixedSize()
                }
            }
        }
    }

    @ViewBuilder private func personalRows(_ s: SlackStatus, _ i: SlackStatus.Install) -> some View {
        let me = s.me(in: i)
        let ws = i.workspaceId
        SettingsRow(label: "Your Slack account", detail: me.linked ? "Linked. Issues and comments you make from Slack are yours." : "Link your account so issues and comments you make from Slack are yours, and to get notifications there.") {
            if me.linked {
                Button("Unlink") { Task { await app.slackChange { try await app.sync.slackUnlinkMe(workspace: ws) } } }
                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            } else {
                BarButton(title: "Link account") { Task { if let u = try? await app.sync.slackConnectMeURL(workspace: ws) { openURL(u) } } }.fixedSize()
            }
        }
        SettingsRow(label: "Notifications as direct messages", detail: "Everything that arrives in your inbox is also sent to you by the Tangent bot.") {
            smallToggle("Notifications as direct messages", Binding(get: { me.dm }, set: { on in Task { await app.slackChange { _ = try await app.sync.slackSetDirectMessages(on, workspace: ws) } } }))
                .disabled(!me.linked)
        }
    }

    @ViewBuilder private func asksRows(_ s: SlackStatus, _ i: SlackStatus.Install) -> some View {
        let asks = s.scoped(to: i.workspaceId).asks
        ForEach(asks) { a in
            SettingsRow(label: "Asks · \(a.channelLabel)", detail: "New messages in \(a.channelLabel) become triage issues in \(a.teamName) (\(a.teamKey)); the requester hears back in the thread.") {
                if s.canManage {
                    Button("Remove", role: .destructive) { Task { await app.slackChange { try await app.sync.slackDeleteAsks(a.channelId) } } }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                }
            }
        }
        if s.canManage {
            let ws = app.workspace
            SettingsRow(label: "Asks", detail: "Turn requests posted in a channel into triage issues for a team.") {
                HStack(spacing: 6) {
                    SlackChannelMenu(title: asksChannel.map { "#\($0.name)" } ?? "Channel", exclude: Set(asks.map(\.channelId))) { asksChannel = $0 }
                    Menu {
                        ForEach(ws.sortedTeams) { t in Button(t.name) { asksTeam = t.id } }
                    } label: { Chip { Text(asksTeam.flatMap { ws.teams[$0]?.key } ?? "Team") } }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                    BarButton(title: "Add", prominent: true) {
                        guard let c = asksChannel, let t = asksTeam else { return }
                        Task { await app.slackChange { _ = try await app.sync.slackSaveAsks(channel: c, teamId: t, workspace: i.workspaceId) }; asksChannel = nil }
                    }
                    .fixedSize().disabled(asksChannel == nil || asksTeam == nil)
                }
            }
        }
    }

    @ViewBuilder private func routesRows(_ s: SlackStatus, _ i: SlackStatus.Install) -> some View {
        ForEach(s.scoped(to: i.workspaceId).routes) { r in
            SettingsRow(label: "\(r.targetName ?? r.targetId) → \(r.channelLabel)", detail: "\(r.targetKind.rawValue.capitalized) notifications: \(r.eventsSummary)") {
                SlackEventsMenu(route: r)
            }
        }
    }

    /// Workspace-wide Slack settings (server `chat/extras.rs`): agent guidance (INT-04), Workflow
    /// Builder (INT-05), issue ID links (INT-20), project channels (INT-17), templates (INT-08)
    /// and Tangent in Slackbot (INT-06).
    @ViewBuilder private func extrasRows(_ s: SlackStatus) -> some View {
        if let x = s.settings {
            let manage = s.canManage
            let draft = guidanceDraft ?? x.agentGuidance
            VStack(alignment: .leading, spacing: 8) {
                Text("Agent guidance").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text("Tell the Tangent bot how to pick the team, status and project for issues it files from Slack: which channels belong to which project, the status new bugs start in, the team to use when unsure. A channel that receives a project's updates files into that project.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                TextEditor(text: Binding(get: { draft }, set: { guidanceDraft = $0 }))
                    .font(.inter(12.5)).frame(height: 64).scrollContentBackground(.hidden).padding(6)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6)).overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    .disabled(!manage)
                if manage {
                    HStack {
                        Text("\(draft.count) of 4000 characters").font(.inter(11.5)).foregroundStyle(Color.cText3)
                        Spacer()
                        BarButton(title: "Save guidance", prominent: draft != x.agentGuidance) {
                            Task { if await app.slackSetting("agent_guidance", .string(draft)) == nil { guidanceDraft = nil } }
                        }
                        .fixedSize().disabled(draft == x.agentGuidance)
                    }
                }
            }
            .padding(14)
            .overlay(alignment: .bottom) { SettingsDivider() }
            .id("integrations-slack-extras")
            SettingsRow(label: "Workflow Builder", detail: "Let Slack workflows mention the Tangent bot, so a workflow step can file or link issues.") {
                smallToggle("Workflow Builder", Binding(get: { x.workflowMentions }, set: { on in Task { await app.slackSetting("workflow_mentions", .bool(on)) } })).disabled(!manage)
            }
            SettingsRow(label: "Issue ID links", detail: "When someone types an issue ID such as TNG-12, the bot replies in the thread with a link to it, at most once an hour per issue and thread. Issues in private teams are never named.") {
                smallToggle("Issue ID links", Binding(get: { x.issueIdLinks }, set: { on in Task { await app.slackSetting("issue_id_links", .bool(on)) } })).disabled(!manage)
            }
            SettingsRow(label: "Create channel for new projects", detail: "Each new project of a public team gets a public Slack channel that invites its members, bookmarks the project, receives its updates and is renamed with it. Projects only private teams carry get no channel. Connections made before this need to be reauthorized.") {
                smallToggle("Create channel for new projects", Binding(get: { x.projectChannels }, set: { on in Task { await app.slackSetting("project_channels", .bool(on)) } })).disabled(!manage)
            }
            SettingsRow(label: "Templates in Slack", detail: "\(x.templatesSummary). Offered in the Create issue form, with the team's default template once the team is picked. Templates of private teams are never offered.") {
                if manage { SlackTemplateMenu(settings: x) }
            }
            ForEach(x.templates) { t in
                SettingsRow(label: "Template · \(t.name)", detail: t.teamId.flatMap { app.workspace.teams[$0]?.name }.map { "\($0) only" } ?? "Every team") {
                    if manage {
                        Button("Remove", role: .destructive) { Task { await app.slackSetting("templates", .array(x.templateIds(toggling: t.id).map(JSON.string))) } }
                            .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                    }
                }
            }
            SettingsRow(label: "Tangent in Slackbot", detail: "Bring Tangent into Slack's own assistant: in Slackbot's settings, add an MCP server with this address. Each person then signs in with their Tangent account and Slackbot answers with what they can see.") {
                copyField(app, x.mcpUrl)
            }
        }
    }

    @ViewBuilder private func setupRows(_ s: SlackStatus) -> some View {
        SettingsRow(label: "Event requests URL", detail: "Paste into your Slack app's Event Subscriptions.") { copyField(app, s.urls.events) }
        SettingsRow(label: "Interactivity URL", detail: "Interactivity & Shortcuts: add message shortcuts create_issue and link_issue.") { copyField(app, s.urls.interactions) }
        SettingsRow(label: "Redirect URL", detail: "OAuth & Permissions. Steps: docs/integrations/slack.md.", last: true) { copyField(app, s.urls.redirect) }
    }

    /// Install another workspace (nil) or re-authorize one.
    private func install(_ workspace: String?) {
        Task {
            do { openURL(try await app.sync.slackInstallURL(workspace: workspace)) } catch { app.slack.error = "Couldn't start the Slack install: \(error.localizedDescription)" }
        }
    }
}

/// "Add template": the workspace's issue templates (and those of public teams) not yet offered.
struct SlackTemplateMenu: View {
    @Environment(AppModel.self) private var app
    let settings: SlackStatus.Settings

    var body: some View {
        let ws = app.workspace
        let offered = Set(settings.templates.map(\.id))
        let candidates = ws.templates.values
            .filter { !offered.contains($0.id) && ($0.teamId.map { !(ws.teams[$0]?.isPrivate ?? true) } ?? true) }
            .sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
        Menu {
            if candidates.isEmpty { Text("No other templates") }
            ForEach(candidates, id: \.id) { t in
                Button(t.teamId.flatMap { ws.teams[$0]?.key }.map { "\(t.name) (\($0))" } ?? t.name) {
                    Task { await app.slackSetting("templates", .array(settings.templateIds(toggling: t.id).map(JSON.string))) }
                }
            }
        } label: {
            Chip { Glyph(name: "plus", size: 12); Text("Add template") }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .disabled(!settings.canAddTemplate)
        .help(settings.canAddTemplate ? "Offer another template in Slack" : "Slack offers at most \(settings.maxTemplates) templates")
    }
}

/// Route saved issue and project views to Slack (INT-16, INBOX-27).
struct SlackViewMenu: View {
    @Environment(AppModel.self) private var app
    let viewId: String

    var body: some View {
        let s = app.slack.status
        let routes = s?.routes(.view, viewId, workspace: app.slack.install?.workspaceId) ?? []
        Menu("Slack notifications") {
            if s?.allInstalls.isEmpty ?? true {
                Text(s == nil ? "Loading Slack…" : "Slack isn't connected")
            } else {
                ForEach(routes) { r in
                    Menu(r.channelLabel + " · " + r.eventsSummary) {
                        ForEach(r.availableEvents, id: \.id) { e in
                            Button {
                                Task { await app.slackRoute(.view, viewId, channel: app.slackChannel(r), events: SlackRoute.toggled(r.events, e.id, kind: .view)) }
                            } label: {
                                if r.events.contains(e.id) { Label(e.title, systemImage: "checkmark") } else { Text(e.title) }
                            }
                        }
                        Divider()
                        Button("Stop sending to \(r.channelLabel)") { Task { await app.slackChange { try await app.sync.slackDeleteRoute(r.id) } } }
                    }
                }
                Menu("Send to a Slack channel…") {
                    let addable = app.slack.channels.filter { c in !routes.contains { $0.channelId == c.id } }
                    if addable.isEmpty { Text("No channels to pick") }
                    ForEach(addable) { c in
                        Button("#\(c.name)") { Task { await app.slackRoute(.view, viewId, channel: c, events: SlackRoute.events(for: .view, projectView: app.workspace.views[viewId]?.kind == .projects).map(\.id)) } }
                    }
                }
            }
        }
        .task { if app.slack.status == nil { await app.loadSlack() } }
    }
}

/// A team's Slack notifications (team settings).
struct SlackTeamSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        if let s = app.slack.status, let i = app.slack.install {
            let routes = s.routes(.team, teamId, workspace: i.workspaceId)
            SettingsSection(title: "Slack notifications", detail: "Post this team's new issues, status changes, comments and project updates to Slack channels.") {
                ForEach(routes) { r in
                    SettingsRow(label: r.channelLabel) {
                        HStack(spacing: 8) {
                            SlackEventsMenu(route: r)
                            Button("Remove", role: .destructive) { Task { await app.slackChange { try await app.sync.slackDeleteRoute(r.id) } } }
                                .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                        }
                    }
                }
                SettingsRow(label: routes.isEmpty ? "No channel yet" : "Another channel", last: true) {
                    SlackChannelMenu(title: "Add channel", exclude: Set(routes.map(\.channelId))) { c in
                        Task { await app.slackRoute(.team, teamId, channel: c, events: SlackRoute.events(for: .team).map(\.id)) }
                    }
                }
            }
            .id("slack")
        } else {
            Color.clear.frame(height: 0).task { await app.loadSlack() }
        }
    }
}

/// The bell on a project's or initiative's page (INT-14). One menu holds my own
/// following and the Slack channels that hear the page's activity (TangentKit `NotificationBell`).
struct NotificationBellMenu: View {
    @Environment(AppModel.self) private var app
    let kind: SlackRoute.Kind
    let targetId: String

    var body: some View {
        let bell = app.notificationBell(kind, targetId)
        Menu {
            switch bell.following {
            case .toggle(let on):
                Button { app.workspace.toggleFollow(project: targetId) } label: {
                    if on { Label("Following", systemImage: "checkmark") } else { Text("Follow") }
                }
                Text(on ? "You get alerts about new issues, description edits, closure and updates" : "Follow to get alerts about new issues, description edits, closure and updates")
            case .automatic(let who):
                Text(who)
            }
            Divider()
            Section(bell.slackTitle) {
                ForEach(bell.routes) { r in
                    Menu(r.channelLabel + " · " + r.eventsSummary) {
                        ForEach(SlackRoute.events(for: kind), id: \.id) { e in
                            Button {
                                let events = SlackRoute.toggled(r.events, e.id, kind: kind)
                                Task { await app.slackRoute(kind, targetId, channel: app.slackChannel(r), events: events) }
                            } label: {
                                if r.events.contains(e.id) { Label(e.title, systemImage: "checkmark") } else { Text(e.title) }
                            }
                        }
                        Divider()
                        Button("Stop sending to \(r.channelLabel)") { Task { await app.slackChange { try await app.sync.slackDeleteRoute(r.id) } } }
                    }
                }
                if bell.slackConnected {
                    Menu("Send to a Slack channel…") {
                        if bell.addable.isEmpty { Text("No channels to pick") }
                        ForEach(bell.addable) { c in
                            Button("#\(c.name)") { Task { await app.slackRoute(kind, targetId, channel: c, events: SlackRoute.events(for: kind).map(\.id)) } }
                        }
                    }
                } else if MemberRules.seesWorkspaceWide(app.workspace.me) {
                    Button("Connect Slack in Settings…") { app.go(.settings(.services)); app.settingsScrollTarget = "integrations-slack" }
                }
            }
            if kind == .project { teamsSection }
        } label: {
            HStack(spacing: 5) {
                Glyph(name: "bell", size: 12)
                Text(bell.label).font(.inter(12.5, .medium)).lineLimit(1)
            }
            .foregroundStyle(bell.active ? Color.cText : Color.cText2)
            .padding(.horizontal, 9).frame(height: 26)
            .background(bell.active ? Color.cSidebarSelected : Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Notifications: following, Slack and Microsoft Teams channels")
        .accessibilityLabel(bell.label)
        .task {
            if app.slack.status == nil { await app.loadSlack() }
            if kind == .project, ChatConnectorsUI.shared.teams == nil { await ChatConnectorsUI.shared.load(app) }
        }
    }

    /// Microsoft Teams channels that get the project's updates (INT-26), as Settings › Integrations
    /// › Microsoft Teams manages them: the same calls.
    @ViewBuilder private var teamsSection: some View {
        let ui = ChatConnectorsUI.shared
        if let t = ui.teams, t.configured, !t.tenants.isEmpty || t.canManage {
            let b = t.bell(project: targetId, myChannels: ui.teamsChannels)
            Divider()
            Section("Microsoft Teams") {
                ForEach(b.connected) { pc in
                    Menu(pc.label + " · Project updates") {
                        Button("Stop posting to \(pc.label)") { Task { await ui.change(app) { try await app.sync.teamsDisconnectProjectChannel(pc.id) } } }
                    }
                }
                if !b.addable.isEmpty {
                    Menu("Post updates to a Teams channel…") {
                        ForEach(b.addable) { c in Button(c.label) { Task { await ui.connectProject(app, targetId, channel: c) } } }
                    }
                }
                if let note = b.note {
                    if t.tenants.isEmpty {
                        Button(note) { app.go(.settings(.integrations)); app.settingsScrollTarget = "integrations-teams" }
                    } else if !t.me.linked {
                        Button(note + "…") { app.go(.settings(.integrations)); app.settingsScrollTarget = "integrations-teams" }
                    } else {
                        Text(note)
                    }
                }
            }
        }
    }
}

extension AppModel {
    /// The bell's state for a project or initiative.
    func notificationBell(_ kind: SlackRoute.Kind, _ targetId: String) -> NotificationBell {
        let ws = workspace
        let following: NotificationBell.Following
        switch kind {
        case .project: following = .toggle(ws.follows(project: targetId))
        default:
            let i = ws.initiatives[targetId]
            let me = ws.meId
            if let me, i?.ownerId == me { following = .automatic("You get this initiative's news as its owner") }
            else if let me, i?.creatorId == me { following = .automatic("You get this initiative's news as its creator") }
            else { following = .automatic("Its owner and creator get this initiative's news") }
        }
        return NotificationBell(kind: kind, targetId: targetId, following: following, status: slack.status, channels: slack.channels, workspace: slack.install?.workspaceId)
    }
}
