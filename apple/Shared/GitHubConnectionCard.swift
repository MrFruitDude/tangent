import SwiftUI
import TangentKit

/// My GitHub connection, as the card, Reviews and the settings pages share it.
@MainActor @Observable
final class GitHubConnection {
    static let shared = GitHubConnection()

    /// Accounts the GitHub CLI holds on this Mac, the active one first. Nil until looked up.
    private(set) var accounts: [GitHubCLIAccount]?
    /// The login (or "token") being connected.
    private(set) var connecting: String?
    /// The browser sign-in is open; the card waits for it.
    private(set) var inBrowser = false
    private(set) var problem: String?
    /// A token being pasted. It leaves this field for the server and is cleared.
    var pasted = ""
    var moreOpen = false
    /// Sign-ins renewed on their own once, so a refused one doesn't loop.
    @ObservationIgnored private var healed: Set<String> = []
    @ObservationIgnored private var server: URL?

    func state(_ app: AppModel) -> GitHubConnectionState {
        let ui = AccountUI.shared
        // Nothing asked yet: resting text. An older server names no providers at all.
        let known = ui.providers.isEmpty && ui.identities.isEmpty ? nil : AccountAPI.Identities(identities: ui.identities, providers: ui.providers)
        return GitHubConnectionState(identities: known, admin: app.workspace.me?.isAdmin == true)
    }

    /// What my server and this Mac know now. Cheap: the card calls it whenever it shows.
    func refresh(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        // Another workspace: what went wrong in the last one isn't about this one.
        if server != c.url { (server, problem, inBrowser, pasted, moreOpen, healed) = (c.url, nil, false, "", false, []) }
        #if os(macOS)
        async let found = GitHubCLI.accounts()
        #endif
        if let list = try? await AccountAPI.identities(c), c == app.sync.config, !Task.isCancelled {
            AccountUI.shared.providers = list.providers ?? []
            AccountUI.shared.identities = list.identities
            if inBrowser, case .connected = state(app).phase { inBrowser = false; await ReviewsRefresh.run(app) }
        }
        #if os(macOS)
        accounts = await found
        await heal(app)
        #endif
    }

    #if os(macOS)
    /// GitHub refused the saved sign-in, but this Mac has a newer one for the same account (after
    /// `gh auth login`): hand that over without asking again. Once per account and launch.
    private func heal(_ app: AppModel) async {
        guard case .reconnect(let login) = state(app).phase, AccountUI.shared.identities.first(where: { $0.provider == "github" })?.via == "gh",
              let account = accounts?.first(where: { $0.login.caseInsensitiveCompare(login) == .orderedSame }), healed.insert(login).inserted else { return }
        await connect(app, account)
        // It didn't help: the card already says to reconnect.
        if case .reconnect = state(app).phase { problem = nil }
    }

    func connect(_ app: AppModel, _ account: GitHubCLIAccount) async {
        guard connecting == nil else { return }
        connecting = account.login
        problem = nil
        guard let token = await GitHubCLI.token(for: account) else {
            connecting = nil
            problem = "This Mac no longer has a sign-in for @\(account.login). Run “gh auth login” in Terminal, then try again."
            return
        }
        await send(app, token, cli: true)
    }
    #endif

    func connectPasted(_ app: AppModel) async {
        let token = pasted.trimmingCharacters(in: .whitespacesAndNewlines)
        guard connecting == nil, !token.isEmpty else { return }
        connecting = "token"
        problem = nil
        await send(app, token, cli: false)
        if problem == nil { pasted = ""; moreOpen = false }
    }

    private func send(_ app: AppModel, _ token: String, cli: Bool) async {
        defer { connecting = nil }
        guard let c = app.sync.config else { return }
        do {
            let done = try await AccountAPI.connectGitHub(c, token: token, cli: cli)
            guard c == app.sync.config else { return }
            AccountUI.shared.identities = done.identities
            connecting = nil
            await ReviewsRefresh.run(app)
        } catch { problem = Self.text(error) }
    }

    /// The browser way: sign in through the workspace's GitHub App, which an admin sets up on the
    /// way when there is none.
    func connectInBrowser(_ app: AppModel) async {
        guard let c = app.sync.config, connecting == nil else { return }
        connecting = "browser"
        problem = nil
        defer { connecting = nil }
        do {
            let ready = AccountUI.shared.providers.first { $0.provider == "github" }?.available == true
            let url = try await AccountAPI.connectGitHub(c, setup: !ready)
            guard c == app.sync.config else { return }
            GitHubUI.open(url.absoluteString)
            inBrowser = true
        } catch { problem = Self.text(error) }
    }

    func disconnect(_ app: AppModel) async {
        guard let me = AccountUI.shared.identities.first(where: { $0.provider == "github" }) else { return }
        problem = nil
        healed = []
        await AccountUI.shared.unlink(app, me.id)
        if AccountUI.shared.identities.contains(where: { $0.id == me.id }) { problem = AccountUI.shared.identitiesStatus }
        await ReviewsRefresh.run(app)
    }

    private static func text(_ error: Error) -> String {
        (error as? Membership.Failure)?.message ?? "Your Tangent server didn’t answer. Check your connection, then try again."
    }
}

/// Connecting changes what Reviews shows; on the Mac its page takes the new state at once.
@MainActor
enum ReviewsRefresh {
    static func run(_ app: AppModel) async {
        #if os(macOS)
        await ReviewsUI.shared.read(app)
        #else
        if let c = app.sync.config { _ = try? await ReviewsAPI.refresh(c, mine: true) }
        #endif
        // A pull request that couldn't open without it opens now.
        if PRDetailUI.shared.ref != nil, PRDetailUI.shared.detail == nil { await PRDetailUI.shared.reload(app) }
    }
}

/// Everything about my GitHub connection in one card: connect with this Mac's sign-in, reconnect,
/// see who is connected, disconnect. Self-contained: give it a width and it does the rest.
struct GitHubConnectionCard: View {
    /// The button below the text instead of beside it, for narrow places.
    var stacked = false

    var body: some View {
        GitHubConnectionRows(stacked: stacked)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

/// The card's rows without its frame, for a settings section that draws its own.
struct GitHubConnectionRows: View {
    @Environment(AppModel.self) private var app
    @Environment(\.scenePhase) private var phase
    var stacked = false

    var body: some View {
        let hub = GitHubConnection.shared
        let state = hub.state(app)
        VStack(alignment: .leading, spacing: 0) {
            switch state.phase {
            case .unknown:
                row("GitHub", "Your pull requests and reviews in Tangent.") { EmptyView() }
            case .serverTooOld:
                row("GitHub", GitHubConnectionState.serverTooOldText) { EmptyView() }
            case .notConnected:
                offer(hub, state, title: "GitHub", verb: "Connect", only: nil)
            case .reconnect(let login):
                offer(hub, state, title: "Reconnect @\(login)", verb: "Reconnect", only: login)
            case .connected(let login):
                row("Connected as @\(login)", "Tangent shows the pull requests this account can see and acts as you.") {
                    BarButton(title: "Disconnect") { Task { await hub.disconnect(app) } }.pointTarget("github|disconnect")
                }
            }
            if let p = hub.problem {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Glyph(name: "circle-alert", size: 13).foregroundStyle(Color(hexString: "#E5484D")).alignmentGuide(.firstTextBaseline) { $0[.bottom] - 2 }
                    Text(p).font(.inter(12.5)).foregroundStyle(Color.cText).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                }
                .padding(.horizontal, SettingsMetrics.rowHorizontalPadding).padding(.bottom, 12)
                .accessibilityIdentifier("github-problem")
            }
        }
        .task(id: app.accounts.activeId) { await hub.refresh(app) }
        .onChange(of: phase) { if phase == .active { Task { await hub.refresh(app) } } }
        .task(id: hub.inBrowser) {
            // Until the browser is done, or ten minutes: then its page has expired too.
            for _ in 0..<150 where hub.inBrowser {
                do { try await Task.sleep(for: .seconds(4)) } catch { return }
                await hub.refresh(app)
            }
        }
    }

    /// Connecting: this Mac's accounts first, one button each, then the other ways.
    @ViewBuilder private func offer(_ hub: GitHubConnection, _ state: GitHubConnectionState, title: String, verb: String, only: String?) -> some View {
        let found = state.takesToken ? (hub.accounts ?? []) : []
        // Reconnecting wants the same account when this Mac has it.
        let same = found.filter { a in only.map { $0.caseInsensitiveCompare(a.login) == .orderedSame } ?? true }
        let accounts = same.isEmpty ? found : same
        let lead = only == nil ? "Your reviews and pull requests, from every repository you can see." : "GitHub needs you to sign in again."
        #if os(macOS)
        if let first = accounts.first {
            row(title, "\(lead) Uses the GitHub sign-in on this Mac. Your server keeps it encrypted.") {
                button(hub.connecting == first.login ? "Connecting…" : "\(verb) as @\(first.login)", prominent: true) { await hub.connect(app, first) }
            }
            ForEach(accounts.dropFirst()) { a in
                SettingsDivider()
                row("@\(a.login)", "Also signed in on this Mac.") {
                    button(hub.connecting == a.login ? "Connecting…" : verb) { await hub.connect(app, a) }
                }
            }
            others(hub, state, alone: false)
        } else {
            row(title, hub.accounts == nil ? lead : "\(lead) Sign in with a token, or run “gh auth login” in Terminal and come back.") { EmptyView() }
            if hub.accounts != nil { others(hub, state, alone: true) }
        }
        #else
        row(title, lead) { EmptyView() }
        others(hub, state, alone: true)
        #endif
    }

    /// A pasted token or the browser. `alone`: nothing comes before them, so they are open.
    @ViewBuilder private func others(_ hub: GitHubConnection, _ state: GitHubConnectionState, alone: Bool) -> some View {
        @Bindable var hub = hub
        if !alone {
            Button { hub.moreOpen.toggle() } label: {
                HStack(spacing: 4) {
                    Text("Connect another way").font(.inter(12.5))
                    Glyph(name: hub.moreOpen ? "chevron-down" : "chevron-right", size: 12)
                }
                .foregroundStyle(Color.cText2).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .padding(.horizontal, SettingsMetrics.rowHorizontalPadding).padding(.bottom, 12)
            .pointTarget("github|more")
        }
        if alone || hub.moreOpen {
            if state.takesToken {
                SettingsDivider()
                VStack(alignment: .leading, spacing: 8) {
                    Text("GitHub token").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    HStack(spacing: 8) {
                        SecureField("Paste a token", text: $hub.pasted)
                            .textFieldStyle(.plain).font(.inter(13)).padding(.horizontal, 9).frame(height: 28).frame(maxWidth: 320)
                            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                            .onSubmit { Task { await hub.connectPasted(app) } }
                        button(hub.connecting == "token" ? "Connecting…" : "Connect", prominent: alone) { await hub.connectPasted(app) }
                            .disabled(hub.pasted.trimmingCharacters(in: .whitespaces).isEmpty)
                    }
                    Button { GitHubUI.open("https://github.com/settings/tokens/new?scopes=repo,read:org&description=Tangent") } label: {
                        Text("Create a token on GitHub").font(.inter(12.5)).foregroundStyle(Color.cAccent)
                    }
                    .buttonStyle(.plain)
                }
                .padding(.horizontal, SettingsMetrics.rowHorizontalPadding).padding(.vertical, 12)
            }
            if state.browser {
                SettingsDivider()
                row("In the browser", hub.inBrowser ? "Finish on GitHub, then come back here." : "Through a GitHub App of your workspace.") {
                    button(hub.inBrowser ? "Open again" : "Continue in browser") { await hub.connectInBrowser(app) }
                }
            }
        }
    }

    private func button(_ title: String, prominent: Bool = false, _ action: @escaping () async -> Void) -> some View {
        BarButton(title: title, prominent: prominent) { Task { await action() } }
            .fixedSize().disabled(GitHubConnection.shared.connecting != nil)
            .pointTarget("github|\(title)")
    }

    @ViewBuilder private func row<C: View>(_ title: String, _ detail: String, @ViewBuilder _ control: () -> C) -> some View {
        let text = VStack(alignment: .leading, spacing: 2) {
            Text(title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
            Text(detail).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
        }
        Group {
            if stacked {
                VStack(alignment: .leading, spacing: 12) { text; control() }
            } else {
                HStack(spacing: 16) { text; Spacer(minLength: 12); control() }
            }
        }
        .padding(.horizontal, SettingsMetrics.rowHorizontalPadding).padding(.vertical, 12)
        .frame(maxWidth: .infinity, minHeight: SettingsMetrics.rowMinHeight, alignment: .leading)
    }
}
