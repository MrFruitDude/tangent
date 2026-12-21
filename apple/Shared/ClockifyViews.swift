import SwiftUI
import TangentKit

/// The Clockify connector's state for Settings › Integrations (DIR-109). Shared so the
/// automation verbs and the section drive the same calls.
@MainActor @Observable
final class ClockifyUI {
    static let shared = ClockifyUI()
    var status: ClockifyStatus?
    var error: String?
    var busy = false

    func load(_ app: AppModel) async {
        do { status = try await app.sync.clockifyStatus(); error = nil } catch { self.error = error.localizedDescription }
    }

    func connect(_ app: AppModel, key: String, workspace: String, base: String?) async {
        await run { self.status = try await app.sync.clockifyConnect(apiKey: key, workspaceId: workspace, baseURL: base) }
    }

    func syncNow(_ app: AppModel) async {
        await run { self.status = try await app.sync.clockifySync() }
    }

    func disconnect(_ app: AppModel) async {
        await run {
            try await app.sync.clockifyDisconnect()
            self.status = ClockifyStatus()
        }
    }

    private func run(_ work: () async throws -> Void) async {
        busy = true
        defer { busy = false }
        do { try await work(); error = nil } catch { self.error = error.localizedDescription }
    }
}

/// Settings › Integrations › Clockify: connect a Clockify workspace with an API key; hours
/// logged against an issue's identifier then show on that issue.
struct ClockifySettingsSection: View {
    @Environment(AppModel.self) private var app
    @State private var key = ""
    @State private var workspace = ""
    private var ui: ClockifyUI { ClockifyUI.shared }

    var body: some View {
        let mayManage = ClockifyRules.mayManage(me: app.workspace.me, permissions: app.memberAdmin.permissions)
        SettingsSection(title: "Clockify", detail: "Hours logged in Clockify show on the issue a time entry names, such as \u{201C}TNG-12 fix login\u{201D}. Synced every 15 minutes.") {
            if !mayManage {
                SettingsRow(label: "Managed by workspace admins", detail: "Ask someone who manages integrations to connect Clockify.", last: true) { EmptyView() }
            } else if let s = ui.status, s.connected {
                SettingsRow(label: s.account ?? "Clockify workspace", detail: s.summary) {
                    HStack(spacing: 10) {
                        BarButton(title: ui.busy ? "Syncing…" : "Sync now") { Task { await ui.syncNow(app) } }.fixedSize().disabled(ui.busy)
                        Button("Disconnect", role: .destructive) { Task { await ui.disconnect(app) } }
                            .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                    }
                }
                SettingsRow(label: "Status", last: true) {
                    Text(s.status == "error" ? "Needs attention" : "Connected").font(.inter(12.5)).foregroundStyle(s.status == "error" ? Color.red : Color.cText2)
                }
            } else {
                SettingsRow(label: "API key", detail: "From Clockify › Profile settings › API.") { field("API key", text: $key, secure: true) }
                SettingsRow(label: "Workspace ID", last: true) {
                    HStack(spacing: 6) {
                        field("Workspace ID", text: $workspace, secure: false)
                        BarButton(title: ui.busy ? "Connecting…" : "Connect", prominent: true) {
                            Task { await ui.connect(app, key: key, workspace: workspace, base: nil); if ui.error == nil { key = "" } }
                        }
                        .fixedSize()
                        .disabled(key.isEmpty || workspace.isEmpty || ui.busy)
                    }
                }
            }
            // Inside the section's panel, taking its own space: never over the next heading.
            if mayManage, let e = ui.error {
                Text(e).font(.inter(12)).foregroundStyle(Color.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 14).padding(.vertical, 10)
                    .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
            }
        }
        .id("integrations-clockify")
        // The connection is only readable by people who may manage integrations: nobody else
        // asks for it (the server would refuse).
        .task(id: mayManage) { if mayManage { await ui.load(app) } }
    }

    @ViewBuilder private func field(_ prompt: String, text: Binding<String>, secure: Bool) -> some View {
        Group {
            if secure { SecureField(prompt, text: text) } else { TextField(prompt, text: text) }
        }
        .textFieldStyle(.plain).font(.inter(13))
        .padding(.horizontal, 9).frame(width: 200, height: 28)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}
