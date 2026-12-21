import SwiftUI
import TangentKit

/// Salesforce's own settings (INT-62 to INT-65, server/src/support/salesforce.rs), shown in
/// Settings › Integrations › Salesforce under the connected account. Shared so the automation
/// verbs and the rows drive the same calls.
@MainActor @Observable
final class SalesforceUI {
    static let shared = SalesforceUI()
    var config: SalesforceConfig?
    var error: String?
    var busy = false

    func load(_ app: AppModel) async {
        await run { try await app.sync.salesforceConfig() }
    }

    func update(_ app: AppModel, _ patch: [String: Any]) async {
        await run { try await app.sync.salesforceUpdate(patch) }
    }

    /// Map a customer attribute to an Account field (nil clears it).
    func map(_ app: AppModel, _ attribute: String, to field: String?) async {
        guard let c = config else { return }
        await update(app, ["account_mapping": c.mapping(setting: attribute, to: field)])
    }

    private func run(_ work: () async throws -> SalesforceConfig) async {
        busy = true
        defer { busy = false }
        do { config = try await work(); error = nil } catch { self.error = error.localizedDescription }
    }
}

struct SalesforceSettingsRows: View {
    @Environment(AppModel.self) private var app
    private var ui: SalesforceUI { SalesforceUI.shared }

    var body: some View {
        Group {
            if let c = ui.config {
                group("Search")
                SettingsRow(label: "Restrict issue visibility", detail: "Search in the case component finds only issues created from or linked to Salesforce.") {
                    toggle("Restrict issue visibility", c.restrictSearch) { on in Task { await ui.update(app, ["restrict_search": on]) } }
                }
                group("Case reopening")
                SettingsRow(label: "When the issue is completed") {
                    toggle("When the issue is completed", c.reopenOnCompleted) { on in Task { await ui.update(app, ["reopen_on_completed": on]) } }
                }
                SettingsRow(label: "When the issue is canceled", detail: "An issue closed as a duplicate counts as canceled.") {
                    toggle("When the issue is canceled", c.reopenOnCanceled) { on in Task { await ui.update(app, ["reopen_on_canceled": on]) } }
                }
                SettingsRow(label: "Reopen to status", detail: "The case statuses come from Salesforce each time this page opens, custom ones included.") {
                    Menu {
                        ForEach(c.caseStatuses, id: \.self) { s in
                            Button { Task { await ui.update(app, ["reopen_status": s]) } } label: { Text(s) + Text(s == c.reopenStatus ? "  ✓" : "") }
                        }
                    } label: { Chip { Text(c.reopenStatus) } }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                        .disabled(c.caseStatuses.isEmpty)
                }
                group("Internal notes")
                SettingsRow(label: "When a linked issue is completed or canceled", detail: "Posted to the case as an internal comment, so the team sees it in the case's updates.") {
                    toggle("When a linked issue is completed or canceled", c.noteOnClosed) { on in Task { await ui.update(app, ["note_on_closed": on]) } }
                }
                group("Customer attributes").id("integrations-salesforce-mapping")
                Text("Case mappings apply until an admin chooses a data source in Customers → Customer settings → Attributes. That choice takes precedence, including None.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText2)
                    .fixedSize(horizontal: false, vertical: true).padding(.horizontal, 14).padding(.bottom, 8)
                ForEach(SalesforceConfig.attributes, id: \.key) { a in
                    SettingsRow(label: a.title, detail: "Account field · \(a.kind)") {
                        Menu {
                            Button("Not mapped") { Task { await ui.map(app, a.key, to: nil) } }
                            Divider()
                            ForEach(c.fields(for: a.key)) { f in
                                Button { Task { await ui.map(app, a.key, to: f.name) } } label: {
                                    Text("\(f.label) (\(f.name))") + Text(c.mapping[a.key] == f.name ? "  ✓" : "")
                                }
                            }
                        } label: {
                            Chip { Text(c.mapping[a.key].map { name in c.accountFields.first { $0.name == name }?.label ?? name } ?? "Not mapped") }
                        }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                    }
                }
                .disabled(app.workspace.customerSettings?.usesCaseMapping == false)
                if let e = c.liveError {
                    Text("Salesforce could not be read: \(e)").font(.inter(12)).foregroundStyle(Color.cText3)
                        .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 14).padding(.vertical, 8)
                }
            }
            if let e = ui.error {
                Text(e).font(.inter(12)).foregroundStyle(Color.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 14).padding(.vertical, 10)
                    .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
            }
        }
        .task { await ui.load(app) }
    }

    private func toggle(_ label: String, _ on: Bool, _ set: @escaping (Bool) -> Void) -> some View {
        Toggle(label, isOn: Binding(get: { on }, set: set)).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
    }

    @ViewBuilder private func group(_ title: String) -> some View {
        Text(title.uppercased()).font(.inter(11, .semibold)).foregroundStyle(Color.cText3)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 14).padding(.top, 12).padding(.bottom, 4)
            .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
    }
}
