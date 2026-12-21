import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
import UniformTypeIdentifiers
#endif

// MARK: Microsoft Teams (INT-23 to INT-27) and Discord (INT-73 to INT-76)

/// What the app knows about the Teams and Discord connectors, loaded on demand. One shared
/// value, so Settings, the issue's Add link and automation act on the same state.
@MainActor @Observable
final class ChatConnectorsUI {
    static let shared = ChatConnectorsUI()

    var teams: TeamsStatus?
    var discord: DiscordStatus?
    /// Channels of the Microsoft teams I belong to, for connecting a project.
    var teamsChannels: [TeamsChannel] = []
    var error: String?
    /// The issue whose Add link is asking for a Discord message ("Link Discord message…").
    var discordLinkIssue: String?
    /// What the last Discord link said (shown under the field).
    var discordNotice: String?
    /// What the last Teams app package download said (shown in its row).
    var teamsPackageNotice: String?

    func load(_ app: AppModel) async {
        do {
            teams = try await app.sync.teamsStatus()
            discord = try await app.sync.discordStatus()
            if teams?.me.linked == true {
                teamsChannels = (try? await app.sync.teamsChannels()) ?? []
            } else {
                teamsChannels = []
            }
            error = nil
        } catch {
            self.error = "Couldn't load: \(error.localizedDescription)"
        }
    }

    /// Run a change, then reload. Returns an error message, or nil.
    @discardableResult
    func change(_ app: AppModel, _ work: @escaping () async throws -> Void) async -> String? {
        do {
            try await work()
            await load(app)
            return nil
        } catch {
            self.error = "Couldn't save: \(error.localizedDescription)"
            return self.error
        }
    }

    /// Fetch the Teams app package with this session's token and save the zip at `url` (the
    /// Download button's save panel, or an automation verb). A browser can't fetch it: the server
    /// wants the session's token (INT-23).
    @discardableResult
    func saveTeamsPackage(_ app: AppModel, to url: URL) async -> String? {
        do {
            let data = try await app.sync.teamsAppPackage()
            try data.write(to: url, options: .atomic)
            teamsPackageNotice = "Saved \(url.lastPathComponent) (\(ByteCountFormatter.string(fromByteCount: Int64(data.count), countStyle: .file)))."
            return nil
        } catch {
            teamsPackageNotice = "Couldn't download the app package: \(error.localizedDescription)"
            return teamsPackageNotice
        }
    }

    /// Connect a project to one of my Teams channels (Settings and the project's bell menu).
    @discardableResult
    func connectProject(_ app: AppModel, _ projectId: String, channel: TeamsChannel) async -> String? {
        await change(app) { try await app.sync.teamsConnectProject(projectId, channel: channel.channelId) }
    }

    /// Close the Discord link field (Cancel, Escape, or leaving the issue).
    func closeDiscordLink() {
        discordLinkIssue = nil
        discordNotice = nil
    }

    /// Attach a Discord message to an issue through the server, which names its author and
    /// channel when the bot can read it. Returns the link's title, or an error.
    func linkDiscord(_ app: AppModel, issueId: String, url: String) async -> Result<DiscordLinkResult, Error> {
        do {
            let r = try await app.sync.discordLinkMessage(issueId: issueId, url: url)
            discordNotice = nil
            return .success(r)
        } catch {
            discordNotice = "Couldn't link it: \(error.localizedDescription)"
            return .failure(error)
        }
    }
}

private func smallButton(_ title: String, role: ButtonRole? = nil, _ action: @escaping () -> Void) -> some View {
    Button(title, role: role, action: action).buttonStyle(.plain).font(.inter(12.5, .medium))
        .foregroundStyle(role == .destructive ? Color.red : Color.cText2)
}

private func addressField(_ app: AppModel, _ text: String, width: CGFloat = 300) -> some View {
    HStack(spacing: 6) {
        Text(text).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).lineLimit(1).truncationMode(.middle)
            .textSelection(.enabled)
        Button { app.copy(text) } label: { Glyph(name: "copy", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain).help("Copy")
    }
    .padding(.horizontal, 9).frame(width: width, height: 28, alignment: .leading)
    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
}

/// Settings › Integrations › Microsoft Teams.
struct TeamsSettingsSection: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    @State private var ui = ChatConnectorsUI.shared
    @State private var project: String?
    @State private var channel: TeamsChannel?

    var body: some View {
        let s = ui.teams
        SettingsSection(title: "Microsoft Teams", detail: "Mention Tangent in Teams channels and chats, or message it, to create issues and projects and ask about your work. Connect projects to channels to post their updates there. " + (s?.summary ?? "")) {
            if let s {
                tenantRows(s)
                if s.canManage { CodeChannelRow(slack: false) }
                if !s.tenants.isEmpty {
                    meRow(s)
                    projectRows(s)
                }
                if s.canManage && s.configured { setupRows(s) }
            } else if let e = ui.error {
                SettingsRow(label: "Unavailable", detail: e, last: true) { EmptyView() }
            } else {
                SettingsRow(label: "Loading…", last: true) { ProgressView().controlSize(.small) }
            }
        }
        .task { await ui.load(app) }
    }

    @ViewBuilder private func tenantRows(_ s: TeamsStatus) -> some View {
        ForEach(s.tenants) { t in
            SettingsRow(label: t.title, detail: t.detail) {
                if s.canManage {
                    smallButton("Disconnect", role: .destructive) { Task { await ui.change(app) { try await app.sync.teamsDisconnect(tenant: t.tenantId) } } }
                }
            }
        }
        if s.tenants.isEmpty {
            SettingsRow(label: "Not connected", detail: s.configured ? "An admin of this workspace who is also an admin of your Microsoft tenant connects it, then a Teams admin installs the Tangent app." : "Set TANGENT_TEAMS_APP_ID and TANGENT_TEAMS_APP_PASSWORD on the server first.") {
                if s.canManage && s.configured {
                    BarButton(title: "Connect Microsoft Teams", prominent: true) { connectTenant() }.fixedSize()
                }
            }
        } else if s.canManage && s.configured {
            SettingsRow(label: "Another Microsoft tenant", detail: "Connect another Microsoft tenant to this workspace.") {
                BarButton(title: "Connect") { connectTenant() }.fixedSize()
            }
        }
    }

    @ViewBuilder private func meRow(_ s: TeamsStatus) -> some View {
        SettingsRow(label: "Your Microsoft account", detail: s.meDetail) {
            if s.me.linked {
                smallButton("Disconnect") { Task { await ui.change(app) { try await app.sync.teamsUnlinkMe() } } }
            } else {
                BarButton(title: "Connect account") { Task { if let u = try? await app.sync.teamsConnectMeURL() { openURL(u) } } }.fixedSize()
            }
        }
    }

    @ViewBuilder private func projectRows(_ s: TeamsStatus) -> some View {
        ForEach(s.projectChannels) { pc in
            SettingsRow(label: "\(pc.projectName ?? "Project") → \(pc.label)", detail: "New project updates are posted to this channel, and Tangent knows the project there\(pc.createdByName.map { ". Connected by \($0)" } ?? "").") {
                smallButton("Remove", role: .destructive) { Task { await ui.change(app) { try await app.sync.teamsDisconnectProjectChannel(pc.id) } } }
            }
        }
        let ws = app.workspace
        SettingsRow(label: "Project channel", detail: s.me.linked ? "Post a project's updates to a Teams channel you belong to. Shared channels can't be connected." : "Connect your Microsoft account to pick a channel.") {
            HStack(spacing: 6) {
                Menu {
                    ForEach(ws.projects.values.filter(\.isLive).sorted { $0.name < $1.name }) { p in Button(p.name) { project = p.id } }
                } label: { Chip { Text(project.flatMap { ws.projects[$0]?.name } ?? "Project").lineLimit(1) } }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                Menu {
                    if ui.teamsChannels.isEmpty { Text("No channels to pick") }
                    ForEach(ui.teamsChannels) { c in Button(c.label) { channel = c } }
                } label: { Chip { Glyph(name: "message-square", size: 12); Text(channel?.label ?? "Channel").lineLimit(1) } }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                BarButton(title: "Connect", prominent: true) {
                    guard let p = project, let c = channel else { return }
                    Task { if await ui.connectProject(app, p, channel: c) == nil { project = nil; channel = nil } }
                }
                .fixedSize().disabled(project == nil || channel == nil)
            }
            .disabled(!s.me.linked)
        }
    }

    @ViewBuilder private func setupRows(_ s: TeamsStatus) -> some View {
        SettingsRow(label: "Teams app package", detail: "Upload it in the Teams admin center (Teams apps › Manage apps), or in Teams under Apps › Manage your apps." + (ui.teamsPackageNotice.map { " " + $0 } ?? "")) {
            #if os(macOS)
            BarButton(title: "Download app package") { downloadPackage() }.fixedSize()
            #else
            addressField(app, s.appPackageUrl)
            #endif
        }
        SettingsRow(label: "Messaging endpoint", detail: "The bot's messaging endpoint in Azure Bot Service.") { addressField(app, s.messagingEndpoint) }
        SettingsRow(label: "Redirect URI", detail: "Add it to the Entra app registration as a web redirect.", last: true) { addressField(app, s.redirectUri) }
    }

    private func connectTenant() {
        Task { if let u = try? await app.sync.teamsConnectTenantURL() { openURL(u) } }
    }

    #if os(macOS)
    /// Ask where to save the zip, then fetch it with this session (`saveTeamsPackage`).
    private func downloadPackage() {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = "tangent-teams-app.zip"
        panel.allowedContentTypes = [.zip]
        panel.canCreateDirectories = true
        panel.begin { response in
            guard response == .OK, let url = panel.url else { return }
            Task { @MainActor in await ui.saveTeamsPackage(app, to: url) }
        }
    }
    #endif
}

/// Settings › Integrations › Discord.
struct DiscordSettingsSection: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    @State private var ui = ChatConnectorsUI.shared

    var body: some View {
        let s = ui.discord
        SettingsSection(title: "Discord", detail: "Create issues with /tangent issue, post issues with /tangent search, share your daily wrap with /tangent wrap, and link Discord messages to issues. " + (s?.summary ?? "")) {
            if let s {
                ForEach(s.guilds) { g in
                    SettingsRow(label: g.title, detail: "Enabled\(g.enabledByName.map { " by \($0)" } ?? "")") {
                        if s.canManage { smallButton("Disable", role: .destructive) { Task { await ui.change(app) { try await app.sync.discordDisable(guild: g.guildId) } } } }
                    }
                }
                SettingsRow(label: s.guilds.isEmpty ? "Not enabled" : "Another Discord server", detail: s.configured ? "Adds the Tangent bot to a Discord server you manage, with permission to read message history for linked messages." : "Set the Discord application's id, public key, bot token and client secret on the server first.") {
                    if s.canManage && s.configured {
                        BarButton(title: s.guilds.isEmpty ? "Enable Discord" : "Add", prominent: s.guilds.isEmpty) { Task { if let u = try? await app.sync.discordEnableURL() { openURL(u) } } }.fixedSize()
                    }
                }
                SettingsRow(label: "Your Discord account", detail: s.meDetail) {
                    if s.me.linked {
                        smallButton("Disconnect") { Task { await ui.change(app) { try await app.sync.discordUnlinkMe() } } }
                    } else if s.configured {
                        BarButton(title: "Connect account") { Task { if let u = try? await app.sync.discordConnectMeURL() { openURL(u) } } }.fixedSize()
                    }
                }
                if s.canManage && s.configured {
                    SettingsRow(label: "Interactions endpoint URL", detail: "Paste it into the Discord application's General Information.") { addressField(app, s.interactionsUrl) }
                    SettingsRow(label: "Redirect", detail: "Add it under OAuth2 › Redirects.", last: true) { addressField(app, s.redirectUri) }
                }
            } else if let e = ui.error {
                SettingsRow(label: "Unavailable", detail: e, last: true) { EmptyView() }
            } else {
                SettingsRow(label: "Loading…", last: true) { ProgressView().controlSize(.small) }
            }
        }
        .task { if ui.discord == nil { await ui.load(app) } }
    }
}

/// "Discord message": paste a message link (Discord's Copy Message Link) on an issue.
struct DiscordLinkField: View {
    @Environment(AppModel.self) private var app
    let issueId: String
    @State private var ui = ChatConnectorsUI.shared
    @State private var url = ""
    @FocusState private var focused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                Image(systemName: "bubble.left.and.bubble.right").font(.system(size: 11.5)).foregroundStyle(Color.cText3)
                TextField("Paste a Discord message link, then press Return", text: $url).textFieldStyle(.plain).font(.inter(12.5))
                    .focused($focused)
                    .onSubmit { submit() }
                #if os(macOS)
                    .onExitCommand { close() }
                #endif
                Button("Cancel") { close() }
                    .buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                    .help("Close without linking (Esc)")
            }
            .padding(.horizontal, 10).frame(height: 30)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            if let n = ui.discordNotice { Text(n).font(.inter(11.5)).foregroundStyle(Color.cText3) }
        }
        .onAppear { focused = true }
        // Leaving the issue closes the field: it doesn't wait there for the next visit.
        .onDisappear { if ui.discordLinkIssue == issueId { ui.closeDiscordLink() } }
    }

    private func submit() {
        guard DiscordMessageLink.parse(url) != nil else {
            ui.discordNotice = "That isn't a Discord message link. In Discord, use Copy Message Link."
            return
        }
        let text = url
        Task {
            if case .success = await ui.linkDiscord(app, issueId: issueId, url: text) {
                close()
            }
        }
    }

    private func close() {
        url = ""
        ui.closeDiscordLink()
    }
}
