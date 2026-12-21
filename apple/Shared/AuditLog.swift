import SwiftUI
import TangentKit

/// Settings › Audit log's state (owners only), kept on `AppModel` so automation can drive it.
@MainActor @Observable
final class AuditLogModel {
    /// Event type filter: an exact type or a category prefix such as `member.`; empty for all.
    var type = ""
    var actor = ""
    /// Leave sign-ins (`auth.signin`, session creation) out of the list.
    var hideSignIns = false
    var events: [MemberAdminAPI.AuditEvent] = []
    var types: [MemberAdminAPI.AuditType] = []
    var next: Int?
    var loading = false
    var error: String?

    /// The categories the type menu offers, from the server's list of event types.
    var categories: [String] {
        var seen: [String] = []
        for t in types { let c = String(t.type.prefix { $0 != "." }) + "."; if !seen.contains(c) { seen.append(c) } }
        return seen
    }

    func reset() { type = ""; actor = ""; hideSignIns = false; events = []; types = []; next = nil; error = nil }

    func load(_ app: AppModel, more: Bool = false) async {
        guard let config = app.sync.config, app.workspace.me?.isOwner == true else { return }
        loading = true; error = nil
        defer { loading = false }
        do {
            if types.isEmpty { types = try await MemberAdminAPI.auditTypes(config) }
            let page = try await MemberAdminAPI.audit(config, types: type.isEmpty ? [] : [type], exclude: hideSignIns ? ["auth.signin"] : [], actor: actor,
                                                      before: more ? next : nil, limit: 50)
            events = more ? events + page.events : page.events
            next = page.next
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? "Couldn't load the audit log."
        }
    }

    static func categoryTitle(_ c: String) -> String {
        switch c {
        case "auth.": "Sign-in and tokens"
        case "member.": "Members"
        case "team.": "Teams"
        case "workspace.": "Workspace settings"
        case "api_key.": "API keys"
        case "integration.": "Integrations"
        case "audit.": "Audit stream"
        case "billing.": "Billing and spend limits"
        case "security.": "Security"
        case "scim.": "Directory sync"
        case "oauth.": "Apps and OAuth"
        default: c
        }
    }
}

/// Settings › Audit log: 90 days of access, member and settings events, newest first, with who
/// did it and from which address.
struct AuditLogSettings: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var model = app.auditLog
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 0) {
            Text("Audit log").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
            Text("Sign-ins, member and team changes, tokens, billing and workspace settings from the last 90 days. Only owners see this page.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.bottom, 20).fixedSize(horizontal: false, vertical: true)
            if ws.me?.isOwner != true {
                Text("Only workspace owners can see the audit log.").font(.inter(13)).foregroundStyle(Color.cText2)
            } else {
                HStack(spacing: 10) {
                    Menu {
                        Button("All events") { model.type = ""; reload() }
                        Divider()
                        ForEach(model.categories, id: \.self) { c in
                            Menu(AuditLogModel.categoryTitle(c)) {
                                Button("Any \(AuditLogModel.categoryTitle(c).lowercased()) event") { model.type = c; reload() }
                                ForEach(model.types.filter { $0.type.hasPrefix(c) }) { t in
                                    Button(t.description) { model.type = t.type; reload() }
                                }
                            }
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Text(typeLabel).lineLimit(1)
                            Image(systemName: "chevron.down").font(.system(size: 9, weight: .semibold))
                        }
                        .font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                    TextField("Filter by person (email)", text: $model.actor)
                        .textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText)
                        .padding(.horizontal, 9).frame(height: 28)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        .onSubmit { reload() }
                    Toggle("Hide sign-ins", isOn: Binding(get: { model.hideSignIns }, set: { model.hideSignIns = $0; reload() }))
                        #if os(macOS)
                        .toggleStyle(.checkbox)
                        #endif
                        .font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize()
                        .accessibilityIdentifier("audit-hide-signins")
                }
                .padding(.bottom, 12)
                if let e = model.error { Text(e).font(.inter(12.5)).foregroundStyle(Color(hexString: "#E5484D")).padding(.bottom, 10) }
                VStack(spacing: 0) {
                    if model.events.isEmpty {
                        Text(model.loading ? "Loading…" : "No events match.").font(.inter(13)).foregroundStyle(Color.cText3)
                            .frame(maxWidth: .infinity, minHeight: 64)
                    }
                    ForEach(Array(model.events.enumerated()), id: \.element.id) { i, e in
                        AuditRow(event: e, last: i == model.events.count - 1 && model.next == nil)
                    }
                    if model.next != nil {
                        Button { Task { await model.load(app, more: true) } } label: {
                            Text("Show older events").font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent).frame(maxWidth: .infinity, minHeight: 40)
                        }
                        .buttonStyle(.plain)
                    }
                }
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
            }
        }
        .task { await model.load(app) }
    }

    private var typeLabel: String {
        let t = app.auditLog.type
        if t.isEmpty { return "All events" }
        if t.hasSuffix(".") { return AuditLogModel.categoryTitle(t) }
        return app.auditLog.types.first { $0.type == t }?.description ?? t
    }

    private func reload() { Task { await app.auditLog.load(app) } }
}

private struct AuditRow: View {
    @Environment(AppModel.self) private var app
    let event: MemberAdminAPI.AuditEvent
    let last: Bool

    var body: some View {
        let ws = app.workspace
        let actor = event.actor.flatMap { ws.users[$0.id] }
        HStack(alignment: .top, spacing: 10) {
            Avatar(user: actor, size: 22).padding(.top, 1)
            VStack(alignment: .leading, spacing: 2) {
                Text(MemberAdminAPI.describe(event, users: ws.users)).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text(meta).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            Spacer(minLength: 8)
            Text(event.type).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
        .overlay(alignment: .bottom) { if !last { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.leading, 46) } }
    }

    private var meta: String {
        var parts: [String] = []
        parts.append(event.actor?.name ?? event.actor?.email ?? "Tangent")
        if let d = Dates.parse(event.createdAt) { parts.append(DateText.short(d)) }
        if let ip = event.ip { parts.append(event.country.map { "\(ip) (\($0))" } ?? ip) }
        return parts.joined(separator: ", ")
    }
}
