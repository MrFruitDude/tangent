import SwiftUI
import TangentKit

/// "New team → Where should this team live?" (after Doop's): on this server, as a team in this
/// workspace, or on a server of its own, which opens the launch wizard in the browser
/// (server `launch/`, docs/self-hosting.md). The wizard's Ready screen hands back a
/// `tangent://connect?server=…&signin=google` link (`LaunchLink`): the app adds the new server
/// next to the others (`AccountBook`) and signs in through it.
@MainActor @Observable
final class LaunchUI {
    static let shared = LaunchUI()

    /// What the open server says about launching (`/api/auth/methods` → `launch_url`).
    var serverLaunchURL: String?
    /// The connect screen's "New team" choice is open.
    var connectChoiceOpen = false
    /// Settings' New team went on "On this server": the form, not the choice.
    var newTeamHere = false
    /// A Ready screen's link, waiting for "Add and sign in".
    var pendingSignIn: (server: URL, method: LaunchLink.SignInMethod)?
    /// A Google sign-in this app opened for a new server: its token link connects without asking.
    var startedSignIn: (server: URL, at: Date)?

    /// `defaults write <bundle> TangentLaunchHost https://…`
    var override: String? { UserDefaults.standard.string(forKey: "TangentLaunchHost") }

    /// Whether New team asks where the team lives: when the server or this Mac names a launch host.
    var offered: Bool { serverLaunchURL != nil || override != nil }

    var wizardURL: URL { LaunchLink.wizardURL(serverLaunchURL: serverLaunchURL, override: override) }

    func refresh(server: URL?) async {
        guard let server else { serverLaunchURL = nil; return }
        serverLaunchURL = (try? await SecurityAPI.methods(server: server))?.launchUrl
    }
}

extension AppModel {
    /// "On a server of its own": the wizard, in the browser.
    func openLaunchWizard() {
        DevPrefsUI.shared.openExternal(LaunchUI.shared.wizardURL)
    }

    /// A `tangent://connect` link. A token link waits for a confirmation, unless it answers a
    /// sign-in this app just started for that server; a sign-in link (the launch wizard's
    /// Ready screen) asks to add the server.
    func handleConnectLink(_ link: LaunchLink.Connect) {
        let ui = LaunchUI.shared
        switch link {
        case .token(let server, let token):
            if LaunchLink.answers(link, startedFor: ui.startedSignIn?.server, at: ui.startedSignIn?.at) {
                ui.startedSignIn = nil
                if !needsConnection { sync.disconnect() }
                connect(url: server, token: token)
            } else {
                pendingConnection = ServerConfig(url: server, token: token)
            }
        case .signIn(let server, let method):
            ui.pendingSignIn = (server, method)
        }
    }

    /// "Add and sign in": the sign-in screen for the new server, with a way back to this one;
    /// Google opens the server's own sign-in page, which comes back with a token link.
    func confirmLaunchSignIn() {
        let ui = LaunchUI.shared
        guard let pending = ui.pendingSignIn else { return }
        let (server, method) = (pending.server, pending.method)
        ui.pendingSignIn = nil
        if !needsConnection { startAddingAccount() }
        guard needsConnection else { return }  // edits still sending: `accountNotice` says so
        connectForm.reset()
        connectForm.method = .email
        connectForm.server = server.absoluteString
        if let page = LaunchLink.signInPage(server: server, method: method) {
            ui.startedSignIn = (server, Date())
            DevPrefsUI.shared.openExternal(page)
        }
    }
}

/// The choice itself: two rows, the second opening the wizard.
struct NewTeamWhere: View {
    @Environment(AppModel.self) private var app
    /// The server a team made here lives on.
    let thisServer: String
    let onThisServer: () -> Void
    let cancel: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("Where should this team live?").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                Button(action: cancel) { Image(systemName: "xmark").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText3) }
                    .buttonStyle(.plain).keyboardShortcut(.cancelAction)
            }
            VStack(spacing: 8) {
                option(symbol: "rectangle.stack", title: "On this server", detail: thisServer, action: onThisServer)
                option(symbol: "server.rack", title: "On a server of its own", detail: "Its own address, data and sign-in", action: {
                    app.openLaunchWizard()
                    cancel()
                })
            }
            .padding(.top, 16)
        }
        .padding(20).frame(width: 440)
        .background(Color.cPanelRaised)
    }

    private func option(symbol: String, title: String, detail: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Image(systemName: symbol).font(.system(size: 16)).foregroundStyle(Color.cText2).frame(width: 24)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
                    Text(detail).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                }
                Spacer()
                Image(systemName: "chevron.right").font(.system(size: 11, weight: .semibold)).foregroundStyle(Color.cText3)
            }
            .padding(.horizontal, 14).frame(height: 56)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

/// Settings › Teams' New team: the choice first when a launch host is known, then the form.
struct NewTeamFlow: View {
    @Environment(AppModel.self) private var app
    let done: () -> Void
    let open: (SettingsPage) -> Void

    var body: some View {
        let ui = LaunchUI.shared
        Group {
            if ui.offered && !ui.newTeamHere {
                NewTeamWhere(thisServer: app.workspace.info?.name ?? app.sync.config?.url.host() ?? "This workspace", onThisServer: { ui.newTeamHere = true }, cancel: done)
            } else {
                NewTeamSheet(done: done, open: open)
            }
        }
        .onDisappear { ui.newTeamHere = false }
    }
}

/// The connect screen's "New team": the same choice before signing in anywhere.
struct ConnectNewTeam: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = LaunchUI.shared
        Button { ui.connectChoiceOpen = true } label: {
            Text("Starting a new team?").font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
        }
        .buttonStyle(.plain)
        .sheet(isPresented: Binding(get: { ui.connectChoiceOpen }, set: { ui.connectChoiceOpen = $0 })) {
            NewTeamWhere(thisServer: app.connectForm.serverURL?.host() ?? "The server above", onThisServer: { ui.connectChoiceOpen = false }, cancel: { ui.connectChoiceOpen = false })
        }
    }
}
