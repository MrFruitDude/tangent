import SwiftUI
import TangentKit

/// Settings › API › Webhooks (API-16, API-36, API-37): the list, a webhook's details (URL,
/// signing secret with Rotate, resource types, recent failures, on/off, Delete) and the New
/// webhook form. Lives on `APIAccessModel.webhooks` so automation drives the same calls.
@MainActor @Observable
final class WebhooksModel {
    var hooks: [Webhook] = []
    var error: String?
    var busy = false
    /// The webhook whose details are open.
    var openId: String?
    /// A just-rotated secret, shown until the page closes: (webhook id, secret).
    var rotated: (id: String, secret: String)?
    var confirmDelete: Webhook?
    // The New webhook form.
    var formOpen = false
    var label = ""
    var url = ""
    var teamId: String?
    var types: Set<String> = ["Issue"]

    func reset() {
        hooks = []; error = nil; openId = nil; rotated = nil; confirmDelete = nil
        resetForm()
    }

    func resetForm() { formOpen = false; label = ""; url = ""; teamId = nil; types = ["Issue"] }

    var open: Webhook? { hooks.first { $0.id == openId } }
    var formProblem: String? { WebhookRules.problem(label: label, url: url, types: types, teamId: teamId, existing: hooks) }

    private func run(_ app: AppModel, _ what: String, _ body: (ServerConfig) async throws -> Void) async -> Bool {
        guard let config = app.sync.config else { return false }
        busy = true; defer { busy = false }
        do { try await body(config); error = nil; return true }
        catch { self.error = "\(what): \((error as? Membership.Failure)?.message ?? error.localizedDescription)"; return false }
    }

    func load(_ app: AppModel) async {
        guard app.workspace.me?.isAdmin == true else { hooks = []; return }
        _ = await run(app, "Couldn't load webhooks") { c in hooks = try await WebhooksAPI.list(c) }
    }

    @discardableResult
    func create(_ app: AppModel) async -> Webhook? {
        if let p = formProblem { error = p; return nil }
        var made: Webhook?
        let (label, url, types, teamId) = (label, url, types, teamId)
        if await run(app, "Couldn't create the webhook", { c in
            made = try await WebhooksAPI.create(c, input: WebhookRules.createInput(label: label, url: url, types: types, teamId: teamId))
        }) {
            resetForm()
            await load(app)
            openId = made?.id
        }
        return made
    }

    @discardableResult
    func setEnabled(_ hook: Webhook, _ on: Bool, _ app: AppModel) async -> Bool {
        let ok = await run(app, on ? "Couldn't turn the webhook on" : "Couldn't turn the webhook off") { c in _ = try await WebhooksAPI.update(c, id: hook.id, input: ["enabled": on]) }
        if ok { await load(app) }
        return ok
    }

    @discardableResult
    func setTypes(_ hook: Webhook, _ types: [String], _ app: AppModel) async -> Bool {
        let ordered = WebhookRules.resourceTypes.map(\.key).filter(types.contains)
        guard !ordered.isEmpty else { error = "Pick at least one resource type"; return false }
        let ok = await run(app, "Couldn't save the resource types") { c in _ = try await WebhooksAPI.update(c, id: hook.id, input: ["resourceTypes": ordered]) }
        if ok { await load(app) }
        return ok
    }

    /// Change the label or URL (`fields` is `label` and/or `url`).
    @discardableResult
    func update(_ hook: Webhook, _ fields: [String: String], _ app: AppModel) async -> Bool {
        let ok = await run(app, "Couldn't save the webhook") { c in _ = try await WebhooksAPI.update(c, id: hook.id, input: fields) }
        if ok { await load(app) }
        return ok
    }

    @discardableResult
    func rotate(_ hook: Webhook, _ app: AppModel) async -> Bool {
        var secret = ""
        let ok = await run(app, "Couldn't rotate the signing secret") { c in secret = try await WebhooksAPI.rotateSecret(c, id: hook.id) }
        if ok { rotated = (hook.id, secret); await load(app) }
        return ok
    }

    @discardableResult
    func delete(_ hook: Webhook, _ app: AppModel) async -> Bool {
        let ok = await run(app, "Couldn't delete the webhook") { c in try await WebhooksAPI.delete(c, id: hook.id) }
        if ok { if openId == hook.id { openId = nil }; confirmDelete = nil; await load(app) }
        return ok
    }
}

/// The Webhooks section of Settings › API (admins).
struct WebhooksSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let model = app.apiAccess.webhooks
        @Bindable var bound = model
        SettingsSection(title: "Webhooks", detail: "Tangent sends a signed POST to your URL when data changes. Scope one to a team or to all public teams. Up to \(WebhookRules.perTeam) per team and \(WebhookRules.perWorkspace) in the workspace.") {
            if model.hooks.isEmpty && !model.formOpen {
                SettingsRow(label: "No webhooks", detail: "Create one to send changes to your own service.") { EmptyView() }
            }
            ForEach(model.hooks) { h in
                row(h, model)
                if model.openId == h.id { details(h, model) }
            }
            if let e = model.error { Text(e).font(.inter(12)).foregroundStyle(Color.red).padding(.horizontal, 14).padding(.vertical, 8).frame(maxWidth: .infinity, alignment: .leading) }
            if model.formOpen {
                form(model).id("webhook-form")
            } else {
                SettingsRow(label: "New webhook", last: true) {
                    BarButton(title: "New webhook", glyph: "plus") { model.formOpen = true; model.error = nil }.fixedSize()
                }
            }
        }
        .confirmationDialog("Delete the webhook \u{201C}\(model.confirmDelete?.title ?? "")\u{201D}?", isPresented: Binding(get: { bound.confirmDelete != nil }, set: { if !$0 { bound.confirmDelete = nil } })) {
            Button("Delete webhook", role: .destructive) { if let h = model.confirmDelete { Task { await model.delete(h, app) } } }
        } message: { Text("Deliveries stop at once. This can't be undone.") }
        .task { await model.load(app) }
    }

    private func row(_ h: Webhook, _ model: WebhooksModel) -> some View {
        Button {
            model.openId = model.openId == h.id ? nil : h.id
        } label: {
            HStack(spacing: 10) {
                Glyph(name: model.openId == h.id ? "chevron-down" : "chevron-right", size: 12).foregroundStyle(Color.cText3)
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text(h.title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                        if !h.enabled { badge("Disabled", Color.cText3) }
                        if let b = h.failureBadge { badge(b, Color.orange) }
                    }
                    Text("\(h.scope) · \(WebhookRules.summary(h.resourceTypes))").font(.inter(12)).foregroundStyle(Color.cText3)
                }
                Spacer(minLength: 12)
                Toggle("Enable \(h.title)", isOn: Binding(get: { h.enabled }, set: { on in Task { await model.setEnabled(h, on, app) } }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).rowText("Enable \(h.title)")
            }
            .padding(.horizontal, 14).padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .overlay(alignment: .bottom) { SettingsDivider() }
    }

    @ViewBuilder private func details(_ h: Webhook, _ model: WebhooksModel) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            SettingsRow(label: "Label", detail: "Shown in this list") {
                CommitField(placeholder: "Label", value: h.label ?? "", width: 260) { v in Task { await model.update(h, ["label": v], app) } }
            }
            SettingsRow(label: "URL", detail: "Where Tangent sends each POST") {
                CommitField(placeholder: "https://…", value: h.url ?? "", width: 260) { v in Task { await model.update(h, ["url": v], app) } }
            }
            SettingsRow(label: "Signing secret", detail: model.rotated?.id == h.id ? "New secret. Update your receiver now: the old one no longer verifies." : "Check each request's signature header against the body with this secret.") {
                HStack(spacing: 6) {
                    SecretField(text: model.rotated?.id == h.id ? model.rotated!.secret : (h.secret ?? ""))
                    BarButton(title: "Rotate") { Task { await model.rotate(h, app) } }.fixedSize().disabled(model.busy)
                }
            }
            SettingsRow(label: "Data change events", detail: WebhookRules.summary(h.resourceTypes)) {
                typesMenu(selected: Set(h.resourceTypes), team: h.team != nil) { types in Task { await model.setTypes(h, Array(types), app) } }
            }
            SettingsRow(label: "Team", detail: h.team == nil ? "Events from every public team, including ones made later" : "Events from this team only") {
                Text(h.scope).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            }
            if !h.enabled {
                SettingsRow(label: "Disabled", detail: "No deliveries are sent. Turning it back on starts the failure count over.") { EmptyView() }
            }
            failures(h)
            SettingsRow(label: "Delete webhook", detail: "Stops deliveries and removes it.", last: true) {
                Button("Delete", role: .destructive) { model.confirmDelete = h }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
            }
        }
        .padding(.leading, 22)
    }

    @ViewBuilder private func failures(_ h: Webhook) -> some View {
        if h.failures.isEmpty {
            SettingsRow(label: "Recent failures", detail: "None. Failed deliveries are retried after a minute, an hour and six hours.") { EmptyView() }
        } else {
            VStack(alignment: .leading, spacing: 6) {
                Text("Recent failures").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                ForEach(h.failures.prefix(10)) { f in
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(date(f.createdAt)).font(.inter(12)).foregroundStyle(Color.cText3).frame(width: 90, alignment: .leading)
                        Text(WebhookRules.failureLine(f)).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(2)
                    }
                }
                if h.failures.count > 10 { Text("and \(h.failures.count - 10) more").font(.inter(12)).foregroundStyle(Color.cText3) }
            }
            .padding(.horizontal, 14).padding(.vertical, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .overlay(alignment: .bottom) { SettingsDivider() }
        }
    }

    private func form(_ model: WebhooksModel) -> some View {
        @Bindable var model = model
        let ws = app.workspace
        return VStack(alignment: .leading, spacing: 10) {
            Text("New webhook").font(.inter(13, .medium)).foregroundStyle(Color.cText)
            field("Label", text: $model.label)
            field("URL, e.g. https://example.com/tangent", text: $model.url)
            HStack(spacing: 6) {
                Menu {
                    Button { model.teamId = nil } label: { Text("All public teams") + Text(model.teamId == nil ? "  ✓" : "") }
                    Divider()
                    ForEach(ws.allTeamsSorted.filter(\.isActive)) { t in
                        Button { model.teamId = t.id; model.types.subtract(WebhookRules.workspaceOnly) } label: { Text(t.name) + Text(model.teamId == t.id ? "  ✓" : "") }
                    }
                } label: { Chip { Text(model.teamId.flatMap { ws.teams[$0]?.name } ?? "All public teams").lineLimit(1) } }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                typesMenu(selected: model.types, team: model.teamId != nil) { model.types = $0 }
                Spacer()
                BarButton(title: "Cancel") { model.resetForm(); model.error = nil }.fixedSize()
                BarButton(title: "Create webhook", prominent: true) { Task { await model.create(app) } }.fixedSize()
                    .disabled(model.busy || model.formProblem != nil)
            }
            if let p = model.formProblem, !model.url.isEmpty { Text(p).font(.inter(12)).foregroundStyle(Color.cText3) }
        }
        .padding(.horizontal, 14).padding(.vertical, 12)
    }

    private func typesMenu(selected: Set<String>, team: Bool, set: @escaping (Set<String>) -> Void) -> some View {
        Menu {
            ForEach(WebhookRules.resourceTypes, id: \.key) { t in
                Button {
                    var s = selected
                    if s.contains(t.key) { s.remove(t.key) } else { s.insert(t.key) }
                    set(s)
                } label: { Text(t.title) + Text(selected.contains(t.key) ? "  ✓" : "") }
                    .disabled(team && WebhookRules.workspaceOnly.contains(t.key))
            }
        } label: { Chip { Text(WebhookRules.summary(Array(selected))).lineLimit(1) } }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }

    private func field(_ placeholder: String, text: Binding<String>) -> some View {
        TextField(placeholder, text: text).textFieldStyle(.plain).font(.inter(13))
            .padding(.horizontal, 9).frame(height: 28)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func badge(_ text: String, _ color: Color) -> some View {
        Text(text).font(.inter(11, .medium)).foregroundStyle(color)
            .padding(.horizontal, 6).frame(height: 17)
            .background(color.opacity(0.12), in: Capsule())
    }

    private func date(_ s: String) -> String { ISO8601DateFormatter.flexible(s).map { DateText.relative($0) } ?? s }
}
