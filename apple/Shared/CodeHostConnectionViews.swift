import SwiftUI
import TangentKit

/// The GitLab and Origin connections as last loaded, and the forms' drafts. Settings and
/// automation share it (`server/src/gitlab.rs`, `server/src/origin.rs`).
@MainActor @Observable
final class CodeHostConnectionsUI {
    static let shared = CodeHostConnectionsUI()
    var gitlab: GitLabState?
    var origin: OriginState?
    var gitlabStatus: String?
    var originStatus: String?
    var autolinkStatus: String?
    var gitlabDraft = GitLabDraft()
    var originDraft = OriginDraft()
    /// The server keeps these settings from guests.
    var forbidden = false

    func load(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        do {
            gitlab = try await GitLabState.fetch(c)
            origin = try await OriginState.fetch(c)
            forbidden = false
            // An update form starts from what is connected (secrets stay empty: unchanged).
            if let conn = gitlab?.connection, gitlabDraft == GitLabDraft() {
                let selfHosted = conn.domain.lowercased() != "gitlab.com"
                gitlabDraft = GitLabDraft(selfHosted: selfHosted, baseUrl: selfHosted ? conn.baseUrl : "")
            }
            if let conn = origin?.connection, originDraft == OriginDraft() {
                originDraft = OriginDraft(appId: conn.appId, apiUrl: conn.apiUrl)
            }
        } catch {
            let f = error as? Membership.Failure
            forbidden = f?.status == 403
            if !forbidden { gitlabStatus = f?.message ?? "Couldn't load GitLab and Origin." }
        }
    }

    @discardableResult
    func connectGitLab(_ app: AppModel) async -> Bool {
        guard let c = app.sync.config else { return false }
        let updating = gitlab?.connection != nil
        if let p = gitlabDraft.problem(updating: updating) { gitlabStatus = p; return false }
        gitlabStatus = "Checking the token…"
        do {
            try await GitLabState.connect(c, gitlabDraft)
            gitlabDraft = GitLabDraft()
            await load(app)
            gitlabStatus = "Connected to \(gitlab?.connection?.title ?? "GitLab")"
            return true
        } catch {
            gitlabStatus = (error as? Membership.Failure)?.message ?? "Couldn't connect."
            return false
        }
    }

    func disconnectGitLab(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        do { try await GitLabState.disconnect(c); gitlabStatus = "Disconnected"; await load(app) } catch { gitlabStatus = (error as? Membership.Failure)?.message ?? "Couldn't disconnect." }
    }

    @discardableResult
    func setGitLab(_ app: AppModel, _ changes: [String: Bool]) async -> Bool {
        guard let c = app.sync.config else { return false }
        do { gitlab?.settings = try await GitLabState.saveSettings(c, changes); return true } catch { gitlabStatus = (error as? Membership.Failure)?.message ?? "Couldn't save."; return false }
    }

    func setUpAutolinks(_ app: AppModel, project: String) async {
        guard let c = app.sync.config else { return }
        let p = project.trimmingCharacters(in: .whitespaces)
        guard !p.isEmpty else { autolinkStatus = "Enter a project, like group/project."; return }
        do { try await GitLabState.setUpAutolinks(c, project: p); autolinkStatus = "\(p) now links issue keys to Tangent." } catch { autolinkStatus = (error as? Membership.Failure)?.message ?? "Couldn't set it up." }
    }

    @discardableResult
    func enableOrigin(_ app: AppModel) async -> Bool {
        guard let c = app.sync.config else { return false }
        let updating = origin?.connection != nil
        if let p = originDraft.problem(updating: updating) { originStatus = p; return false }
        originStatus = "Checking the app…"
        do {
            try await OriginState.enable(c, originDraft)
            originDraft = OriginDraft()
            await load(app)
            originStatus = "Origin is on"
            return true
        } catch {
            originStatus = (error as? Membership.Failure)?.message ?? "Couldn't turn Origin on."
            return false
        }
    }

    func disableOrigin(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        do { try await OriginState.disable(c); originStatus = "Origin is off"; await load(app) } catch { originStatus = (error as? Membership.Failure)?.message ?? "Couldn't turn it off." }
    }

    @discardableResult
    func setOrigin(_ app: AppModel, _ changes: [String: Bool]) async -> Bool {
        guard let c = app.sync.config else { return false }
        do { origin?.settings = try await OriginState.saveSettings(c, changes); return true } catch { originStatus = (error as? Membership.Failure)?.message ?? "Couldn't save."; return false }
    }
}

private func inputField(_ title: String, text: Binding<String>, width: CGFloat = 260, secure: Bool = false) -> some View {
    Group {
        if secure { SecureField(title, text: text) } else { TextField(title, text: text) }
    }
    .textFieldStyle(.plain).font(.inter(13))
    .padding(.horizontal, 9).frame(width: width, height: 28)
    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
}

private struct CopyField: View {
    @Environment(AppModel.self) private var app
    let text: String
    var width: CGFloat = 320
    var body: some View {
        HStack(spacing: 6) {
            Text(text).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).lineLimit(1).truncationMode(.middle).textSelection(.enabled)
            Spacer(minLength: 0)
            Button { app.copy(text) } label: { Glyph(name: "copy", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain).help("Copy")
        }
        .padding(.horizontal, 9).frame(width: width, height: 28, alignment: .leading)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

private func labeled<C: View>(_ title: String, @ViewBuilder _ c: () -> C) -> some View {
    HStack(alignment: .top) {
        Text(title).font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 140, alignment: .leading).padding(.top, 6)
        c()
    }
}

/// Settings › Integrations › GitLab: the connection, the webhook to add in GitLab, linkbacks and
/// autolinks.
struct GitLabSettingsSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = CodeHostConnectionsUI.shared
        let key = app.workspace.sortedTeams.first?.key ?? "TNG"
        Group {
            if ui.forbidden {
                SettingsSection(title: "GitLab") {
                    SettingsRow(label: "Not available to guests", detail: "Workspace members see the code host connections.", last: true) { EmptyView() }
                }
            } else if let s = ui.gitlab {
                SettingsSection(title: "GitLab", detail: "Merge requests whose source branch, title or description names an issue (\"Fixes \(key)-12\") link to it and move it with the team's pull request rules. Comments and commit messages are not read for links.") {
                    connection(s)
                    SettingsRow(label: "Webhook URL", detail: "Add it as a group webhook (every project in the group; GitLab Premium or Ultimate) or a project webhook. Keep SSL verification on.") {
                        CopyField(text: s.connection?.webhookUrl ?? s.webhookUrl)
                    }
                    if let secret = s.connection?.webhookSecret {
                        SettingsRow(label: "Secret token", detail: "Paste into the webhook's Secret token field.") { CopyField(text: secret) }
                    }
                    SettingsRow(label: "Triggers", detail: s.triggers.joined(separator: " · "), last: !s.editable) {
                        Text("GitLab \(s.minVersion)+").font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                    if s.editable { GitLabConnectForm(state: s) }
                }
                if s.connection != nil {
                    GitLabLinkbacksSection(state: s)
                    GitLabAutolinksSection(state: s)
                }
            }
        }
        .id("integrations-gitlab")
        // Again once the server connection is ready (at launch it may not be yet).
        .task(id: "\(app.workspace.meId ?? "")|\(app.sync.config?.url.absoluteString ?? "")") { await ui.load(app) }
    }

    @ViewBuilder private func connection(_ s: GitLabState) -> some View {
        if let c = s.connection {
            SettingsRow(label: c.title, detail: c.detail) {
                if s.editable {
                    Button("Disconnect", role: .destructive) { Task { await CodeHostConnectionsUI.shared.disconnectGitLab(app) } }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                }
            }
        } else {
            SettingsRow(label: "Not connected", detail: s.editable ? "Connect gitlab.com or your own GitLab below with an access token." : "An admin connects GitLab.") { EmptyView() }
        }
    }
}

private struct GitLabConnectForm: View {
    @Environment(AppModel.self) private var app
    let state: GitLabState

    var body: some View {
        @Bindable var ui = CodeHostConnectionsUI.shared
        let updating = state.connection != nil
        VStack(alignment: .leading, spacing: 10) {
            Text(updating ? "Update the connection" : "Connect GitLab").font(.inter(13, .medium)).foregroundStyle(Color.cText)
            Picker("", selection: $ui.gitlabDraft.selfHosted) {
                Text("GitLab.com").tag(false)
                Text("Self-hosted").tag(true)
            }
            .pickerStyle(.segmented).labelsHidden().frame(width: 260)
            if ui.gitlabDraft.selfHosted {
                labeled("GitLab address") { inputField("https://gitlab.example.com", text: $ui.gitlabDraft.baseUrl, width: 300) }
            }
            labeled("Access token") { inputField(updating ? "Unchanged" : "glpat-…", text: $ui.gitlabDraft.token, width: 300, secure: true) }
            labeled("Webhook secret") { inputField(updating ? "Unchanged" : "Made for you when empty", text: $ui.gitlabDraft.webhookSecret, width: 300, secure: true) }
            Text("A personal or project access token. The api scope does everything; read_api links and moves issues but posts no linkbacks. Project tokens need the Reporter role. Linkbacks show under the token owner's name, so a dedicated GitLab user works well. Self-hosted GitLab must run 15.6 or later and be reachable from this server.")
                .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            HStack {
                if let s = ui.gitlabStatus { Text(s).font(.inter(12)).foregroundStyle(Color.cText3) }
                Spacer()
                Button(updating ? "Save" : "Connect") { Task { await ui.connectGitLab(app) } }.controlSize(.small)
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 12)
    }
}

private struct GitLabLinkbacksSection: View {
    @Environment(AppModel.self) private var app
    let state: GitLabState

    var body: some View {
        let s = state.settings
        let canWrite = state.connection?.canWrite ?? false
        SettingsSection(title: "GitLab linkbacks", detail: state.editable ? nil : "Set by workspace admins.") {
            SettingsRow(label: "Comment on linked merge requests", detail: canWrite ? "Tangent posts the issue's key, title and description on the merge request, as @\(state.connection?.username ?? "the token owner"). Turn off if merge request notifications get noisy." : "The token is read-only (read_api): connect one with the api scope to post linkbacks.") {
                toggle("Comment on linked merge requests", s.linkbacks, "linkbacks").disabled(!state.editable || !canWrite)
            }
            SettingsRow(label: "Include issues from private teams", detail: "The comment links the issue by its key only: titles and descriptions stay out.", last: true) {
                toggle("Include issues from private teams", s.linkbacksPrivate, "linkbacks_private").disabled(!state.editable || !s.linkbacks || !canWrite)
            }
        }
        .id("integrations-gitlab-linkbacks")
    }

    private func toggle(_ label: String, _ value: Bool, _ key: String) -> some View {
        Toggle(label, isOn: Binding(get: { value }, set: { v in Task { await CodeHostConnectionsUI.shared.setGitLab(app, [key: v]) } }))
            .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
    }
}

private struct GitLabAutolinksSection: View {
    @Environment(AppModel.self) private var app
    let state: GitLabState
    @State private var project = ""

    var body: some View {
        let ui = CodeHostConnectionsUI.shared
        let key = app.workspace.sortedTeams.first?.key ?? "TNG"
        SettingsSection(title: "GitLab autolinks", detail: "GitLab's YouTrack issue tracker integration turns issue keys from any team (\(key)-12) in merge requests, commits and comments into links to Tangent. In GitLab: Project › Settings › Integrations › YouTrack, with these values. GitLab's custom issue tracker drops the team key, so Tangent doesn't use it. A project has one issue tracker at a time.") {
            SettingsRow(label: "Project URL") { CopyField(text: state.autolinks.projectUrl) }
            SettingsRow(label: "Issue URL", detail: "GitLab puts the whole key (\(key)-12) in place of :id.", last: !state.editable) { CopyField(text: state.autolinks.issuesUrl) }
            if state.editable {
                SettingsRow(label: "Set it up for me", detail: ui.autolinkStatus ?? "Turns on a project's YouTrack integration through the token (needs Maintainer access and the api scope).", last: true) {
                    HStack(spacing: 6) {
                        inputField("group/project", text: $project, width: 200)
                        BarButton(title: "Set up") { Task { await ui.setUpAutolinks(app, project: project) } }.fixedSize()
                    }
                }
            }
        }
        .id("integrations-gitlab-autolinks")
    }
}

/// Settings › Integrations › Origin: an admin turns it on with an Origin app; then pull requests
/// link, get linkbacks and follow the teams' rules.
struct OriginSettingsSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = CodeHostConnectionsUI.shared
        let key = app.workspace.sortedTeams.first?.key ?? "TNG"
        Group {
            if let s = ui.origin, !ui.forbidden {
                SettingsSection(title: "Origin", detail: "Origin pull requests whose head branch, title or description names an issue (\"Fixes \(key)-12\") link to it, get a linkback and move it with the team's pull request rules.") {
                    if let c = s.connection {
                        SettingsRow(label: "On", detail: c.detail) {
                            if s.editable {
                                Button("Turn off", role: .destructive) { Task { await ui.disableOrigin(app) } }
                                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                            }
                        }
                    } else {
                        SettingsRow(label: "Off", detail: s.editable ? "Turn it on below with your Origin app." : "An admin turns Origin on.") { EmptyView() }
                    }
                    SettingsRow(label: "Webhook URL", detail: "Set as the Origin app's webhook URL.") { CopyField(text: s.webhookUrl) }
                    SettingsRow(label: "Events", detail: "Subscribe the app to these events.", last: !s.editable) { CopyField(text: s.events.joined(separator: ", ")) }
                    if s.editable { OriginEnableForm(state: s) }
                }
                if s.connection != nil { OriginLinkbacksSection(state: s) }
            }
        }
        .id("integrations-origin")
    }
}

private struct OriginEnableForm: View {
    @Environment(AppModel.self) private var app
    let state: OriginState

    var body: some View {
        @Bindable var ui = CodeHostConnectionsUI.shared
        let updating = state.connection != nil
        VStack(alignment: .leading, spacing: 10) {
            Text(updating ? "Update the app" : "Turn on Origin").font(.inter(13, .medium)).foregroundStyle(Color.cText)
            labeled("App ID") { inputField("app_01…", text: $ui.originDraft.appId, width: 240) }
            labeled("Private signing key") {
                TextEditor(text: $ui.originDraft.privateKey).font(.system(size: 11, design: .monospaced)).scrollContentBackground(.hidden)
                    .padding(4).frame(width: 360, height: 64)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    .overlay(alignment: .topLeading) {
                        if ui.originDraft.privateKey.isEmpty {
                            Text(updating ? "Unchanged" : "-----BEGIN PRIVATE KEY----- (Ed25519)").font(.system(size: 11, design: .monospaced)).foregroundStyle(Color.cText3).padding(9).allowsHitTesting(false)
                        }
                    }
            }
            labeled("API address") { inputField("https://api.cursor.com/v1/origin", text: $ui.originDraft.apiUrl, width: 300) }
            HStack {
                if let s = ui.originStatus { Text(s).font(.inter(12)).foregroundStyle(Color.cText3) }
                Spacer()
                Button(updating ? "Save" : "Turn on") { Task { await ui.enableOrigin(app) } }.controlSize(.small)
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 12)
    }
}

private struct OriginLinkbacksSection: View {
    @Environment(AppModel.self) private var app
    let state: OriginState

    var body: some View {
        let s = state.settings
        SettingsSection(title: "Origin linkbacks", detail: state.editable ? nil : "Set by workspace admins.") {
            SettingsRow(label: "Comment on linked pull requests", detail: "Tangent posts the issue's key, title and description on the pull request, as the app.") {
                toggle("Comment on linked pull requests", s.linkbacks, "linkbacks").disabled(!state.editable)
            }
            SettingsRow(label: "Include issues from private teams", detail: "The comment links the issue by its key only.", last: true) {
                toggle("Include issues from private teams", s.linkbacksPrivate, "linkbacks_private").disabled(!state.editable || !s.linkbacks)
            }
        }
        .id("integrations-origin-linkbacks")
    }

    private func toggle(_ label: String, _ value: Bool, _ key: String) -> some View {
        Toggle(label, isOn: Binding(get: { value }, set: { v in Task { await CodeHostConnectionsUI.shared.setOrigin(app, [key: v]) } }))
            .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
    }
}
