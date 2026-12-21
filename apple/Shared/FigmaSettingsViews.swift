import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// The Figma connection as last loaded, and the token draft. Settings and automation share it
/// (`server/src/figma.rs`).
@MainActor @Observable
final class FigmaUI {
    static let shared = FigmaUI()
    var state: FigmaState?
    var status: String?
    var token = ""
    var busy = false
    /// The server keeps these settings from guests.
    var forbidden = false
    /// Figma's sign-in page last opened (for automation; the browser opens it).
    var signInURL: URL?

    func load(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        do {
            state = try await FigmaState.fetch(c)
            forbidden = false
        } catch {
            let f = error as? Membership.Failure
            forbidden = f?.status == 403
            if !forbidden { status = f?.message ?? "Couldn't load Figma." }
        }
    }

    @discardableResult
    func connectToken(_ app: AppModel) async -> Bool {
        guard let c = app.sync.config else { return false }
        if let p = FigmaState.tokenProblem(token) { status = p; return false }
        busy = true
        defer { busy = false }
        status = "Checking the token with Figma…"
        do {
            state = try await FigmaState.connect(c, token: token)
            token = ""
            status = "Connected as \(state?.connection?.account ?? "your Figma account")"
            return true
        } catch {
            status = (error as? Membership.Failure)?.message ?? "Couldn't connect."
            return false
        }
    }

    /// Open Figma's sign-in page in the browser; the server finishes the connection.
    func signIn(_ app: AppModel, open: Bool = true) async {
        guard let c = app.sync.config else { return }
        busy = true
        defer { busy = false }
        do {
            let url = try await FigmaState.signInURL(c)
            signInURL = url
            status = "Finish signing in to Figma in your browser, then come back."
            #if os(macOS)
            if open && !AppModel.automated { NSWorkspace.shared.open(url) }
            #else
            if open { await UIApplication.shared.open(url) }
            #endif
        } catch {
            status = (error as? Membership.Failure)?.message ?? "Couldn't open Figma."
        }
    }

    func disconnect(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        do {
            state = try await FigmaState.disconnect(c)
            status = "Disconnected"
        } catch {
            status = (error as? Membership.Failure)?.message ?? "Couldn't disconnect."
        }
    }
}

/// Settings › Integrations › Figma: connect a Figma account (sign in with Figma, or a personal
/// access token when the server has no Figma app); previews of Figma links use its access.
struct FigmaSettingsSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var ui = FigmaUI.shared
        Group {
            if ui.forbidden {
                SettingsSection(title: "Figma") {
                    SettingsRow(label: "Not available to guests", detail: "Workspace members see the Figma connection.", last: true) { EmptyView() }
                }
            } else if let s = ui.state {
                SettingsSection(title: "Figma", detail: "A Figma link on a line of its own in an issue, comment, document or update shows a snapshot of the frame or file. Tangent's server takes the snapshot with the connected account's access, so share files with that account. Snapshots stay as they were until someone refreshes them.") {
                    if let c = s.connection {
                        SettingsRow(label: c.title, detail: c.detail, last: !s.editable) {
                            if s.editable {
                                Button("Disconnect", role: .destructive) { Task { await ui.disconnect(app) } }
                                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                            }
                        }
                    } else {
                        SettingsRow(label: "Not connected", detail: s.editable ? nil : "A member who manages integrations connects Figma.", last: !s.editable) { EmptyView() }
                    }
                    if s.editable { form(s) }
                }
            }
        }
        .id("integrations-figma")
        .task(id: "\(app.workspace.meId ?? "")|\(app.sync.config?.url.absoluteString ?? "")") { await ui.load(app) }
    }

    @ViewBuilder private func form(_ s: FigmaState) -> some View {
        @Bindable var ui = FigmaUI.shared
        if s.oauthAvailable {
            SettingsRow(label: s.connection == nil ? "Connect Figma" : "Connect another account", detail: ui.status ?? "Opens Figma in your browser to allow read access to files.", last: true) {
                BarButton(title: ui.busy ? "Opening Figma…" : "Connect Figma", prominent: s.connection == nil) { Task { await ui.signIn(app) } }.fixedSize()
            }
        } else {
            VStack(alignment: .leading, spacing: 10) {
                Text(s.connection == nil ? "Connect with a personal access token" : "Use another token").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                HStack(spacing: 8) {
                    SecureField("figd_…", text: $ui.token)
                        .textFieldStyle(.plain).font(.inter(13))
                        .padding(.horizontal, 9).frame(width: 320, height: 28)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        .onSubmit { Task { await ui.connectToken(app) } }
                    Button(ui.busy ? "Checking…" : "Connect") { Task { await ui.connectToken(app) } }.controlSize(.small).disabled(ui.busy)
                }
                Text("This server has no Figma app for signing in. In Figma, open Settings › Security › Personal access tokens and create one with read access to file content. The token is stored encrypted on the server and never shown again.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                if let st = ui.status { Text(st).font(.inter(12)).foregroundStyle(Color.cText3) }
            }
            .padding(.horizontal, 14).padding(.vertical, 12)
        }
    }
}
