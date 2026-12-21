import SwiftUI
import TangentKit

/// The Gong connector's state for Settings › Integrations (INT-81, INT-82). Shared so the
/// automation verbs and the section drive the same calls.
@MainActor @Observable
final class GongUI {
    static let shared = GongUI()
    var status: GongStatus?
    var error: String?
    var busy = false
    /// The routing guidance being edited (saved with Save).
    var guidanceDraft = ""

    func load(_ app: AppModel) async {
        do {
            status = try await app.sync.gongStatus()
            guidanceDraft = status?.settings.guidance ?? ""
            error = nil
        } catch { self.error = error.localizedDescription }
    }

    func connect(_ app: AppModel, key: String, secret: String, base: String?) async {
        await run { self.status = try await app.sync.gongConnect(accessKey: key, secret: secret, baseURL: base) }
    }

    func settings(_ app: AppModel, intake: Bool? = nil, teamId: String? = nil, guidance: String? = nil, mention: Bool? = nil) async {
        await run {
            self.status = try await app.sync.gongSettings(intake: intake, teamId: teamId, guidance: guidance, mentionParticipants: mention)
            if guidance != nil { self.guidanceDraft = self.status?.settings.guidance ?? "" }
        }
    }

    func syncNow(_ app: AppModel) async {
        await run { self.status = try await app.sync.gongSync() }
    }

    func disconnect(_ app: AppModel) async {
        await run {
            try await app.sync.gongDisconnect()
            self.status = try await app.sync.gongStatus()
        }
    }

    private func run(_ work: () async throws -> Void) async {
        busy = true
        defer { busy = false }
        do { try await work(); error = nil } catch { self.error = error.localizedDescription }
    }
}

/// Settings › Integrations › Gong: connect with an API access key, pick the team that receives
/// issues, turn on recording intake, write routing guidance and choose whether call participants
/// are mentioned. Below, the calls Tangent looked at and what came of each.
struct GongSettingsSection: View {
    @Environment(AppModel.self) private var app
    @State private var key = ""
    @State private var secret = ""
    private var ui: GongUI { GongUI.shared }

    var body: some View {
        let mayManage = GongRules.mayManage(me: app.workspace.me, permissions: app.memberAdmin.permissions)
        SettingsSection(title: "Gong", detail: "Customer calls recorded in Gong are reviewed for bugs, requests and friction. Each finding becomes an issue in Triage with a summary, the customer's words and links to the moment in the recording.") {
            if !mayManage {
                SettingsRow(label: "Managed by workspace admins", detail: "Ask someone who manages integrations to connect Gong.", last: true) { EmptyView() }
            } else if let s = ui.status, s.connected {
                connected(s)
            } else {
                SettingsRow(label: "Access key", detail: "From Gong › Company settings › API.") { field("Access key", text: $key, secure: false) }
                SettingsRow(label: "Access key secret", last: true) {
                    HStack(spacing: 6) {
                        field("Secret", text: $secret, secure: true)
                        BarButton(title: ui.busy ? "Connecting…" : "Connect", prominent: true) {
                            Task { await ui.connect(app, key: key, secret: secret, base: nil); if ui.error == nil { key = ""; secret = "" } }
                        }
                        .fixedSize()
                        .disabled(key.isEmpty || secret.isEmpty || ui.busy)
                    }
                }
            }
            if mayManage, let e = ui.error {
                Text(e).font(.inter(12)).foregroundStyle(Color.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 14).padding(.vertical, 10)
                    .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
            }
        }
        .id("integrations-gong")
        .task(id: mayManage) { if mayManage { await ui.load(app) } }
    }

    @ViewBuilder private func connected(_ s: GongStatus) -> some View {
        SettingsRow(label: s.account ?? "Gong workspace", detail: s.summary) {
            HStack(spacing: 10) {
                BarButton(title: ui.busy ? "Checking…" : "Check now") { Task { await ui.syncNow(app) } }.fixedSize().disabled(ui.busy || !s.settings.intake)
                Button("Disconnect", role: .destructive) { Task { await ui.disconnect(app) } }
                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
            }
        }
        SettingsRow(label: "Team", detail: "New issues go to this team's Triage unless the routing guidance sends them elsewhere.") {
            Menu {
                ForEach(app.workspace.sortedTeams) { t in Button("\(t.name) (\(t.key))") { Task { await ui.settings(app, teamId: t.id) } } }
            } label: {
                Chip { Text(s.settings.teamId.flatMap { app.workspace.teams[$0] }.map { "\($0.name)" } ?? "Choose a team").lineLimit(1) }
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
        SettingsRow(label: "Recording intake", detail: "Review customer calls of 10 minutes or more as they are recorded. Calls from before intake is turned on are not reviewed.") {
            Toggle("Recording intake", isOn: Binding(get: { s.settings.intake }, set: { on in Task { await ui.settings(app, intake: on) } }))
                .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                .disabled(!GongRules.mayTurnOnIntake(s.settings) && !s.settings.intake)
        }
        SettingsRow(label: "Mention call participants", detail: "Mention the people from your workspace who were on the call, so they follow the issues it produced.") {
            Toggle("Mention call participants", isOn: Binding(get: { s.settings.mentionParticipants }, set: { on in Task { await ui.settings(app, mention: on) } }))
                .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
        }
        VStack(alignment: .leading, spacing: 8) {
            Text("Routing guidance").font(.inter(13, .medium)).foregroundStyle(Color.cText)
            Text("Tell the review where kinds of findings belong: teams, templates, examples or your own rules for reading feedback.")
                .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            @Bindable var ui = ui
            TextEditor(text: $ui.guidanceDraft)
                .font(.inter(13)).foregroundStyle(Color.cText).scrollContentBackground(.hidden)
                .frame(minHeight: 70, maxHeight: 120)
                .padding(6)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            HStack {
                Text("\(GongRules.guidanceLength(ui.guidanceDraft)) / \(GongRules.guidanceLimit)").font(.inter(11)).foregroundStyle(Color.cText3)
                Spacer()
                BarButton(title: "Save guidance") { Task { await ui.settings(app, guidance: ui.guidanceDraft) } }
                    .fixedSize().disabled(ui.guidanceDraft == s.settings.guidance || !GongRules.guidanceFits(ui.guidanceDraft) || ui.busy)
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 12)
        .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
        if !s.recent.isEmpty {
            VStack(alignment: .leading, spacing: 0) {
                Text("Recent calls").font(.inter(12, .medium)).foregroundStyle(Color.cText3).padding(.bottom, 6)
                ForEach(s.recent) { c in
                    HStack(spacing: 10) {
                        Glyph(name: c.status == "filed" ? "check" : c.status == "skipped" ? "x" : "circle-dot-dashed", size: 12)
                            .foregroundStyle(c.status == "filed" ? Color.cText : Color.cText3)
                        Text(c.title).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1)
                        Spacer(minLength: 8)
                        Text(c.outcome).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                    }
                    .padding(.vertical, 5)
                }
            }
            .padding(.horizontal, 14).padding(.vertical, 12)
            .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
        }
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
