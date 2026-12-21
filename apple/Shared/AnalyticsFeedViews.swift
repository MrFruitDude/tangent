import SwiftUI
import TangentKit

// The spreadsheet analytics feed (INS-18) in Settings › Import / Export: owners turn on an
// hourly-refreshed copy of the public teams' issues and projects at secret addresses (CSV for a
// spreadsheet's import-from-URL, XLSX for a download), refresh it now, give it a new address,
// or turn it off. The server: `server/src/analytics_feed.rs`.

@MainActor
@Observable
final class AnalyticsFeedUI {
    static let shared = AnalyticsFeedUI()
    private(set) var status: AnalyticsFeedStatus?
    private(set) var busy = false
    var error: String?

    func load(_ app: AppModel) async {
        await run { try await app.sync.analyticsFeed() }
    }

    func set(_ app: AppModel, enabled: Bool? = nil, includeProjects: Bool? = nil) async {
        await run { try await app.sync.setAnalyticsFeed(enabled: enabled, includeProjects: includeProjects) }
    }

    func refresh(_ app: AppModel) async { await run { try await app.sync.refreshAnalyticsFeed() } }
    func rotate(_ app: AppModel) async { await run { try await app.sync.rotateAnalyticsFeed() } }

    private func run(_ call: () async throws -> AnalyticsFeedStatus) async {
        busy = true
        defer { busy = false }
        do {
            status = try await call()
            error = nil
        } catch {
            self.error = "Couldn't reach the analytics feed. Only owners can manage it."
        }
    }
}

struct AnalyticsFeedSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        // A live copy of every public issue is a workspace export: owners only (MEM-07). Admins see
        // the section with a note, and nothing is asked of the server for them.
        if MemberRules.exportsWorkspace(app.workspace.me) {
            feed
        } else {
            SettingsSection(title: "Spreadsheet feed", detail: "An hourly copy of every issue and project in the workspace's public teams, for your own reports and charts.") {
                SettingsRow(label: MemberRules.ownersOnlyNote, detail: "Ask a workspace owner to turn the feed on or share its address.", last: true) { EmptyView() }
            }
            .id("analytics-feed")
        }
    }

    private var feed: some View {
        let ui = AnalyticsFeedUI.shared
        let s = ui.status
        return SettingsSection(title: "Spreadsheet feed",
                        detail: "An hourly copy of every issue and project in the workspace's public teams, for your own reports and charts. Point a spreadsheet's import-from-URL at an address below; anyone with an address can read the data, so share it like a password. Private teams are never included.") {
            SettingsRow(label: "Analytics feed", detail: s?.summary() ?? "Loading…", last: s?.enabled != true) {
                Toggle("Analytics feed", isOn: Binding(get: { s?.enabled ?? false }, set: { on in Task { await ui.set(app, enabled: on) } }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(ui.busy || s == nil)
            }
            if let s, s.enabled {
                SettingsRow(label: "Include projects", detail: "Adds a projects sheet: status, lead, dates, teams, initiatives, health and the latest update.") {
                    Toggle("Include projects", isOn: Binding(get: { s.includeProjects }, set: { on in Task { await ui.set(app, includeProjects: on) } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(ui.busy)
                }
                if let urls = s.urls {
                    urlRow("Issues (CSV)", urls.issuesCSV)
                    if s.includeProjects { urlRow("Projects (CSV)", urls.projectsCSV) }
                    urlRow("Workbook (XLSX)", urls.xlsx)
                }
                SettingsRow(label: "Refresh", detail: "Refreshes once an hour when something changed. Each manual refresh and address change is in the audit log.", last: true) {
                    HStack(spacing: 6) {
                        BarButton(title: "Update now", glyph: "rotate-ccw") { Task { await ui.refresh(app) } }.fixedSize().disabled(ui.busy)
                        BarButton(title: "New address") { Task { await ui.rotate(app) } }.fixedSize().disabled(ui.busy)
                    }
                }
            }
            if let e = ui.error { Text(e).font(.inter(12)).foregroundStyle(Color(hexString: "#E5484D")).padding(.vertical, 8) }
        }
        .id("analytics-feed")  // `settings-scroll analytics-feed`
        .task { await ui.load(app) }
    }

    private func urlRow(_ label: String, _ url: String) -> some View {
        SettingsRow(label: label, detail: url) {
            BarButton(title: "Copy", glyph: "copy") { app.copy(url) }.fixedSize()
        }
        .textSelection(.enabled)
    }
}
