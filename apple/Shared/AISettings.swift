import SwiftUI
import TangentKit

/// Settings › AI and Settings › Usage share one model, so automation drives the same calls the
/// buttons do. Server side: `server/src/ai/`.
@MainActor @Observable
final class AIGatewayModel {
    static let shared = AIGatewayModel()

    var settings = AISettingsSnapshot()
    var error: String?
    var busy = false
    /// Result of the last Test press, per connection id ("draft" for the form).
    var tests: [String: AITestResult] = [:]

    /// The connection form, inline in the Providers section: nil when closed.
    struct Draft: Equatable {
        var editing: String?  // connection id when editing
        var kind = "anthropic"
        var name = ""
        var baseURL = ""
        var region = ""
        var key = ""
        var defaultModel: String?
        var hasKey = false
    }
    var draft: Draft?

    // Usage page state.
    var range = "30d"
    var bucket = "day"
    var group = "actor"
    var metric = "spend"
    var report: UsageReport?
    var sessions: [UsageSession] = []
    var limits: SpendLimits?
    var openSession: AISessionDetail?
    var sessionError: String?
    /// People and automations ticked for a bulk limit change.
    var selectedPeople: Set<String> = []
    var selectedAutomations: Set<String> = []
    var bulkText = ""
    var csv: CSVFile?
    var scrollTarget: String?

    private func run(_ app: AppModel, _ what: String, _ body: (ServerConfig) async throws -> Void) async -> Bool {
        guard let config = app.sync.config else { error = "\(what): not connected to a server"; return false }
        busy = true; defer { busy = false }
        do { try await body(config); error = nil; return true }
        catch { self.error = "\(what): \((error as? Membership.Failure)?.message ?? error.localizedDescription)"; return false }
    }

    // MARK: AI settings

    func load(_ app: AppModel) async {
        _ = await run(app, "Couldn't load AI settings") { c in settings = try await AIGatewayAPI.settings(c) }
    }

    @discardableResult
    func setCodingModel(_ id: String, _ app: AppModel) async -> Bool {
        await run(app, "Couldn't change the model") { c in settings = try await AIGatewayAPI.setCodingModel(c, id) }
    }

    func startConnecting(kind: String) {
        draft = Draft(kind: kind, name: "")
        tests["draft"] = nil
    }

    func startEditing(_ p: AIProvider) {
        draft = Draft(editing: p.id, kind: p.kind, name: p.name, baseURL: p.baseUrl ?? "", region: p.region ?? "", key: "", defaultModel: p.defaultModel, hasKey: p.hasKey)
        tests["draft"] = nil
    }

    private func body(_ d: Draft) -> Data {
        AIGatewayAPI.json(bodyDict(d))
    }

    private func bodyDict(_ d: Draft) -> [String: Any] {
        AIRules.providerBody(kind: d.kind, name: d.name, baseURL: d.baseURL, region: d.region, key: d.key, defaultModel: d.defaultModel, forUpdate: d.editing != nil)
    }

    @discardableResult
    func testDraft(_ app: AppModel) async -> Bool {
        guard let d = draft else { return false }
        let saved = d.editing.flatMap { id in settings.providers.first { $0.id == id } }
        let plan = AIRules.draftTestPlan(editing: d.editing, kind: d.kind, baseURL: d.baseURL, region: d.region, key: d.key, saved: saved)
        // Nothing changed but the key is left empty: test the saved connection as it stands,
        // and show the result on its row too.
        if let id = plan.savedId {
            let ok = await test(id, app, into: "draft")
            for slot in AIRules.testSlots(plan: plan) where slot != "draft" { tests[slot] = tests["draft"] }
            return ok
        }
        // A new address with the key left empty: the saved key is reused (`provider_id`); a
        // server that can't do that yet says so, and the form asks to retype the key.
        let b = AIGatewayAPI.json(AIRules.draftTestBody(kind: d.kind, name: d.name, baseURL: d.baseURL, region: d.region, key: d.key, model: d.defaultModel, plan: plan))
        let ok = await run(app, "Couldn't test the connection") { c in tests["draft"] = try await AIGatewayAPI.testDraft(c, b) }
        if !ok, let e = error, let note = AIRules.draftTestRefused(e, plan: plan) {
            tests["draft"] = note
            error = nil
        }
        return ok
    }

    @discardableResult
    func saveDraft(_ app: AppModel) async -> Bool {
        guard let d = draft else { return false }
        let b = body(d)
        let ok = await run(app, "Couldn't save the connection") { c in
            if let id = d.editing { try await AIGatewayAPI.updateProvider(c, id: id, b) } else { try await AIGatewayAPI.createProvider(c, b) }
        }
        if ok {
            if let id = d.editing { tests[id] = AIRules.rowResultAfterSave(draftResult: tests["draft"]) }
            draft = nil
            await load(app)
        }
        return ok
    }

    @discardableResult
    func test(_ id: String, _ app: AppModel, into slot: String? = nil) async -> Bool {
        let ok = await run(app, "Couldn't test the connection") { c in tests[slot ?? id] = try await AIGatewayAPI.testProvider(c, id: id) }
        await load(app)
        return ok
    }

    @discardableResult
    func setEnabled(_ p: AIProvider, _ on: Bool, _ app: AppModel) async -> Bool {
        let ok = await run(app, "Couldn't change the connection") { c in try await AIGatewayAPI.updateProvider(c, id: p.id, AIGatewayAPI.json(["enabled": on])) }
        if ok { await load(app) }
        return ok
    }

    @discardableResult
    func remove(_ p: AIProvider, _ app: AppModel) async -> Bool {
        let ok = await run(app, "Couldn't remove the connection") { c in try await AIGatewayAPI.deleteProvider(c, id: p.id) }
        if ok { if draft?.editing == p.id { draft = nil }; await load(app) }
        return ok
    }

    @discardableResult
    func setModelEnabled(_ id: String, _ on: Bool, _ app: AppModel) async -> Bool {
        let ok = await run(app, "Couldn't change the model") { c in try await AIGatewayAPI.setModel(c, id: id, enabled: on) }
        if ok { await load(app) }
        return ok
    }

    // MARK: Usage and limits

    var tz: TimeZone { TimeZone(identifier: limits?.reset.timeZone ?? "UTC") ?? .gmt }

    func query(kind: String? = nil) -> String {
        let r = AIRules.range(range, tz: tz)
        return AIRules.usageQuery(from: r.from, to: r.to, bucket: bucket, group: group, kind: kind)
    }

    func loadUsage(_ app: AppModel) async {
        // Billing is the owner's (MEM-07): nobody else keeps an owner's earlier report on screen.
        guard MemberRules.holdsBilling(app.workspace.me) else {
            report = nil; sessions = []; limits = nil
            error = "Only workspace owners see usage and spend limits."
            return
        }
        _ = await run(app, "Couldn't load usage") { c in
            limits = try await AIGatewayAPI.limits(c)
            let q = query()
            report = try await AIGatewayAPI.usage(c, query: q)
            sessions = try await AIGatewayAPI.sessions(c, query: q)
        }
    }

    /// The CSV for the current filters (`grouped` or `sessions`).
    func export(_ kind: String, _ app: AppModel) async -> Data? {
        var data: Data?
        _ = await run(app, "Couldn't export usage") { c in data = try await AIGatewayAPI.exportCSV(c, query: query(kind: kind)) }
        return data
    }

    @discardableResult
    func putLimits(_ body: [String: Any], _ app: AppModel) async -> Bool {
        let data = AIGatewayAPI.json(body)
        return await run(app, "Couldn't save the limit") { c in limits = try await AIGatewayAPI.putLimits(c, data) }
    }

    /// A limit field: dollars, or empty for no limit.
    @discardableResult
    func setLimit(_ key: String, text: String, _ app: AppModel) async -> Bool {
        guard let parsed = AIRules.parseDollars(text) else { error = "Enter an amount in dollars, or leave it empty for no limit"; return false }
        return await putLimits([key: parsed.map { NSNumber(value: $0) } ?? NSNull()], app)
    }

    @discardableResult
    func setReset(_ patch: [String: Any], _ app: AppModel) async -> Bool {
        await putLimits(["reset": patch], app)
    }

    /// Apply the bulk field to the ticked people or automations; `clear` returns them to the default.
    @discardableResult
    func applyBulk(scope: String, clear: Bool, _ app: AppModel) async -> Bool {
        let ids = Array(scope == "person" ? selectedPeople : selectedAutomations).sorted()
        guard !ids.isEmpty else { error = "Tick the people or automations to change first"; return false }
        var limit: Int64?
        if !clear {
            guard let parsed = AIRules.parseDollars(bulkText) else { error = "Enter an amount in dollars, or leave it empty for no limit"; return false }
            limit = parsed
        }
        let data = AIGatewayAPI.json(AIRules.overrideBody(scope: scope, ids: ids, limitMicros: limit, clear: clear))
        let ok = await run(app, "Couldn't change the limits") { c in
            limits = try await AIGatewayAPI.putOverrides(c, data)
        }
        if ok { if scope == "person" { selectedPeople = [] } else { selectedAutomations = [] }; bulkText = "" }
        return ok
    }

    func openSessionDetail(_ id: String, _ app: AppModel) async {
        sessionError = nil
        _ = await run(app, "Couldn't load the session") { c in openSession = try await AIGatewayAPI.sessionDetail(c, id: id) }
    }

    /// Run a session again (or reply to it). A spend limit that still holds shows its message.
    @discardableResult
    func runSession(_ id: String, prompt: String?, _ app: AppModel) async -> Bool {
        guard let config = app.sync.config else { return false }
        do {
            try await AIGatewayAPI.runSession(config, id: id, prompt: prompt)
            sessionError = nil
        } catch {
            sessionError = (error as? Membership.Failure)?.message ?? error.localizedDescription
        }
        if let c = app.sync.config { openSession = try? await AIGatewayAPI.sessionDetail(c, id: id) }
        await loadUsage(app)
        return sessionError == nil
    }
}

/// A CSV ready to save.
struct CSVFile: Identifiable {
    let id = UUID()
    let name: String
    let data: Data
}

// MARK: Settings › AI

struct AISettingsPage: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openSettings) private var openSettings

    var body: some View {
        if app.workspace.me?.isAdmin == true {
            adminSettings
        } else if app.workspace.me?.isGuest == false {
            VStack(alignment: .leading, spacing: 0) {
                Text("AI").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 20)
                CodingEnvironmentsSection().id("environments")
            }
        }
    }

    private var adminSettings: some View {
        let model = AIGatewayModel.shared
        let s = model.settings
        return VStack(alignment: .leading, spacing: 0) {
            Text("AI").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
            Text("Connect the model accounts agents use, pick the model for coding work, and control which models people can choose. Usage and spend limits are in Usage.")
                .font(.inter(13)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true).padding(.bottom, 24)
            if let e = model.error { Text(e).font(.inter(12)).foregroundStyle(Color.red).padding(.bottom, 16) }

            SettingsSection(title: "Coding model", detail: "The model agents use for coding work in this workspace. Changes apply to sessions that start afterwards; running sessions keep their model.") {
                SettingsRow(label: "Model") { modelMenu(s) }
                SettingsRow(label: "New sessions run on", last: true) {
                    // One line beside its label (it wrapped to two right-aligned lines at 340 pt),
                    // pointing to Providers below rather than to the page it is on.
                    Text(AIRules.routeNoteOnAIPage(AIRules.routeSummary(s))).font(.inter(12.5)).foregroundStyle(s.resolved.ok ? Color.cText2 : Color.red)
                        .lineLimit(2).multilineTextAlignment(.trailing).frame(maxWidth: .infinity, alignment: .trailing)
                }
            }
            .id("model")

            CodingAccessSection().id("coding-access")

            CodingEnvironmentsSection().id("environments")

            SettingsSection(title: "Providers", detail: "Bill model usage to your own accounts. Keys are stored encrypted on the server and are never shown again. One connection serves each model family; without one, the server's default provider is used if the operator set one.") {
                ForEach(Array(AIRules.families.enumerated()), id: \.element.id) { i, fam in
                    familyRows(fam.id, title: fam.title, s: s, last: i == AIRules.families.count - 1 && model.draft == nil)
                }
                if let d = model.draft { ProviderForm(draft: d) }
            }
            .id("providers")

            SettingsSection(title: "Open-weight models", detail: "Open-weight models run on your own OpenAI-compatible server. They stay off until an admin turns them on; then people can pick them for coding runs.") {
                let open = s.models.filter(\.openWeight)
                ForEach(Array(open.enumerated()), id: \.element.id) { i, m in
                    SettingsRow(label: m.label, detail: "\(m.id) · \(price(m))", last: i == open.count - 1) {
                        Toggle(m.label, isOn: Binding(get: { m.enabled }, set: { on in Task { await model.setModelEnabled(m.id, on, app) } }))
                            .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                    }
                }
            }
            .id("open-weight")

            TriageSuggestionsWorkspaceSection()  // TriageSuggestionViews.swift (AI-46, AI-48)

            if MemberRules.holdsBilling(app.workspace.me) {  // billing is the owner's (MEM-07)
            SettingsSection(title: "Usage and limits", detail: "See what agents spend, export it, and cap spend per workspace, person and automation.") {
                SettingsRow(label: "Usage", last: true) { BarButton(title: "Open") { if let openSettings { openSettings(.usage) } else { app.go(.settings(.usage)) } }.fixedSize() }
            }
            }
        }
        .task { await model.load(app) }
    }

    private func price(_ m: AIModel) -> String {
        String(format: "$%.2f in / $%.2f out per million tokens", m.inputPerMtok, m.outputPerMtok)
    }

    private func modelMenu(_ s: AISettingsSnapshot) -> some View {
        let model = AIGatewayModel.shared
        let options = AIRules.selectableModels(s)
        return Menu {
            Button("Auto") { Task { await model.setCodingModel("auto", app) } }
            ForEach(AIRules.families, id: \.id) { fam in
                let inFam = options.filter { $0.family == fam.id }
                if !inFam.isEmpty {
                    Section(fam.title) {
                        ForEach(inFam) { m in Button(m.label) { Task { await model.setCodingModel(m.id, app) } } }
                    }
                }
            }
        } label: {
            Chip {
                Glyph(name: "hexagon", size: 13)
                Text(AIRules.choiceLabel(s))
                Glyph(name: "chevron-down", size: 11).foregroundStyle(Color.cText3)
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }

    @ViewBuilder
    private func familyRows(_ family: String, title: String, s: AISettingsSnapshot, last: Bool) -> some View {
        let model = AIGatewayModel.shared
        let conns = s.providers.filter { $0.family == family }
        let source = s.families.first { $0.family == family }?.source ?? "none"
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    Text(familyStatus(source, conns: conns, s: s)).font(.inter(12)).foregroundStyle(Color.cText3)
                }
                Spacer()
                Menu {
                    ForEach(s.kinds.filter { $0.family == family }, id: \.kind) { k in
                        Button(k.label) { model.startConnecting(kind: k.kind) }
                    }
                } label: { Chip { Glyph(name: "plus", size: 12); Text("Connect") } }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            .padding(.horizontal, 14).frame(minHeight: 52)
            ForEach(conns) { p in connectionRow(p) }
        }
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }

    private func familyStatus(_ source: String, conns: [AIProvider], s: AISettingsSnapshot) -> String {
        switch source {
        case "connection": return "Billed to your connection"
        case "server": return "Uses the server's default provider (\(s.serverDefault?.kindLabel ?? "set by the operator"))"
        default: return conns.isEmpty ? "Not connected" : "No connection switched on"
        }
    }

    private func connectionRow(_ p: AIProvider) -> some View {
        let model = AIGatewayModel.shared
        let result = model.tests[p.id]
        return HStack(alignment: .top, spacing: 10) {
            Circle().fill(p.enabled ? (p.lastTestOk == false ? Color.red : Color.green) : Color.cText3.opacity(0.5)).frame(width: 7, height: 7).padding(.top, 6)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(p.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    Text(p.kindLabel).font(.inter(11.5)).foregroundStyle(Color.cText3)
                    if !p.enabled { Text("Off").font(.inter(11, .medium)).foregroundStyle(Color.cText3).padding(.horizontal, 5).background(Color.cHover, in: Capsule()) }
                }
                Text([p.baseUrl, p.region.map { "Region \($0)" }, p.hasKey ? "Key saved" : "No key", p.defaultModel.map { "Default model \($0)" }].compactMap { $0 }.joined(separator: " · "))
                    .font(.inter(12)).foregroundStyle(Color.cText3)
                Text(result.map(testLine) ?? AIRules.testStatus(p))
                    .font(.inter(12)).foregroundStyle((result?.ok ?? p.lastTestOk) == false ? Color.red : Color.cText2)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            BarButton(title: "Test") { Task { await model.test(p.id, app) } }.fixedSize()
            Menu {
                Button("Edit…") { model.startEditing(p) }
                Button(p.enabled ? "Switch off (use server default)" : "Switch on") { Task { await model.setEnabled(p, !p.enabled, app) } }
                Divider()
                Button("Remove", role: .destructive) { Task { await model.remove(p, app) } }
            } label: { Chip { Glyph(name: "ellipsis", size: 13) } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
        .padding(.horizontal, 14).padding(.vertical, 10).padding(.leading, 8)
        .background(Color.cPanel.opacity(0.5))
    }
}

func testLine(_ r: AITestResult) -> String {
    if r.ok { return "Connection works · \(r.model ?? "model") answered in \(r.latencyMs ?? 0) ms" }
    return "Test failed: \(r.message ?? "unknown error")"
}

/// The inline connection form (new or edit).
struct ProviderForm: View {
    @Environment(AppModel.self) private var app
    let draft: AIGatewayModel.Draft

    var body: some View {
        let model = AIGatewayModel.shared
        let f = AIRules.fields(draft.kind)
        let s = model.settings
        let family = model.settings.kinds.first { $0.kind == draft.kind }?.family ?? "anthropic"
        let canSave = AIRules.canSave(kind: draft.kind, baseURL: draft.baseURL, region: draft.region, key: draft.key, editingWithKey: draft.editing != nil && draft.hasKey)
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(draft.editing == nil ? "Connect \(s.kinds.first { $0.kind == draft.kind }?.label ?? draft.kind)" : "Edit \(draft.name)")
                    .font(.inter(13, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                Button { model.draft = nil } label: { Glyph(name: "x", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
            }
            Text(f.note).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            field("Name", text: binding(\.name), placeholder: s.kinds.first { $0.kind == draft.kind }?.label ?? "")
            field(f.baseURLRequired ? "Address" : "Address (optional)", text: binding(\.baseURL), placeholder: f.baseURLPlaceholder)
            if f.region { field("Region", text: binding(\.region), placeholder: "us-east-1") }
            HStack(spacing: 10) {
                Text(f.keyRequired ? "API key" : "API key (optional)").font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 130, alignment: .leading)
                SecureField(draft.hasKey ? "Saved. Leave empty to keep it" : f.keyPlaceholder, text: binding(\.key))
                    .textFieldStyle(.plain).font(.inter(13)).padding(.horizontal, 9).frame(height: 28)
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            HStack(spacing: 10) {
                Text("Default model").font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 130, alignment: .leading)
                Menu {
                    Button("Recommended") { model.draft?.defaultModel = nil }
                    ForEach(s.models.filter { $0.family == family }) { m in Button(m.label) { model.draft?.defaultModel = m.id } }
                } label: {
                    Chip { Text(draft.defaultModel.flatMap { id in s.models.first { $0.id == id }?.label ?? id } ?? "Recommended"); Glyph(name: "chevron-down", size: 11) }
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            if let r = model.tests["draft"] {
                Text(testLine(r)).font(.inter(12)).foregroundStyle(r.ok ? Color.green : Color.red).fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Text("Saving applies to new sessions only.").font(.inter(12)).foregroundStyle(Color.cText3)
                Spacer()
                BarButton(title: "Test connection") { Task { await model.testDraft(app) } }.fixedSize().disabled(!canSave)
                BarButton(title: draft.editing == nil ? "Connect" : "Save", prominent: true) { Task { await model.saveDraft(app) } }
                    .fixedSize().disabled(!canSave)
            }
        }
        .padding(14)
        .background(Color.cPanel)
        .overlay(alignment: .top) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }

    private func binding(_ path: WritableKeyPath<AIGatewayModel.Draft, String>) -> Binding<String> {
        Binding(get: { AIGatewayModel.shared.draft?[keyPath: path] ?? "" }, set: { AIGatewayModel.shared.draft?[keyPath: path] = $0 })
    }

    private func field(_ label: String, text: Binding<String>, placeholder: String) -> some View {
        HStack(spacing: 10) {
            Text(label).font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 130, alignment: .leading)
            TextField(placeholder, text: text)
                .textFieldStyle(.plain).font(.inter(13)).padding(.horizontal, 9).frame(height: 28)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
        }
    }
}
