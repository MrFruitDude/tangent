import SwiftUI
import TangentKit

/// The Google Sheets export and the Airbyte key for Settings › Integrations (INT-67, INT-68,
/// INT-69, INT-80). Shared state, so the command menu, the automation verbs and the sections
/// drive the same calls.
@MainActor @Observable
final class DataExportUI {
    static let shared = DataExportUI()
    var sheets: GoogleSheetsStatus?
    var airbyte: AirbyteStatus?
    var error: String?
    var airbyteError: String?
    var busy = false
    /// The Google page last opened to connect (for automation; the browser opens it).
    var consentURL: URL?
    private var loading = false

    func load(_ app: AppModel) async {
        if GoogleSheetsRules.mayManage(me: app.workspace.me) {
            do { sheets = try await app.sync.googleSheetsStatus(); error = nil } catch { self.error = error.localizedDescription }
        }
        if AirbyteRules.maySee(me: app.workspace.me, permissions: app.memberAdmin.permissions) {
            do {
                let shown = airbyte?.apiKey
                airbyte = try await app.sync.airbyteStatus()
                if airbyte?.enabled == true { airbyte?.apiKey = shown }
                airbyteError = nil
            } catch { airbyteError = error.localizedDescription }
        }
    }

    /// Load once in the background (the command menu asks before it shows "Update Google Sheets").
    func loadIfNeeded(_ app: AppModel) {
        guard sheets == nil, !loading, GoogleSheetsRules.mayManage(me: app.workspace.me) else { return }
        loading = true
        Task { await load(app); loading = false }
    }

    /// Ask the server for Google's consent page and open it in the browser.
    func connect(_ app: AppModel, open: Bool = true) async {
        await run {
            let url = try await app.sync.googleSheetsConnectURL()
            self.consentURL = url
            #if os(macOS)
            if open { NSWorkspace.shared.open(url) }
            #else
            if open { await UIApplication.shared.open(url) }
            #endif
        }
    }

    func settings(_ app: AppModel, projects: Bool? = nil, initiatives: Bool? = nil) async {
        await run { self.sheets = try await app.sync.googleSheetsSettings(projects: projects, initiatives: initiatives) }
    }

    /// "Update now" in settings and "Update Google Sheets" in the command menu.
    func syncNow(_ app: AppModel) async {
        await run {
            let s = try await app.sync.googleSheetsSync()
            self.sheets = s
            ExportUI.shared.show(GoogleSheetsStatus.updatedNotice(s.lastSync ?? []))
        }
        if let error { ExportUI.shared.show("Google Sheets wasn't updated: \(error)") }
    }

    func disconnect(_ app: AppModel) async {
        await run {
            try await app.sync.googleSheetsDisconnect()
            self.sheets = try await app.sync.googleSheetsStatus()
        }
    }

    func airbyteOn(_ app: AppModel) async {
        busy = true
        defer { busy = false }
        do { airbyte = try await app.sync.airbyteEnable(); airbyteError = nil } catch { airbyteError = error.localizedDescription }
    }

    func airbyteOff(_ app: AppModel) async {
        busy = true
        defer { busy = false }
        do {
            try await app.sync.airbyteDisable()
            airbyte = try await app.sync.airbyteStatus()
            airbyteError = nil
        } catch { airbyteError = error.localizedDescription }
    }

    private func run(_ work: () async throws -> Void) async {
        busy = true
        defer { busy = false }
        do { try await work(); error = nil } catch { self.error = error.localizedDescription }
    }
}

private func relative(_ d: Date?) -> String? {
    guard let d else { return nil }
    if abs(d.timeIntervalSinceNow) < 60 { return "just now" }
    let f = RelativeDateTimeFormatter()
    f.unitsStyle = .full
    return f.localizedString(for: d, relativeTo: Date())
}

/// Settings › Integrations › Google Sheets: connect a Google account, then Tangent keeps
/// "Tangent Issues" (and optionally "Tangent Projects" and "Tangent Initiatives") up to date in
/// its Drive every hour. Update now writes them at once.
struct GoogleSheetsSettingsSection: View {
    @Environment(AppModel.self) private var app
    private var ui: DataExportUI { DataExportUI.shared }

    var body: some View {
        let mayManage = GoogleSheetsRules.mayManage(me: app.workspace.me)
        SettingsSection(title: "Google Sheets", detail: "Keep a spreadsheet of every issue in your public teams in Google Drive, rewritten every hour when something changes. Private teams are never included. Edits made in the spreadsheet are replaced on the next update, so analyse in another sheet.") {
            if !mayManage {
                SettingsRow(label: MemberRules.ownersOnlyNote, detail: "The sync copies every public issue, so it is a workspace export. Ask a workspace owner to connect Google Sheets.", last: true) { EmptyView() }
            } else if let s = ui.sheets, s.connected {
                connected(s)
            } else {
                let configured = ui.sheets?.configured ?? true
                SettingsRow(label: "Google account", detail: configured ? "Tangent asks only for the files it creates. It makes “Tangent Issues” in the account's Drive." : "The server operator sets TANGENT_GOOGLE_CLIENT_ID and TANGENT_GOOGLE_CLIENT_SECRET first.", last: true) {
                    BarButton(title: ui.busy ? "Opening Google…" : "Connect Google account", prominent: true) { Task { await ui.connect(app) } }
                        .fixedSize().disabled(!configured || ui.busy)
                }
            }
            if mayManage, let e = ui.error { errorRow(e) }
        }
        .id("integrations-google-sheets")
        .task(id: mayManage) { if mayManage { await ui.load(app) } }
    }

    @ViewBuilder private func connected(_ s: GoogleSheetsStatus) -> some View {
        SettingsRow(label: s.account ?? "Google account", detail: s.summary) {
            HStack(spacing: 10) {
                BarButton(title: ui.busy ? "Updating…" : "Update now") { Task { await ui.syncNow(app) } }.fixedSize().disabled(ui.busy)
                Button("Disconnect", role: .destructive) { Task { await ui.disconnect(app) } }
                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
            }
        }
        if let last = relative(s.lastSyncAt) {
            SettingsRow(label: "Last update", detail: [last, relative(s.nextSyncAt).map { "next check \($0)" }].compactMap { $0 }.joined(separator: ", ")) { EmptyView() }
        }
        SettingsRow(label: "Projects", detail: "Add a “Tangent Projects” spreadsheet with every project linked to a public team.") {
            Toggle("Projects", isOn: Binding(get: { s.projects }, set: { on in Task { await ui.settings(app, projects: on) } }))
                .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
        }
        SettingsRow(label: "Initiatives", detail: "Add a “Tangent Initiatives” spreadsheet.", last: s.sheets.isEmpty) {
            Toggle("Initiatives", isOn: Binding(get: { s.initiatives }, set: { on in Task { await ui.settings(app, initiatives: on) } }))
                .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
        }
        if !s.sheets.isEmpty {
            VStack(alignment: .leading, spacing: 0) {
                Text("Spreadsheets").font(.inter(12, .medium)).foregroundStyle(Color.cText3).padding(.bottom, 6)
                ForEach(s.sheets) { sheet in
                    HStack(spacing: 10) {
                        Image(systemName: "tablecells").font(.system(size: 11)).foregroundStyle(sheet.enabled ? Color.cText2 : Color.cText3).frame(width: 14)
                        Text(sheet.title).font(.inter(12.5)).foregroundStyle(sheet.enabled ? Color.cText : Color.cText3).lineLimit(1)
                        if !sheet.enabled { Text("Not updated").font(.inter(11.5)).foregroundStyle(Color.cText3) }
                        Spacer(minLength: 8)
                        Text(sheet.rowsLine).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                        if let url = sheet.url {
                            Link(destination: url) { Text("Open").font(.inter(12, .medium)) }.foregroundStyle(Color.cText2)
                        }
                    }
                    .padding(.vertical, 5)
                }
            }
            .padding(.horizontal, 14).padding(.vertical, 12)
            .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
        }
    }

    private func errorRow(_ e: String) -> some View {
        Text(e).font(.inter(12)).foregroundStyle(Color.red)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 14).padding(.vertical, 10)
            .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
    }
}

/// Settings › Integrations › Airbyte: an owner turns on the export and gets the read-only key
/// the open-source Airbyte source (`integrations/airbyte/`) uses. Shown once.
struct AirbyteSettingsSection: View {
    @Environment(AppModel.self) private var app
    private var ui: DataExportUI { DataExportUI.shared }

    var body: some View {
        let maySee = AirbyteRules.maySee(me: app.workspace.me, permissions: app.memberAdmin.permissions)
        let mayTurnOn = AirbyteRules.mayTurnOn(me: app.workspace.me)
        SettingsSection(title: "Airbyte", detail: "Load your workspace into a warehouse with Tangent's open-source Airbyte source. Import integrations/airbyte/manifest.yaml in Airbyte's Builder, then paste the key from here. The key reads every table the source syncs, with its owner's access, and cannot write.") {
            if !maySee {
                SettingsRow(label: "Managed by workspace owners", last: true) { EmptyView() }
            } else {
                let a = ui.airbyte ?? AirbyteStatus()
                SettingsRow(label: "Airbyte export", detail: mayTurnOn ? a.summary : "\(a.summary). Only a workspace owner can turn it on or off.", last: a.apiKey == nil && !a.enabled) {
                    if mayTurnOn {
                        HStack(spacing: 10) {
                            BarButton(title: a.enabled ? "Regenerate key" : "Turn on", prominent: !a.enabled) { Task { await ui.airbyteOn(app) } }.fixedSize().disabled(ui.busy)
                            if a.enabled {
                                Button("Turn off", role: .destructive) { Task { await ui.airbyteOff(app) } }
                                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                            }
                        }
                    }
                }
                if let key = a.apiKey {
                    SettingsRow(label: "API key", detail: "Shown once. Paste it into the Tangent source in Airbyte; regenerate it if it leaks.") {
                        Text(key).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText).textSelection(.enabled).lineLimit(1).truncationMode(.middle).frame(maxWidth: 280)
                    }
                }
                if a.enabled {
                    SettingsRow(label: "Server URL", detail: "The source's Server URL field.", last: true) {
                        Text(a.graphqlURL.replacingOccurrences(of: "/graphql", with: "")).font(.inter(12.5)).foregroundStyle(Color.cText2).textSelection(.enabled).lineLimit(1)
                    }
                }
            }
            if maySee, let e = ui.airbyteError {
                Text(e).font(.inter(12)).foregroundStyle(Color.red)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 14).padding(.vertical, 10)
            }
        }
        .id("integrations-airbyte")
        .task(id: maySee) { if maySee { await ui.load(app) } }
    }
}

extension CommandPalette {
    /// "Update Google Sheets" for owners once Google Sheets is connected (INT-69).
    static func dataExportCommands(_ app: AppModel) -> [Item] {
        let ui = DataExportUI.shared
        guard GoogleSheetsRules.mayManage(me: app.workspace.me) else { return [] }
        ui.loadIfNeeded(app)
        guard ui.sheets?.connected == true else { return [] }
        let icon = AnyView(Image(systemName: "tablecells").font(.system(size: 13)).foregroundStyle(Color.cText2).frame(width: 16))
        return [Item(id: "google-sheets-sync", title: "Update Google Sheets", icon: icon) { Task { await ui.syncNow(app) }; return true }]
    }
}
