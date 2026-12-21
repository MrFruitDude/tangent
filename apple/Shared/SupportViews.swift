import SwiftUI
import TangentKit
import UniformTypeIdentifiers
#if os(macOS)
import AppKit
#endif

/// The support connectors' state for Settings › Integrations (INT-46 to INT-59). Shared so the
/// automation verbs and the sections drive the same calls.
@MainActor @Observable
final class SupportUI {
    static let shared = SupportUI()
    var states: [SupportProvider: SupportState] = [:]
    var errors: [SupportProvider: String] = [:]
    var busy: Set<SupportProvider> = []

    func load(_ app: AppModel, _ p: SupportProvider) async {
        await run(p) { try await app.sync.supportState(p) }
    }

    func connect(_ app: AppModel, _ p: SupportProvider, credentials: [String: String], apiURL: String? = nil) async {
        await run(p) { try await app.sync.supportConnect(p, credentials: credentials, apiURL: apiURL) }
    }

    /// The last package saved, for the automation readout: (path, bytes, files).
    var savedPackage: (path: String, bytes: Int, files: [String])?

    /// Download the Zendesk app package and write it to `url`.
    func savePackage(_ app: AppModel, to url: URL) async {
        do {
            let zip = try await app.sync.supportAppPackage()
            try zip.write(to: url, options: .atomic)
            savedPackage = (url.path, zip.count, SupportPackage.entries(zip))
            errors[.zendesk] = nil
        } catch { errors[.zendesk] = error.localizedDescription }
    }

    /// "Download package…": where to save it (a save sheet on the Mac; the Downloads folder elsewhere).
    func downloadPackage(_ app: AppModel) {
        let name = "tangent-zendesk-app.zip"
        #if os(macOS)
        let panel = NSSavePanel()
        panel.nameFieldStringValue = name
        panel.allowedContentTypes = [.zip]
        let done: (NSApplication.ModalResponse) -> Void = { r in
            guard r == .OK, let url = panel.url else { return }
            Task { await self.savePackage(app, to: url) }
        }
        if let window = NSApp.keyWindow ?? NSApp.mainWindow { panel.beginSheetModal(for: window, completionHandler: done) } else { panel.begin(completionHandler: done) }
        #else
        let dir = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
        Task { await savePackage(app, to: dir.appendingPathComponent(name)) }
        #endif
    }

    func disconnect(_ app: AppModel, _ p: SupportProvider) async {
        await run(p) { try await app.sync.supportDisconnect(p) }
    }

    func update(_ app: AppModel, _ p: SupportProvider, _ patch: [String: Any]) async {
        await run(p) { try await app.sync.supportUpdate(p, patch) }
    }

    func set(_ app: AppModel, _ p: SupportProvider, _ path: WritableKeyPath<SupportSettings, Bool>, _ on: Bool) async {
        // Show the switch moved at once; the answer replaces it.
        states[p]?.settings[keyPath: path] = on
        await update(app, p, [SupportSettings.key(path): on])
    }

    func toggleTemplate(_ app: AppModel, _ p: SupportProvider, _ id: String) async {
        guard let s = states[p] else { return }
        guard let ids = SupportRules.toggling(id, in: s.settings.templateIds, max: s.maxTemplates) else {
            errors[p] = "Pick at most \(s.maxTemplates) templates."
            return
        }
        await update(app, p, ["template_ids": ids])
    }

    private func run(_ p: SupportProvider, _ work: () async throws -> SupportState) async {
        busy.insert(p)
        defer { busy.remove(p) }
        do { states[p] = try await work(); errors[p] = nil } catch { errors[p] = error.localizedDescription }
    }
}

/// Settings › Integrations › Zendesk, Intercom and Front.
struct SupportSettingsSections: View {
    var body: some View {
        // Spelled out rather than a ForEach: Settings scrolls to a section by its id, and an id
        // set inside a ForEach is not one the scroll reader can find.
        SupportSettingsSection(provider: .zendesk).id("integrations-zendesk")
        SupportSettingsSection(provider: .intercom).id("integrations-intercom")
        SupportSettingsSection(provider: .front).id("integrations-front")
        SupportSettingsSection(provider: .salesforce).id("integrations-salesforce")
    }
}

struct SupportSettingsSection: View {
    let provider: SupportProvider
    @Environment(AppModel.self) private var app
    @State private var fields: [String: String] = [:]
    @State private var notes = ""
    private var ui: SupportUI { SupportUI.shared }

    var body: some View {
        let mayManage = SupportRules.mayManage(me: app.workspace.me, permissions: app.memberAdmin.permissions)
        let noun = provider.noun
        SettingsSection(title: provider.name, detail: provider.detail) {
            if !mayManage {
                SettingsRow(label: "Managed by workspace admins", detail: "Ask someone who manages integrations to connect \(provider.name).", last: true) { EmptyView() }
            } else if let s = ui.states[provider], s.connected {
                SettingsRow(label: s.account ?? provider.name, detail: s.summary) {
                    Button("Disconnect", role: .destructive) { Task { await ui.disconnect(app, provider) } }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                }
                setupRows(s)
                if provider == .salesforce {
                    // Salesforce's own settings: restricted search, reopening to a chosen case
                    // status, notes, and the Account → customer mapping (SalesforceViews.swift).
                    SalesforceSettingsRows()
                } else {
                group("Reopen the \(noun)")
                toggle("When the issue is completed", \.reopenOnCompleted, s)
                toggle("When the issue is canceled", \.reopenOnCanceled, s)
                toggle("When the issue gets a comment", \.reopenOnComment, s, detail: "Reopening always adds an internal note saying why.")
                group("Internal notes")
                toggle("When an issue is filed from the \(noun)", \.noteOnCreated, s)
                toggle("When the issue is completed or canceled", \.noteOnClosed, s)
                toggle("On every status change", \.noteOnStatus, s)
                toggle("For each new comment", \.noteOnComment, s)
                }
                if provider != .front && provider != .salesforce {
                group("AI drafting").id("integrations-\(provider.rawValue)-ai")
                toggle("Draft issues with AI", \.aiDrafting, s, detail: "The sidebar offers drafts written from the whole \(noun): one or more issues, each with a customer request.")
                }
                if provider != .front, provider != .salesforce, s.settings.aiDrafting {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Routing notes").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                        Text("Guidance the model reads every time: which team owns what, examples, templates to use.").font(.inter(12)).foregroundStyle(Color.cText3)
                        TextEditor(text: $notes).font(.inter(13)).scrollContentBackground(.hidden).frame(height: 64).padding(6)
                            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        HStack {
                            Spacer()
                            BarButton(title: "Save notes") { Task { await ui.update(app, provider, ["routing_notes": notes]) } }
                                .fixedSize().disabled(notes == s.settings.routingNotes)
                        }
                    }
                    .padding(.horizontal, 14).padding(.vertical, 10)
                    .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
                }
                if provider.supportsTemplates {
                    group("Templates").id("integrations-\(provider.rawValue)-templates")
                    SettingsRow(label: s.templatesLine, detail: picked(s), last: true) {
                        Menu {
                            ForEach(s.templates) { t in
                                Button { Task { await ui.toggleTemplate(app, provider, t.id) } } label: {
                                    Text(t.name + (t.teamKey.map { " · \($0)" } ?? "")) + Text(s.settings.templateIds.contains(t.id) ? "  ✓" : "")
                                }
                            }
                        } label: { Chip { Text("Choose") } }
                            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                            .disabled(s.templates.isEmpty)
                    }
                }
            } else {
                ForEach(Array(provider.fields.enumerated()), id: \.offset) { i, f in
                    SettingsRow(label: f.label, detail: f.prompt, last: i == provider.fields.count - 1) {
                        HStack(spacing: 6) {
                            field(f)
                            if i == provider.fields.count - 1 {
                                let ready = provider.fields.allSatisfy { $0.optional || !(fields[$0.key] ?? "").isEmpty }
                                BarButton(title: ui.busy.contains(provider) ? "Connecting…" : "Connect", prominent: true) {
                                    Task { await ui.connect(app, provider, credentials: fields); if ui.errors[provider] == nil { fields = [:] } }
                                }
                                .fixedSize().disabled(!ready || ui.busy.contains(provider))
                            }
                        }
                    }
                }
            }
            if mayManage, let e = ui.errors[provider] {
                Text(e).font(.inter(12)).foregroundStyle(Color.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 14).padding(.vertical, 10)
                    .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
            }
        }
        .task(id: mayManage) { if mayManage { await ui.load(app, provider) } }
        .onChange(of: ui.states[provider]?.settings.routingNotes) { _, n in notes = n ?? "" }
    }

    /// Where the vendor's app is set up: Zendesk's package, Intercom's inbox app URLs, Front's
    /// sidebar plugin address.
    @ViewBuilder private func setupRows(_ s: SupportState) -> some View {
        switch provider {
        case .zendesk:
            SettingsRow(label: "Zendesk app", detail: "Upload the package in Zendesk under Admin Center › Apps and integrations › Zendesk Support apps › Upload private app, and enter the shared secret saved here. Each agent signs in to Tangent from the ticket sidebar, so issues are filed in their name.") {
                BarButton(title: "Download package…") { ui.downloadPackage(app) }.fixedSize()
            }
        case .intercom:
            if let u = s.initializeURL {
                SettingsRow(label: "Initialize URL", detail: "In Intercom's Developer Hub, add an inbox app (Canvas Kit) with these two URLs. Teammates with a Tangent account file in their own name; anyone else files as Intercom, in public teams only.") { address(u) }
            }
            if let u = s.submitURL {
                SettingsRow(label: "Submit URL", detail: "Intercom calls it when a teammate uses the app in a conversation.") { address(u) }
            }
        case .salesforce:
            SettingsRow(label: "Case component", detail: "Deploy the Tangent component from integrations/salesforce to your org, add it to the case page in Lightning App Builder, and give people the Tangent Admin, Tangent Create Issues or Tangent Link Only permission set. Enter the shared secret saved here in the component's settings.") {
                address(s.componentURL ?? "")
            }
        case .front:
            if let u = s.pluginURL {
                SettingsRow(label: "Sidebar plugin", detail: "In Front under Settings › Developers, add a sidebar plugin with this address. Front teammates sign in with their own Tangent account (the same email as in Front).") { address(u) }
            }
        }
    }

    private func address(_ text: String) -> some View {
        HStack(spacing: 6) {
            Text(text).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).lineLimit(1).truncationMode(.middle).textSelection(.enabled)
            Button { app.copy(text) } label: { Glyph(name: "copy", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain).help("Copy")
        }
        .padding(.horizontal, 9).frame(width: 280, height: 28, alignment: .leading)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func picked(_ s: SupportState) -> String {
        let names = s.settings.templateIds.compactMap { id in s.templates.first { $0.id == id }?.name }
        return names.isEmpty ? "Agents pick from these in the issue form; a template fills the issue's properties." : names.joined(separator: ", ")
    }

    @ViewBuilder private func group(_ title: String) -> some View {
        Text(title.uppercased()).font(.inter(11, .semibold)).foregroundStyle(Color.cText3)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 14).padding(.top, 12).padding(.bottom, 4)
            .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
    }

    @ViewBuilder private func toggle(_ label: String, _ path: WritableKeyPath<SupportSettings, Bool>, _ s: SupportState, detail: String? = nil) -> some View {
        SettingsRow(label: label, detail: detail) {
            Toggle(label, isOn: Binding(get: { s.settings[keyPath: path] }, set: { on in Task { await ui.set(app, provider, path, on) } }))
                .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
        }
    }

    @ViewBuilder private func field(_ f: SupportProvider.Field) -> some View {
        let binding = Binding(get: { fields[f.key] ?? "" }, set: { fields[f.key] = $0 })
        Group {
            if f.secure { SecureField(f.label, text: binding) } else { TextField(f.label, text: binding) }
        }
        .textFieldStyle(.plain).font(.inter(13))
        .padding(.horizontal, 9).frame(width: 200, height: 28)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}
