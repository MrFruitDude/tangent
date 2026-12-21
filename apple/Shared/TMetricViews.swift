import SwiftUI
import TangentKit

/// One connection per Tangent server and member. Never send the personal token to Tangent.
@MainActor @Observable
final class TMetricModel {
    private let vault: any TokenVault = AppModel.automated ? MemoryVault() : KeychainVault(service: "org.tangent.tmetric")
    private var client: TMetric?
    private var owner: String?
    private var profile: TMetric.Profile?
    private var running: TMetric.Entry?
    private(set) var busy = false
    private(set) var error: String?
    private(set) var saved = false
    var accountName: String? { profile?.name }
    var connected: Bool { profile != nil }

    func key(_ app: AppModel) -> String? {
        guard let url = app.sync.serverURL, let user = app.workspace.me, !user.isGuest else { return nil }
        return url.absoluteString + "|" + user.id
    }

    func reset() {
        owner = nil
        client = nil
        profile = nil
        running = nil
        saved = false
        busy = false
        error = nil
    }

    func restore(_ app: AppModel) async {
        let id = key(app)
        guard owner != id else { return }
        reset()
        guard let id else { return }
        owner = id
        guard let token = vault.token(for: id) else { return }
        saved = true
        await connect(app, token: token, restoring: true)
    }

    func connect(_ app: AppModel, token: String, restoring: Bool = false) async {
        guard let id = key(app), !busy else { return }
        let value = token.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !value.isEmpty else { return }
        owner = id
        busy = true
        error = nil
        defer { if owner == id { busy = false } }
        let api: TMetric
        #if DEBUG
        if AppModel.automated {
            guard value == "local-timer-test" else { error = "Use the local timer fixture."; return }
            api = TMetric(fixturePort: 8532)
        } else {
            api = TMetric(token: value)
        }
        #else
        api = TMetric(token: value)
        #endif
        do {
            let user = try await api.profile()
            let current = try await api.running(account: user.activeAccountId)
            guard owner == id, key(app) == id else { return }
            if !restoring { try vault.setToken(value, for: id) }
            saved = true
            client = api
            profile = user
            running = current
            app.integrationDirectory.directory?.showTMetric(connected: true)
        } catch {
            guard owner == id else { return }
            if case TMetric.Failure.unavailable = error {
                self.error = "Couldn’t reach TMetric. Check the connection and try again."
            } else {
                self.error = error.localizedDescription
            }
        }
    }

    func disconnect(_ app: AppModel) {
        guard !busy, let id = key(app), owner == id else { return }
        vault.removeToken(for: id)
        reset()
        app.integrationDirectory.directory?.showTMetric(connected: false)
    }

    func link(_ app: AppModel, _ issue: Issue) -> String? {
        guard issue.number != nil, app.workspace.teams[issue.teamId] != nil,
              let url = app.sync.serverURL, url.user == nil, url.password == nil,
              url.query == nil, url.fragment == nil else { return nil }
        return url.appendingPathComponent("issue").appendingPathComponent(app.workspace.identifier(issue)).absoluteString
    }

    enum Action: String {
        case start = "Start timer", stop = "Stop timer", refresh = "Refresh timer"
    }

    func action(_ app: AppModel, link: String) -> Action? {
        guard saved, let owner, key(app) == owner else { return nil }
        if error != nil || !connected { return .refresh }
        guard let running else { return .start }
        return running.link == link ? .stop : .refresh
    }

    func perform(_ action: Action, issue: Issue, app: AppModel) async {
        guard !busy, let id = owner, let url = link(app, issue), self.action(app, link: url) == action else { return }
        if action == .refresh, let token = vault.token(for: id) {
            await connect(app, token: token, restoring: true)
            return
        }
        guard action != .refresh, let profile, let client else { return }
        busy = true
        defer { if owner == id { busy = false } }
        do {
            let updated = try await client.change(account: profile.activeAccountId, identifier: app.workspace.identifier(issue),
                                                  title: issue.title, link: url, stopping: running?.id)
            if owner == id { running = updated }
        } catch {
            if owner == id { self.error = (error as? TMetric.Failure)?.errorDescription ?? "Check TMetric before trying again." }
        }
    }
}

struct TMetricSettings: View {
    @Environment(AppModel.self) private var app
    @State private var token = ""

    var body: some View {
        let timer = app.tmetric
        SettingsSection(title: "TMetric", detail: "Show a timer on issues. Starting it sends the issue title, ID and link to your active TMetric workspace. Your token stays in this device’s Keychain.") {
            if timer.saved {
                SettingsRow(label: timer.accountName ?? "TMetric", detail: "Disconnecting leaves a running timer in TMetric.", last: true) {
                    BarButton(title: "Disconnect") { timer.disconnect(app) }.disabled(timer.busy)
                }
            } else {
                SettingsRow(label: "Personal access token", last: true) {
                    HStack {
                        SecureField("Token", text: $token).textFieldStyle(.roundedBorder).frame(maxWidth: 210)
                        BarButton(title: timer.busy ? "Connecting…" : "Connect", prominent: true) {
                            Task {
                                await timer.connect(app, token: token)
                                if timer.connected { token = "" }
                            }
                        }.disabled(timer.busy || token.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                }
            }
            if let error = timer.error {
                Text(error).font(.inter(12)).foregroundStyle(.red)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(12)
            }
        }
        .task(id: timer.key(app)) { token = ""; await timer.restore(app) }
        .id("integrations-tmetric")
    }
}

struct IssueTimer: View {
    @Environment(AppModel.self) private var app
    let issue: Issue

    var body: some View {
        let timer = app.tmetric
        VStack(alignment: .leading, spacing: 5) {
            if let url = timer.link(app, issue), let action = timer.action(app, link: url) {
                Button {
                    Task { await timer.perform(action, issue: issue, app: app) }
                } label: {
                    HStack(spacing: 8) {
                        Image(systemName: action == .stop ? "stop.circle.fill" : action == .start ? "play.circle" : "arrow.clockwise")
                            .foregroundStyle(action == .stop ? Color.cAccent : Color.cText2)
                        Text(action.rawValue).font(.inter(12.5, .medium))
                        Spacer()
                        if timer.busy { ProgressView().controlSize(.small) }
                        Text("TMetric").font(.inter(11.5)).foregroundStyle(Color.cText3)
                    }.contentShape(Rectangle())
                }
                .buttonStyle(.plain).disabled(timer.busy)
                .pointTarget("issue-action|TMetric|timer")
                if action == .refresh {
                    Text(timer.error ?? "Another timer is running in TMetric.")
                        .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                }
                Divider().overlay(Color.cBorder)
            }
        }
        .task(id: timer.key(app)) { await timer.restore(app) }
    }
}
