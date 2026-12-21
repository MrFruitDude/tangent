import SwiftUI
import TangentKit

/// Sentry and the monitoring connectors in Settings › Integrations (INT-41 to INT-45, DIR-174,
/// 196, 202, 203, 216, 324, 352). Shared so the automation verbs and the sections make the same calls.
@MainActor @Observable
final class MonitoringUI {
    static let shared = MonitoringUI()
    var vendors: [MonitoringVendor] = []
    var errors: [String: String] = [:]
    var busy: Set<String> = []
    var loadError: String?
    var spikeIncident = ""
    var spikeTeam = ""

    func syncSpike(_ app: AppModel) async {
        let id = spikeIncident.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !id.isEmpty, app.workspace.teams[spikeTeam] != nil, !busy.contains("spike") else { return }
        await run("spike") { try await app.sync.syncSpikeIncident(id, teamId: spikeTeam) }
    }

    func load(_ app: AppModel) async {
        do { vendors = try await app.sync.monitoringVendors(); loadError = nil } catch { loadError = error.localizedDescription }
    }

    func connect(_ app: AppModel, _ id: String, fields: [String: String], apiURL: String? = nil) async {
        await run(id) { try await app.sync.monitoringConnect(id, fields: fields, apiURL: apiURL) }
    }

    func disconnect(_ app: AppModel, _ id: String) async {
        await run(id) { try await app.sync.monitoringDisconnect(id) }
    }

    func set(_ app: AppModel, _ id: String, _ key: String, _ on: Bool) async {
        await run(id) { try await app.sync.monitoringSettings(id, [key: on]) }
    }

    private func run(_ id: String, _ work: () async throws -> MonitoringVendor?) async {
        busy.insert(id)
        defer { busy.remove(id) }
        do {
            if let v = try await work(), let i = vendors.firstIndex(where: { $0.id == v.id }) { vendors[i] = v }
            errors[id] = nil
        } catch { errors[id] = error.localizedDescription }
    }
}

extension AppModel {
    /// The Sentry indicator in a list row or board card: open the linked Sentry issue (INT-45).
    @discardableResult
    func openSentry(_ issueId: String) -> URL? {
        guard let s = workspace.sentryLink(issueId), let url = URL(string: s) else { return nil }
        DevPrefsUI.shared.openExternal(url)
        return url
    }
}

/// Settings › Integrations › Sentry and Monitoring.
struct MonitoringSettingsSections: View {
    @Environment(AppModel.self) private var app
    private var ui: MonitoringUI { MonitoringUI.shared }

    var body: some View {
        let mayManage = SupportRules.mayManage(me: app.workspace.me, permissions: app.memberAdmin.permissions)
        Group {
            if let sentry = ui.vendors.first(where: { $0.id == "sentry" }) {
                SettingsSection(title: "Sentry", detail: "File issues from Sentry's issue sidebar, link Sentry issues to existing ones, and open issues from Sentry alert rules. Completing an issue resolves its Sentry issues, and assignees follow by email. Public teams only. One Sentry organization per workspace.") {
                    MonitoringVendorRows(vendor: sentry, mayManage: mayManage)
                }
                .id("integrations-sentry")
            }
            SettingsSection(title: "Monitoring", detail: "Errors, incidents and alerts file issues through an inbound address with the tool's adapter, and the issue keeps the tool's record in sync: status changes and comments go back to it.") {
                let others = ui.vendors.filter { $0.id != "sentry" }
                ForEach(Array(others.enumerated()), id: \.element.id) { i, v in
                    MonitoringVendorRows(vendor: v, mayManage: mayManage, compact: true, last: i == others.count - 1)
                }
                if others.isEmpty {
                    SettingsRow(label: ui.loadError ?? "Loading…", last: true) { EmptyView() }
                }
            }
            .id("integrations-monitoring")
        }
        .task(id: mayManage) { if mayManage { await ui.load(app) } }
    }
}

struct MonitoringVendorRows: View {
    let vendor: MonitoringVendor
    let mayManage: Bool
    var compact = false
    var last = true
    @Environment(AppModel.self) private var app
    @State private var fields: [String: String] = [:]
    @State private var expanded = false
    private var ui: MonitoringUI { MonitoringUI.shared }

    var body: some View {
        let v = vendor
        SettingsRow(label: compact ? v.name : (v.account ?? "Not connected"), detail: "\(v.summary) · \(v.writesLine)", last: false) {
            HStack(spacing: 8) {
                if !mayManage {
                    Text("Managed by admins").font(.inter(12)).foregroundStyle(Color.cText3)
                } else if v.connected {
                    StatusDot(ok: v.status != "error")
                    Button("Disconnect", role: .destructive) { Task { await ui.disconnect(app, v.id) } }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                } else if !v.fields.isEmpty {
                    Button(expanded ? "Cancel" : "Connect") { expanded.toggle() }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                }
            }
        }
        if mayManage, v.connected, v.hasSettings {
            SettingsRow(label: "Send status changes to \(v.name)", detail: nil) {
                Toggle("Send status changes to \(v.name)", isOn: Binding(get: { v.syncStatus }, set: { on in Task { await ui.set(app, v.id, "sync_status", on) } }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            if v.writes.contains("comment") {
                SettingsRow(label: "Copy comments to \(v.name)", detail: nil) {
                    Toggle("Copy comments to \(v.name)", isOn: Binding(get: { v.syncComments }, set: { on in Task { await ui.set(app, v.id, "sync_comments", on) } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                }
            }
        }
        if v.id == "spike", mayManage, v.connected {
            SpikeImportRow(vendor: v)
        }
        if let adapter = v.inboundAdapter, mayManage {
            SettingsRow(label: "Inbound adapter", detail: v.id == "spike" ? "Optional for automated intake. Send authenticated incident events to this adapter." : "Point \(v.name)'s webhook at an inbound address, ending in /\(adapter).", last: last && (v.connected || !expanded)) {
                Text(adapter).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2)
            }
        }
        if v.id == "sentry", mayManage {
            if let url = v.webhookURL {
                SettingsRow(label: "Webhook URL", detail: "Enter it in Sentry's integration settings, with the issue webhook and the alert rule action on.") {
                    mono(url)
                }
            }
            if let url = v.schemaURL {
                SettingsRow(label: "Schema", detail: "The issue-link and alert-rule components to paste into the integration.") { mono(url) }
            }
            if v.connected {
                SettingsRow(label: "Installation", detail: v.installation == nil ? "Waiting for Sentry to install the integration" : "Installed in \(v.organization ?? "your organization")", last: true) {
                    mono(v.installation ?? "-")
                }
            }
        }
        if mayManage, !v.connected, expanded || !compact, !v.fields.isEmpty {
            ForEach(Array(v.fields.enumerated()), id: \.offset) { i, f in
                SettingsRow(label: f.label, detail: f.required ? nil : "Optional", last: i == v.fields.count - 1 && last) {
                    HStack(spacing: 6) {
                        field(f)
                        if i == v.fields.count - 1 {
                            let ready = v.fields.allSatisfy { !$0.required || !(fields[$0.key] ?? "").isEmpty }
                            BarButton(title: ui.busy.contains(v.id) ? "Connecting…" : "Connect", prominent: true) {
                                Task { await ui.connect(app, v.id, fields: fields); if ui.errors[v.id] == nil { fields = [:]; expanded = false } }
                            }
                            .fixedSize().disabled(!ready || ui.busy.contains(v.id))
                        }
                    }
                }
            }
        }
        if let e = ui.errors[v.id] {
            Text(e).font(.inter(12)).foregroundStyle(Color.red)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 14).padding(.vertical, 10)
                .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
        }
    }

    private func mono(_ s: String) -> some View {
        Text(s).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).lineLimit(1).truncationMode(.middle)
            .textSelection(.enabled).frame(maxWidth: 280, alignment: .trailing)
    }

    @ViewBuilder private func field(_ f: MonitoringVendor.Field) -> some View {
        let binding = Binding(get: { fields[f.key] ?? "" }, set: { fields[f.key] = $0 })
        Group {
            if f.secret { SecureField(f.label, text: binding) } else { TextField(f.label, text: binding) }
        }
        .textFieldStyle(.plain).font(.inter(13))
        .padding(.horizontal, 9).frame(width: 200, height: 28)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

private struct SpikeImportRow: View {
    let vendor: MonitoringVendor
    @Environment(AppModel.self) private var app
    @Bindable private var ui = MonitoringUI.shared

    var body: some View {
        let teams = app.workspace.teams.values.sorted { $0.key < $1.key }
        let busy = ui.busy.contains("spike")
        let ready = app.workspace.teams[ui.spikeTeam] != nil && !ui.spikeIncident.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        SettingsRow(label: "Sync an incident", detail: "Import an active incident into a team. Status and notes refresh every minute.") {
            HStack(spacing: 6) {
                Picker("Destination team", selection: $ui.spikeTeam) {
                    Text("Team").tag("")
                    ForEach(teams, id: \.id) { team in Text(team.key).tag(team.id) }
                }
                .labelsHidden().frame(width: 88)
                TextField("ops-116", text: $ui.spikeIncident)
                    .textFieldStyle(.plain).font(.inter(13))
                    .padding(.horizontal, 9).frame(width: 106, height: 28)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    .onSubmit { Task { await ui.syncSpike(app) } }
                BarButton(title: busy ? "Syncing…" : "Sync", prominent: true) {
                    Task { await ui.syncSpike(app) }
                }
                .fixedSize().disabled(!ready).pointTarget("automation|spike|sync")
            }
            .disabled(busy)
        }
        if let identifier = vendor.syncedIssue, ui.errors["spike"] == nil {
            SettingsRow(label: "Last synced issue", detail: nil) {
                Text(identifier).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            }
        }
    }
}

private struct StatusDot: View {
    let ok: Bool
    var body: some View {
        Circle().fill(ok ? Color(hexString: "#3E9B6B") : Color(hexString: "#E5484D")).frame(width: 7, height: 7)
            .help(ok ? "Connected" : "Needs attention")
    }
}
