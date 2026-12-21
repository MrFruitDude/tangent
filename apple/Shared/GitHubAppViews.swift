import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// The workspace's GitHub Apps, organizations and settings as last loaded (`GitHubAppState`),
/// plus the diff a pull request row shows. Settings and automation share it.
@MainActor @Observable
final class GitHubUI {
    static let shared = GitHubUI()
    var state: GitHubAppState?
    var status: String?
    var autolinkStatus: String?
    /// The pull request attachment whose changes are open under its row, and its diff.
    var diffOpen: String?
    var diff: [DiffLine] = []
    var diffStatus: String?
    /// The server keeps GitHub settings from me (a guest): nothing is listed and no error shows.
    var forbidden = false

    func load(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        guard GitHubSettingsAccess.showsRepositories(app.workspace.me) else { state = nil; forbidden = true; return }
        do {
            let value = try await GitHubAppState.fetch(c)
            guard c == app.sync.config else { return }
            state = value
            forbidden = false
        } catch {
            let note = GitHubSettingsAccess.failureNote(error)
            forbidden = note.forbidden
            if note.forbidden { state = nil }
            status = note.message
        }
    }

    @discardableResult
    func saveHost(_ app: AppModel, _ draft: GitHubHostDraft, updating: Bool) async -> Bool {
        guard let c = app.sync.config else { return false }
        if let p = draft.problem(updating: updating) { status = p; return false }
        do {
            _ = try await GitHubAppState.saveHost(c, draft)
            status = "Saved \(draft.kind.title) app"
            await load(app)
            return true
        } catch {
            status = (error as? Membership.Failure)?.message ?? "Couldn't save."
            return false
        }
    }

    func removeHost(_ app: AppModel, _ id: String) async {
        guard let c = app.sync.config else { return }
        do { try await GitHubAppState.removeHost(c, id: id); status = "Removed"; await load(app) } catch { status = (error as? Membership.Failure)?.message ?? "Couldn't remove." }
    }

    @discardableResult
    func setSettings(_ app: AppModel, _ changes: [String: Any]) async -> Bool {
        guard let c = app.sync.config else { return false }
        do {
            let s = try await GitHubAppState.saveSettings(c, body: try GitHubAppState.settingsBody(changes))
            state?.settings = s
            await load(app)
            return true
        } catch {
            status = (error as? Membership.Failure)?.message ?? "Couldn't save."
            return false
        }
    }

    @discardableResult
    func setCodeAccess(_ app: AppModel, repo: String, host: String?, enabled: Bool) async -> Bool {
        guard let c = app.sync.config else { return false }
        do {
            state?.settings = try await GitHubAppState.setCodeAccess(c, repo: repo, host: host, enabled: enabled)
            await load(app)
            return true
        } catch {
            status = (error as? Membership.Failure)?.message ?? "Couldn't change code access."
            return false
        }
    }

    func createAutolinks(_ app: AppModel, repo: String) async {
        guard let c = app.sync.config else { return }
        do {
            let r = try await GitHubAppState.createAutolinks(c, repo: repo)
            autolinkStatus = r.created.isEmpty ? "\(repo) already has every prefix." : "Created \(r.created.joined(separator: ", ")) on \(repo)."
        } catch {
            autolinkStatus = (error as? Membership.Failure)?.message ?? "Couldn't create autolinks."
        }
    }

    /// Open (or close) a pull request's changes under its row.
    func toggleDiff(_ app: AppModel, _ a: Attachment) async {
        if diffOpen == a.id { diffOpen = nil; return }
        diffOpen = a.id
        diff = []
        diffStatus = "Loading changes…"
        guard let c = app.sync.config, let repo = a.prRepo, let n = a.prNumber else { diffStatus = "This pull request has no repository."; return }
        do {
            diff = DiffLine.parse(try await GitHubAppState.diff(c, repo: repo, number: n))
            diffStatus = diff.isEmpty ? "No changes." : nil
        } catch {
            diffStatus = (error as? Membership.Failure)?.message ?? "Couldn't load the changes."
        }
    }

    static func open(_ s: String) {
        guard let url = URL(string: s) else { return }
        #if os(macOS)
        NSWorkspace.shared.open(url)
        #else
        UIApplication.shared.open(url)
        #endif
    }
}

private func field(_ title: String, text: Binding<String>, width: CGFloat = 220, secure: Bool = false) -> some View {
    Group {
        if secure { SecureField(title, text: text) } else { TextField(title, text: text) }
    }
    .textFieldStyle(.plain).font(.inter(13))
    .padding(.horizontal, 9).frame(width: width, height: 28)
    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
}

private struct Copyable: View {
    @Environment(AppModel.self) private var app
    let text: String
    var width: CGFloat = 300
    var body: some View {
        HStack(spacing: 6) {
            Text(text).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).lineLimit(1).truncationMode(.middle).textSelection(.enabled)
            Button { app.copy(text) } label: { Glyph(name: "copy", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain).help("Copy")
        }
        .padding(.horizontal, 9).frame(width: width, height: 28, alignment: .leading)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

/// Settings › Integrations › GitHub: connected hosts and organizations, adding an app for
/// github.com, a ghe.com domain or an Enterprise Server, code access per repository,
/// linkbacks and drafts, and autolinks.
struct GitHubAppSection: View {
    @Environment(AppModel.self) private var app
    let server: String

    var body: some View {
        let ui = GitHubUI.shared
        let ws = app.workspace
        if !GitHubSettingsAccess.showsRepositories(ws.me) || ui.forbidden {
            // Guests: no organizations, repositories or linking settings (the server answers 403).
            SettingsSection(title: "GitHub") {
                SettingsRow(label: "Not available to guests", detail: GitHubSettingsAccess.guestNote, last: true) { EmptyView() }
            }
            .id("integrations-github")
            .task(id: app.workspace.meId) { await ui.load(app) }
        } else {
            members(ui, ws)
        }
    }

    @ViewBuilder private func members(_ ui: GitHubUI, _ ws: Workspace) -> some View {
        let state = ui.state ?? GitHubAppState()
        let editable = state.editable
        let legacy = ws.githubInstallations.values.filter { inst in !state.installations.contains { $0.installationId == inst.installationId } }.sorted { $0.accountLogin < $1.accountLogin }
        SettingsSection(title: "GitHub", detail: "Pull requests whose branch, title or description names an issue (\"\(ws.sortedTeams.first?.key ?? "TNG")-12\") link to it and show their live state. Set what each stage does under each team's settings.") {
            if let identity = AccountUI.shared.identities.first(where: { $0.provider == "github" }) {
                SettingsRow(label: "GitHub account", detail: "@" + identity.login) {
                    BarButton(title: "Disconnect") { Task { await AccountUI.shared.unlink(app, identity.id) } }
                }
            } else {
                GitHubConnectButton()
            }
            if editable && state.hosts.contains(where: { $0.kind == .github }) {
                SettingsRow(label: "Repository access", detail: "Refresh after installing the app or changing its repository access.") {
                    BarButton(title: "Refresh") {
                        Task {
                            guard let c = app.sync.config else { return }
                            do {
                                try await GitHubAppState.refreshInstallations(c)
                                await ui.load(app)
                                ui.status = "Repository access updated."
                            } catch { ui.status = (error as? Membership.Failure)?.message ?? "Couldn’t refresh GitHub." }
                        }
                    }
                }
            }
            ForEach(state.hosts) { h in
                HostRow(host: h, editable: editable)
                ForEach(state.organizations(on: h)) { org in OrgRow(org: org, editable: editable) }
            }
            ForEach(state.installations.filter { o in !state.hosts.contains { $0.domain.caseInsensitiveCompare(o.host) == .orderedSame } }) { org in OrgRow(org: org, editable: editable) }
            ForEach(legacy) { inst in
                SettingsRow(label: inst.accountLogin, detail: inst.suspended ? "Suspended on GitHub" : inst.repositorySelection == "all" ? "All repositories" : "\(inst.repositories.count) selected") {
                    Text(inst.accountType).font(.inter(12)).foregroundStyle(Color.cText3)
                }
            }
            if editable {
                DisclosureGroup("Manual setup") {
                    SettingsRow(label: "Webhook URL", detail: "For servers reachable from GitHub.") {
                        Copyable(text: "\(server)/api/github/webhook")
                    }
                    AddHostForm()
                }.padding(.horizontal, 14).padding(.vertical, 9)
                if let status = ui.status { Text(status).font(.inter(12)).foregroundStyle(Color.cText2).padding(10) }
            }
        }
        .id("integrations-github")
        .task(id: app.workspace.meId) { await ui.load(app); await AccountUI.shared.refresh(app) }
        BranchFormatSection()  // GIT-08 (BranchFormatSettings.swift)

        if !state.installations.isEmpty {
            CodeAccessSection(state: state)
            LinkbackSection(state: state)
            AutolinkSection(state: state)
            GitHubIssuesSection()  // GIT-35 to GIT-37 (GitHubIssueSyncViews.swift)
            PullRequestReviewSettingsSection()  // REV-15, REV-27 (AgentReviewViews.swift)
        }
    }
}

private struct HostRow: View {
    @Environment(AppModel.self) private var app
    let host: GitHubHost
    let editable: Bool

    var body: some View {
        let health = host.status == "error" ? "Failing: \(host.lastError ?? "error")" : host.kind.summary
        SettingsRow(label: "\(host.kind.title)\(host.kind == .github ? "" : " · \(host.domain)")", detail: "App \(host.appId)\(host.oauth ? " · connects members' accounts" : "") · \(health)") {
            HStack(spacing: 8) {
                if let url = host.addOrgUrl, !host.isServer || editable {
                    BarButton(title: "Add organization", glyph: "plus") { GitHubUI.open(url) }.fixedSize()
                        .help("Install the app on another organization")
                }
                if editable {
                    Button("Remove", role: .destructive) { Task { await GitHubUI.shared.removeHost(app, host.id) } }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                }
            }
        }
    }
}

private struct OrgRow: View {
    @Environment(AppModel.self) private var app
    let org: GitHubOrg
    let editable: Bool

    var body: some View {
        SettingsRow(label: "    \(org.accountLogin)", detail: "    \(org.detail)") {
            HStack(spacing: 8) {
                if editable && !org.enterpriseServer && !org.commitLinking && !org.suspended {
                    Button("Use for commits") { Task { await GitHubUI.shared.setSettings(app, ["commit_installation": org.installationId]) } }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        .help("Commit linking follows one organization")
                }
                Text(org.accountType ?? "Organization").font(.inter(12)).foregroundStyle(Color.cText3)
            }
        }
    }
}

/// "Add a GitHub App": one form for github.com, a ghe.com domain or an Enterprise Server.
private struct AddHostForm: View {
    @Environment(AppModel.self) private var app
    @State private var draft = GitHubHostDraft()
    @State private var open = false

    var body: some View {
        let ui = GitHubUI.shared
        let updating = ui.state?.hosts.contains { $0.domain == draft.normalizedDomain } ?? false
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(open && updating ? "Update the \(draft.kind.title) app" : "Add a GitHub App").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Spacer()
                if !open { BarButton(title: "Add app", glyph: "plus") { open = true }.fixedSize() }
            }
            if open {
                Picker("", selection: $draft.kind) {
                    ForEach(GitHubHost.Kind.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .pickerStyle(.segmented).labelsHidden().frame(width: 520)
                Text(draft.kind.summary).font(.inter(12)).foregroundStyle(Color.cText3)
                if draft.kind != .github {
                    labeled(draft.kind == .gheCloud ? "Domain" : "Host name") { field(draft.kind == .gheCloud ? "acme.ghe.com" : "github.example.com", text: $draft.domain) }
                }
                labeled("App ID") { field("123456", text: $draft.appId, width: 120) }
                labeled("App slug") { field("tangent-for-acme", text: $draft.appSlug) }
                labeled("Private key") {
                    TextEditor(text: $draft.privateKey).font(.system(size: 11, design: .monospaced)).scrollContentBackground(.hidden)
                        .padding(4).frame(width: 360, height: 70)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                }
                labeled("Webhook secret") { field(updating ? "Unchanged" : "Secret", text: $draft.webhookSecret, secure: true) }
                if draft.kind == .github {
                    labeled("OAuth client ID") { field("Iv1.…", text: $draft.clientId) }
                    labeled("OAuth client secret") { field(updating ? "Unchanged" : "For connecting members' accounts", text: $draft.clientSecret, secure: true) }
                }
                if draft.kind == .ghes {
                    labeled("API address") { field("https://\(draft.normalizedDomain.isEmpty ? "host" : draft.normalizedDomain)/api/v3", text: $draft.apiUrl, width: 300) }
                }
                if draft.kind == .gheCloud {
                    Text("If your organization uses an IP allow list, turn on \"Enable IP allow list configuration for installed GitHub Apps\" in its security settings, or allow this server's outgoing address. Repeat this setup for each ghe.com organization.")
                        .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                }
                HStack {
                    if let s = ui.status { Text(s).font(.inter(12)).foregroundStyle(Color.cText3) }
                    Spacer()
                    Button("Cancel") { open = false; draft = GitHubHostDraft() }.controlSize(.small)
                    Button("Save") {
                        Task {
                            if await ui.saveHost(app, draft, updating: updating) { open = false; draft = GitHubHostDraft() }
                        }
                    }
                    .controlSize(.small)
                }
            } else if let s = ui.status {
                Text(s).font(.inter(12)).foregroundStyle(Color.cText3)
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 12)
        .onChange(of: GitHubAppAutomation.shared.formRequest) { _, req in
            // Automation fills the form like a person (a draft), or closes it after its own save (nil).
            guard let req else { open = false; draft = GitHubHostDraft(); return }
            draft = req
            open = true
        }
    }

    private func labeled<C: View>(_ title: String, @ViewBuilder _ c: () -> C) -> some View {
        HStack(alignment: .top) {
            Text(title).font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 140, alignment: .leading).padding(.top, 6)
            c()
        }
    }
}

/// Lets automation fill the form the way a person would.
@MainActor @Observable
final class GitHubAppAutomation {
    static let shared = GitHubAppAutomation()
    var formRequest: GitHubHostDraft?
}

private struct CodeAccessSection: View {
    @Environment(AppModel.self) private var app
    let state: GitHubAppState

    var body: some View {
        // Each repository with the host of the installation that lists it: the same owner/name
        // on two hosts is two rows.
        let repos = state.installations.filter { !$0.enterpriseServer }.flatMap { o in o.repositories.map { (host: o.host, repo: $0) } }
        SettingsSection(title: "Repository code access", detail: "Linking pull requests needs no access to code. Turn it on for a repository to read its pull requests' changes and files in Tangent. The app needs read access to contents and pull requests.") {
            if repos.isEmpty {
                SettingsRow(label: "No repositories", detail: "Choose repositories when installing the app on GitHub.", last: true) { EmptyView() }
            }
            ForEach(Array(repos.enumerated()), id: \.offset) { i, item in
                let r = item.repo
                let onGitHub = item.host.lowercased() == "github.com"
                SettingsRow(label: r.fullName, detail: [onGitHub ? nil : item.host, r.isPrivate ? "Private" : "Public"].compactMap { $0 }.joined(separator: " · "), last: i == repos.count - 1) {
                    Toggle(r.fullName, isOn: Binding(get: { state.codeAccess(r.fullName, host: item.host) }, set: { v in Task { await GitHubUI.shared.setCodeAccess(app, repo: r.fullName, host: item.host, enabled: v) } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!state.editable)
                }
            }
        }
        .id("integrations-github-code")
    }
}

private struct LinkbackSection: View {
    @Environment(AppModel.self) private var app
    let state: GitHubAppState

    var body: some View {
        let s = state.settings
        let keys = app.workspace.sortedTeams.first?.key ?? "TNG"
        SettingsSection(title: "Linkbacks and new issues", detail: state.editable ? nil : "Set by workspace admins.") {
            SettingsRow(label: "Comment on linked pull requests and commits", detail: "Tangent posts the issue's key, title and description on GitHub when a pull request or commit links it.") {
                toggle("Comment on linked pull requests and commits", s.linkbacks, "linkbacks")
            }
            SettingsRow(label: "Include issues from private teams", detail: "The comment links the issue by its key only: titles and descriptions stay out.") {
                toggle("Include issues from private teams", s.linkbacksPrivate, "linkbacks_private").disabled(!s.linkbacks || !state.editable)
            }
            SettingsRow(label: "Draft issues with AI", detail: "\(keys)-NEW in a pull request's description files a started issue for its author. With this on, the workspace's AI model writes its title, description, labels, project and milestone from the pull request. Needs a provider in Settings › AI.", last: true) {
                toggle("Draft issues with AI", s.aiDrafts, "ai_drafts")
            }
        }
        .id("integrations-github-linkbacks")
    }

    private func toggle(_ label: String, _ value: Bool, _ key: String) -> some View {
        Toggle(label, isOn: Binding(get: { value }, set: { v in Task { await GitHubUI.shared.setSettings(app, [key: v]) } }))
            .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!state.editable)
    }
}

private struct AutolinkSection: View {
    @Environment(AppModel.self) private var app
    let state: GitHubAppState
    @State private var repo: String?

    var body: some View {
        let ui = GitHubUI.shared
        let repos = state.autolinkRepositories
        SettingsSection(title: "Autolinks", detail: "Add an autolink reference for each team prefix in a repository's settings (Autolink references), so issue keys in pull requests and commits link to Tangent.") {
            ForEach(state.autolinks) { rule in
                SettingsRow(label: rule.keyPrefix, detail: "Reference prefix") { Copyable(text: rule.urlTemplate, width: 330) }
            }
            if state.editable {
                SettingsRow(label: "Create them for me", detail: ui.autolinkStatus ?? "Adds the prefixes a repository is missing, through the app.", last: true) {
                    HStack(spacing: 6) {
                        Picker("", selection: Binding(get: { repo ?? repos.first ?? "" }, set: { repo = $0 })) {
                            ForEach(repos, id: \.self) { Text($0).tag($0) }
                        }
                        .labelsHidden().frame(width: 200)
                        BarButton(title: "Create") { if let r = repo ?? repos.first { Task { await ui.createAutolinks(app, repo: r) } } }.fixedSize()
                    }
                }
            }
        }
        .id("integrations-github-autolinks")
    }
}

/// A pull request's changes under its row, for repositories with code access.
struct PRDiffPanel: View {
    var body: some View {
        let ui = GitHubUI.shared
        VStack(alignment: .leading, spacing: 0) {
            if let s = ui.diffStatus {
                Text(s).font(.inter(12)).foregroundStyle(Color.cText3).padding(10)
            }
            ForEach(ui.diff) { line in
                Text(line.text.isEmpty ? " " : line.text)
                    .font(line.kind == .file ? .inter(12, .semibold) : .system(size: 11.5, design: .monospaced))
                    .foregroundStyle(color(line.kind))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 10).padding(.vertical, line.kind == .file ? 6 : 0.5)
                    .background(background(line.kind))
            }
        }
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
        .clipShape(RoundedRectangle(cornerRadius: 8))
    }

    private func color(_ k: DiffLine.Kind) -> Color {
        switch k {
        case .file: Color.cText
        case .hunk: Color.cText3
        default: Color.cText2
        }
    }

    private func background(_ k: DiffLine.Kind) -> Color {
        switch k {
        case .added: Color(hexString: "#3FA66B").opacity(0.14)
        case .removed: Color(hexString: "#E5484D").opacity(0.13)
        case .file: Color.cPanelRaised
        default: Color.clear
        }
    }
}
