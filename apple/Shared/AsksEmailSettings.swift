import SwiftUI
import TangentKit

// Settings › Asks: email intake addresses (server/src/ask_email.rs) and the web forms portal
// (server/src/ask_portal.rs). Both are read from settings routes, not the synced replica.

@MainActor @Observable
final class AskEmailUI {
    static let shared = AskEmailUI()
    var list: AskEmailList?
    var portal: PortalSettings?
    var expanded: Set<String> = []
    var guideOpen: String?
    /// Auto-reply text being edited: channel → kind → text.
    var replyDrafts: [String: [String: String]] = [:]
    var senderDrafts: [String: String] = [:]
    var forwardingDrafts: [String: String] = [:]
    var creating = false
    var newName = ""
    var newTeam: String?
    var newTemplate: String?
    var pageOpen: Set<String> = []
    var newPage = false
    var pageName = ""
    var domainDraft = ""
    var portalSenderDraft = ""
    var metadataDraft = ""
    var replyFormatDrafts: [String: String] = [:]
    /// Address names being edited, and the address awaiting "Delete address" confirmation.
    var nameDrafts: [String: String] = [:]
    var confirmingDelete: String?
    /// Page name, description and address (slug) being edited: page → text.
    var pageNameDrafts: [String: String] = [:]
    var pageDescriptionDrafts: [String: String] = [:]
    var pageSlugDrafts: [String: String] = [:]
    var error: String?
    var notice: String?

    /// Channels this page shows (email addresses and portal pages): the generic Channels list skips them.
    var managedIds: Set<String> { Set((list?.channels.map(\.channelId) ?? []) + (portal?.pages.map(\.id) ?? [])) }

    private func run<T>(_ app: AppModel, _ f: (ServerConfig) async throws -> T) async -> T? {
        guard let c = app.sync.config else { return nil }
        do {
            let v = try await f(c)
            error = nil
            return v
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            return nil
        }
    }

    func load(_ app: AppModel) async {
        if let l = await run(app, { try await AskEmailAPI.list($0) }) { list = l }
        guard let c = app.sync.config else { return }
        // Only people who manage Asks see the portal; a refusal just hides it.
        portal = try? await AskEmailAPI.portal(c)
        if let p = portal {
            domainDraft = p.domain ?? ""
            portalSenderDraft = p.senderAddress ?? ""
        }
    }

    func replace(_ ch: AskEmailChannel) {
        guard var l = list else { return }
        if let i = l.channels.firstIndex(where: { $0.channelId == ch.channelId }) { l.channels[i] = ch } else { l.channels.append(ch) }
        list = l
    }

    @discardableResult
    func update(_ app: AppModel, _ channel: String, _ fields: [String: Any]) async -> AskEmailChannel? {
        let json = AskEmailAPI.json(fields)
        guard let ch = await run(app, { try await AskEmailAPI.update($0, channel: channel, json: json) }) else { return nil }
        replace(ch)
        return ch
    }

    @discardableResult
    func create(_ app: AppModel) async -> AskEmailChannel? {
        guard let team = newTeam else { error = "Pick the team requests go to."; return nil }
        let name = newName.trimmingCharacters(in: .whitespaces)
        guard let ch = await run(app, { try await AskEmailAPI.create($0, name: name.isEmpty ? "Email requests" : name, team: team, template: newTemplate) }) else { return nil }
        replace(ch)
        expanded.insert(ch.channelId)
        creating = false; newName = ""; newTemplate = nil
        return ch
    }

    @discardableResult
    func verifySender(_ app: AppModel, _ channel: AskEmailChannel) async -> Bool {
        guard let d = channel.senderDomain?.domain, await run(app, { try await AskEmailAPI.verifySender($0, domain: d) }) != nil else { return false }
        await load(app)
        return true
    }

    @discardableResult
    func updatePortal(_ app: AppModel, _ fields: [String: Any]) async -> Bool {
        let json = AskEmailAPI.json(fields)
        guard let p = await run(app, { try await AskEmailAPI.updatePortal($0, json: json) }) else { return false }
        portal = p
        return true
    }

    @discardableResult
    func verifyDomain(_ app: AppModel) async -> Bool {
        guard let p = await run(app, { try await AskEmailAPI.verifyPortalDomain($0) }) else { return false }
        portal = p
        notice = p.domainVerified ? "\(p.domain ?? "The domain") is verified." : "The TXT record was not found yet. DNS changes can take up to 48 hours."
        return true
    }

    @discardableResult
    func createPage(_ app: AppModel, name: String, description: String = "", forms: [String] = []) async -> PortalPage? {
        let json = AskEmailAPI.json(["name": name, "description": description, "template_ids": forms])
        guard let p = await run(app, { try await AskEmailAPI.createPage($0, json: json) }) else { return nil }
        await load(app)
        pageOpen.insert(p.id)
        newPage = false; pageName = ""
        return p
    }

    @discardableResult
    func updatePage(_ app: AppModel, _ id: String, _ fields: [String: Any]) async -> PortalPage? {
        let json = AskEmailAPI.json(fields)
        guard let p = await run(app, { try await AskEmailAPI.updatePage($0, id: id, json: json) }) else { return nil }
        await load(app)
        return p
    }

    func deletePage(_ app: AppModel, _ id: String) async {
        _ = await run(app, { try await AskEmailAPI.deletePage($0, id: id) })
        await load(app)
    }

    /// "Save" next to an address's name (people who manage Asks).
    @discardableResult
    func rename(_ app: AppModel, _ ch: AskEmailChannel) async -> Bool {
        switch AskEmailRules.rename(ch, to: nameDrafts[ch.channelId] ?? ch.name) {
        case nil: nameDrafts[ch.channelId] = nil; return true
        case .failure(let e)?: error = e.message; return false
        case .success(let fields)?:
            guard await update(app, ch.channelId, fields) != nil else { return false }
            nameDrafts[ch.channelId] = nil
            return true
        }
    }

    /// "Delete address", once confirmed. Asks already filed keep their issues and threads.
    @discardableResult
    func delete(_ app: AppModel, _ channel: String) async -> Bool {
        confirmingDelete = nil
        guard await run(app, { try await AskEmailAPI.delete($0, channel: channel) }) != nil else { return false }
        expanded.remove(channel)
        await load(app)
        return true
    }

    /// "Save page": the name, description and address drafts, sending only what changed.
    @discardableResult
    func savePage(_ app: AppModel, _ page: PortalPage) async -> Bool {
        let others = portal?.pages ?? []
        let edit = PortalRules.edit(page, name: pageNameDrafts[page.id] ?? page.name, description: pageDescriptionDrafts[page.id] ?? page.description, slug: pageSlugDrafts[page.id] ?? page.slug, others: others)
        switch edit {
        case nil: break
        case .failure(let e)?: error = e.message; return false
        case .success(let fields)?: guard await updatePage(app, page.id, fields) != nil else { return false }
        }
        pageNameDrafts[page.id] = nil; pageDescriptionDrafts[page.id] = nil; pageSlugDrafts[page.id] = nil
        return true
    }

    /// "Move up" (-1) and "Move down" (+1): new positions for the pages whose place changes.
    @discardableResult
    func movePage(_ app: AppModel, _ id: String, by offset: Int) async -> Bool {
        let moves = PortalRules.moving(id, by: offset, in: portal?.pages ?? [])
        guard !moves.isEmpty else { return false }
        for m in moves {
            guard await run(app, { try await AskEmailAPI.updatePage($0, id: m.id, json: AskEmailAPI.json(["position": m.position])) }) != nil else { await load(app); return false }
        }
        await load(app)
        return true
    }
}

/// A text field whose placeholder is shown as plain text: a `String` title, not a localized
/// key, so an address in it isn't turned into a link.
private func plainField(_ placeholder: String, text: Binding<String>) -> some View {
    TextField(placeholder, text: text).textFieldStyle(.roundedBorder)
}

// MARK: - Email

struct AsksEmailSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = AskEmailUI.shared
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .firstTextBaseline) {
                Text("Email").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                if ui.list?.canManage == true { BarButton(title: "New address", glyph: "plus") { ui.creating = true; ui.newTeam = ui.newTeam ?? app.workspace.sortedTeams.first?.id } }
            }
            .id("asks-email")
            Text("Each address files every email it receives as an Ask: the subject becomes the title and the body the description. Requesters need no Tangent account.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.top, 4)
            if let l = ui.list, !l.intakeReady {
                Text("Intake mail is off on this server: set TANGENT_INBOUND_EMAIL_DOMAIN and TANGENT_INBOUND_EMAIL_SECRET, then point a mail provider or the SMTP listener at it.")
                    .font(.inter(12)).foregroundStyle(Color.cText2).padding(10).frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color.cHover, in: RoundedRectangle(cornerRadius: 7)).padding(.top, 10)
            }
            VStack(spacing: 10) {
                ForEach(ui.list?.channels ?? []) { ch in AskEmailCard(channel: ch) }
                if ui.list?.channels.isEmpty == true {
                    Text("No email addresses yet.").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .padding(.top, 12)
        }
        .padding(.top, 28)
        .sheet(isPresented: Binding(get: { ui.creating }, set: { ui.creating = $0 })) { NewAskEmailSheet().environment(app) }
    }
}

struct AskEmailCard: View {
    @Environment(AppModel.self) private var app
    let channel: AskEmailChannel

    var body: some View {
        let ui = AskEmailUI.shared
        let ws = app.workspace
        let ch = channel
        let open = ui.expanded.contains(ch.channelId)
        let manage = ui.list?.canManage == true
        VStack(alignment: .leading, spacing: 0) {
            Button {
                if open { ui.expanded.remove(ch.channelId) } else { ui.expanded.insert(ch.channelId) }
            } label: {
                HStack(spacing: 10) {
                    Image(systemName: "envelope").font(.system(size: 13, weight: .medium)).foregroundStyle(Color.cText2).frame(width: 18)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(ch.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                        Text([ch.address ?? ch.alias, ch.teamId.flatMap { ws.teams[$0]?.name }].compactMap { $0 }.joined(separator: " · ")).font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                    Spacer()
                    Glyph(name: open ? "chevron-down" : "chevron-right", size: 12).foregroundStyle(Color.cText3)
                }
                .padding(.horizontal, 14).frame(minHeight: 52).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            if open {
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
                VStack(alignment: .leading, spacing: 0) {
                    if manage {
                        block("Name") {
                            HStack(spacing: 8) {
                                plainField("Name, like IT help", text: Binding(get: { ui.nameDrafts[ch.channelId] ?? ch.name }, set: { ui.nameDrafts[ch.channelId] = $0 }))
                                BarButton(title: "Save") { Task { await ui.rename(app, ch) } }.fixedSize()
                            }
                        }
                        .padding(.bottom, 12)
                        .id("asks-email-name-" + ch.channelId)
                    }
                    block("Intake address") {
                        Text(ch.address ?? "\(ch.alias)@<intake domain>").font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText).textSelection(.enabled)
                            .padding(8).frame(maxWidth: .infinity, alignment: .leading).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    }
                    settingsRows(ch)
                    divider
                    forwarding(ch, manage: manage)
                    divider
                    sender(ch, manage: manage).id("asks-email-sender-" + ch.channelId)
                    divider
                    autoReplies(ch, manage: manage).id("asks-email-replies-" + ch.channelId)
                    if manage {
                        divider
                        HStack(alignment: .center) {
                            Text("Mail sent to this address stops filing requests. Requests already filed keep their issues and threads.")
                                .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                            Spacer(minLength: 12)
                            BarButton(title: "Delete address", glyph: "trash-2") { ui.confirmingDelete = ch.channelId }.fixedSize()
                        }
                        .id("asks-email-delete-" + ch.channelId)
                    }
                }
                .padding(14)
            }
        }
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
        .id("asks-email-" + ch.channelId)
        .confirmationDialog(
            "Delete \(ch.name)?",
            isPresented: Binding(get: { ui.confirmingDelete == ch.channelId }, set: { if !$0, ui.confirmingDelete == ch.channelId { ui.confirmingDelete = nil } }),
            titleVisibility: .visible
        ) {
            Button("Delete address", role: .destructive) { Task { await ui.delete(app, ch.channelId) } }
            Button("Cancel", role: .cancel) { ui.confirmingDelete = nil }
        } message: {
            Text(verbatim: "\(ch.address ?? ch.alias) stops taking mail. Requests already filed stay.")
        }
    }

    private var divider: some View { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.vertical, 12) }

    private func block<C: View>(_ title: String, detail: String? = nil, @ViewBuilder _ content: () -> C) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
            if let detail { Text(detail).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true) }
            content()
        }
    }

    private func row<C: View>(_ title: String, _ detail: String, @ViewBuilder _ control: () -> C) -> some View {
        AskEmailRow(title: title, detail: detail, control: control())
    }

    @ViewBuilder private func settingsRows(_ ch: AskEmailChannel) -> some View {
        let ws = app.workspace
        let ui = AskEmailUI.shared
        row("Team", "Requests land in this team's triage.") {
            Picker("", selection: Binding(get: { ch.teamId }, set: { t in Task { await ui.update(app, ch.channelId, ["team_id": t ?? ""]) } })) {
                ForEach(ws.sortedTeams) { t in Text(t.name).tag(Optional(t.id)) }
            }
            .labelsHidden().fixedSize()
        }
        let templates = ch.teamId.map { AskEmailRules.templates(team: $0, in: Array(ws.templates.values)) } ?? []
        row("Template", "Optional. A standard template's properties apply; the email replaces its title and description.") {
            Picker("", selection: Binding(get: { ch.templateId }, set: { t in Task { await ui.update(app, ch.channelId, ["template_id": t as Any? ?? NSNull()]) } })) {
                Text("No template").tag(String?.none)
                ForEach(templates) { t in Text(t.name).tag(Optional(t.id)) }
            }
            .labelsHidden().fixedSize()
        }
        row("Sync replies", "Email replies appear in the issue's synced thread, and replies posted there are emailed back.") {
            Toggle("Sync replies", isOn: Binding(get: { ch.syncReplies }, set: { v in Task { await ui.update(app, ch.channelId, ["sync_replies": v]) } })).toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small)
        }
        row("Customer requests", "Link each request to the customer whose domain matches the sender's.") {
            Toggle("Customer requests", isOn: Binding(get: { ch.customerRequests }, set: { v in Task { await ui.update(app, ch.channelId, ["customer_requests": v]) } })).toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small)
        }
    }

    @ViewBuilder private func forwarding(_ ch: AskEmailChannel, manage: Bool) -> some View {
        let ui = AskEmailUI.shared
        block("Forwarding", detail: "Point your company mailbox (like help@yourcompany.com) at the address above by forwarding all mail to it. Replies then go back to that mailbox.") {
            if let code = ch.forwardingConfirmation?.code {
                HStack(spacing: 6) {
                    Image(systemName: "checkmark.seal").font(.system(size: 12)).foregroundStyle(Color.cText2)
                    Text("Gmail confirmation code:").font(.inter(12.5)).foregroundStyle(Color.cText2)
                    Text(code).font(.system(size: 12.5, design: .monospaced)).foregroundStyle(Color.cText).textSelection(.enabled)
                }
            }
            if manage {
                HStack(spacing: 8) {
                    plainField("Forwarding mailbox, like help@yourcompany.com", text: Binding(get: { ui.forwardingDrafts[ch.channelId] ?? ch.forwardingAddress ?? "" }, set: { ui.forwardingDrafts[ch.channelId] = $0 }))
                    BarButton(title: "Save") { Task { await ui.update(app, ch.channelId, ["forwarding_address": ui.forwardingDrafts[ch.channelId] ?? ""]) } }.fixedSize()
                }
            }
            ForEach(ui.list?.guidance ?? []) { g in
                VStack(alignment: .leading, spacing: 4) {
                    Button {
                        ui.guideOpen = ui.guideOpen == g.provider ? nil : g.provider
                    } label: {
                        HStack(spacing: 6) {
                            Glyph(name: ui.guideOpen == g.provider ? "chevron-down" : "chevron-right", size: 11).foregroundStyle(Color.cText3)
                            Text(g.name).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        }
                    }
                    .buttonStyle(.plain)
                    if ui.guideOpen == g.provider {
                        ForEach(Array(g.steps.enumerated()), id: \.offset) { i, s in
                            Text("\(i + 1). \(s)").font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.leading, 17)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder private func sender(_ ch: AskEmailChannel, manage: Bool) -> some View {
        let ui = AskEmailUI.shared
        block("Reply sender", detail: AskEmailRules.senderLine(ch)) {
            if manage {
                HStack(spacing: 8) {
                    plainField("Company address, like help@yourcompany.com", text: Binding(get: { ui.senderDrafts[ch.channelId] ?? ch.senderAddress ?? "" }, set: { ui.senderDrafts[ch.channelId] = $0 }))
                    BarButton(title: "Save") { Task { await ui.update(app, ch.channelId, ["sender_address": ui.senderDrafts[ch.channelId] ?? ""]) } }.fixedSize()
                }
            }
            if let d = ch.senderDomain {
                Text("Add these records at your DNS host. DMARC alignment must be relaxed (aspf=r, adkim=r); p=none is a safe start.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                AskDNSRecordsTable(records: d.records)
                if manage {
                    HStack {
                        Text(d.verified ? "\(d.domain) is verified" : "\(d.domain) is not verified").font(.inter(12, .medium)).foregroundStyle(d.verified ? Color(hexString: "#27A644") : Color.cText2)
                        Spacer()
                        BarButton(title: "Check DNS records", glyph: "refresh-cw") { Task { await ui.verifySender(app, ch) } }.fixedSize()
                    }
                }
            }
        }
    }

    @ViewBuilder private func autoReplies(_ ch: AskEmailChannel, manage: Bool) -> some View {
        let ui = AskEmailUI.shared
        block("Auto-replies", detail: "Messages sent to the requester. Use \(AskEmailRules.placeholders.joined(separator: ", ")).") {
            ForEach(AskEmailRules.replyKinds, id: \.key) { kind in
                let r = ch.autoReplies[kind.key]
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        VStack(alignment: .leading, spacing: 1) {
                            Text(kind.title).font(.inter(12.5, .medium)).foregroundStyle(manage ? Color.cText : Color.cText2)
                            Text(kind.detail).font(.inter(11.5)).foregroundStyle(Color.cText3)
                        }
                        .accessibilityHidden(true)
                        Spacer()
                        Toggle(kind.title, isOn: Binding(get: { r?.enabled ?? false }, set: { v in Task { await ui.update(app, ch.channelId, ["auto_replies": [kind.key: ["enabled": v]]]) } }))
                            .toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small).disabled(!manage)
                            .rowText(kind.title, detail: kind.detail)
                    }
                    if r?.enabled == true {
                        TextEditor(text: Binding(get: { ui.replyDrafts[ch.channelId]?[kind.key] ?? r?.text ?? "" }, set: { ui.replyDrafts[ch.channelId, default: [:]][kind.key] = $0 }))
                            .font(.inter(12.5)).frame(height: 84).scrollContentBackground(.hidden).padding(6)
                            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                            .disabled(!manage)
                        if manage {
                            HStack(spacing: 8) {
                                if r?.custom == true { Text("Edited").font(.inter(11)).foregroundStyle(Color.cText3) }
                                Spacer()
                                Button("Restore default") { ui.replyDrafts[ch.channelId]?[kind.key] = nil; Task { await ui.update(app, ch.channelId, ["auto_replies": [kind.key: ["text": ""]]]) } }
                                    .buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText3)
                                BarButton(title: "Save") {
                                    let text = ui.replyDrafts[ch.channelId]?[kind.key] ?? r?.text ?? ""
                                    Task { await ui.update(app, ch.channelId, ["auto_replies": [kind.key: ["text": text]]]); ui.replyDrafts[ch.channelId]?[kind.key] = nil }
                                }.fixedSize()
                            }
                        }
                    }
                }
                .padding(.top, 8)
            }
        }
    }
}

struct AskDNSRecordsTable: View {
    let records: [AskDNSRecord]

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(records.enumerated()), id: \.offset) { i, r in
                if i > 0 { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                HStack(alignment: .top, spacing: 10) {
                    Text(r.type).font(.inter(11.5, .medium)).foregroundStyle(Color.cText3).frame(width: 34, alignment: .leading)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(r.name).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText).textSelection(.enabled)
                        Text(r.value).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                        if let n = r.note { Text(n).font(.inter(11.5)).foregroundStyle(Color(hexString: "#E5484D")).fixedSize(horizontal: false, vertical: true) }
                    }
                    Spacer(minLength: 8)
                    Text(AskEmailRules.statusTitle(r.status)).font(.inter(11, .medium))
                        .foregroundStyle(r.status == "verified" ? Color(hexString: "#27A644") : (r.status == "strict" || r.status == "wrong" ? Color(hexString: "#E5484D") : Color.cText2))
                        .padding(.horizontal, 7).frame(height: 20).background(Color.cHover, in: Capsule())
                }
                .padding(.vertical, 8).padding(.horizontal, 10)
            }
        }
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

struct NewAskEmailSheet: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var ui = AskEmailUI.shared
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 12) {
            Text("New email address").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            TextField("Name, like IT help", text: $ui.newName).textFieldStyle(.roundedBorder)
            Picker("Team", selection: $ui.newTeam) { ForEach(ws.sortedTeams) { t in Text(t.name).tag(Optional(t.id)) } }
            Picker("Template", selection: $ui.newTemplate) {
                Text("No template").tag(String?.none)
                ForEach(ui.newTeam.map { AskEmailRules.templates(team: $0, in: Array(ws.templates.values)) } ?? []) { t in Text(t.name).tag(Optional(t.id)) }
            }
            if let e = ui.error { Text(e).font(.inter(12)).foregroundStyle(Color.cText2) }
            HStack {
                Spacer()
                Button("Cancel") { ui.creating = false }.keyboardShortcut(.cancelAction)
                Button("Create") { Task { await ui.create(app) } }.keyboardShortcut(.defaultAction)
            }
        }
        .padding(20).frame(width: 420)
    }
}

// MARK: - Web forms portal

struct AsksPortalSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var ui = AskEmailUI.shared
        if let p = ui.portal {
            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .firstTextBaseline) {
                    Text("Web forms").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                    Spacer()
                    if p.enabled, PortalRules.canAddPage(p) { BarButton(title: "New page", glyph: "plus") { ui.newPage = true } }
                }
                .id("asks-portal")
                Text("A request site where signed-in employees pick a page, then a form, and submit. They get a confirmation email, and the thread then syncs with the issue.")
                    .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.top, 4)
                if !p.enabled {
                    Text("Turn on the Advanced level and Web forms above to publish the portal.").font(.inter(12)).foregroundStyle(Color.cText2)
                        .padding(10).frame(maxWidth: .infinity, alignment: .leading).background(Color.cHover, in: RoundedRectangle(cornerRadius: 7)).padding(.top, 10)
                }
                HStack(spacing: 6) {
                    Text("Portal").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    Text(p.portalUrl).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText).textSelection(.enabled)
                }
                .padding(.top, 10)
                if ui.newPage {
                    HStack(spacing: 8) {
                        TextField("Page name, like IT or People", text: $ui.pageName).textFieldStyle(.roundedBorder)
                        BarButton(title: "Cancel") { ui.newPage = false }.fixedSize()
                        BarButton(title: "Create page", prominent: true) { Task { await ui.createPage(app, name: ui.pageName) } }.fixedSize()
                    }
                    .padding(.top, 10)
                }
                VStack(spacing: 10) {
                    let pages = PortalRules.ordered(p.pages)
                    ForEach(Array(pages.enumerated()), id: \.element.id) { i, page in PortalPageCard(page: page, limit: p.limits.formsPerPage, first: i == 0, last: i == pages.count - 1) }
                }
                .padding(.top, 12)
                Text("\(p.pages.count) of \(p.limits.pages) pages · up to \(p.limits.formsPerPage) forms each").font(.inter(11.5)).foregroundStyle(Color.cText3).padding(.top, 6)

                Color.clear.frame(height: 0).id("asks-portal-saml")
                SettingsSection(title: "SAML sign-in", detail: "Create a dedicated SAML app for the portal in your identity provider (not your workspace sign-in app), give it these values, then import its metadata.") {
                    VStack(alignment: .leading, spacing: 8) {
                        spRow("Callback (ACS) URL", p.saml.serviceProvider.acsUrl)
                        spRow("Audience (SP entity ID)", p.saml.serviceProvider.entityId)
                        spRow("Start URL", p.saml.serviceProvider.startUrl)
                        spRow("Name ID format", "Email address")
                        spRow("SP metadata", p.saml.serviceProvider.metadataUrl)
                        Text(PortalRules.samlLine(p)).font(.inter(12, .medium)).foregroundStyle(p.saml.configured ? Color(hexString: "#27A644") : Color.cText2).padding(.top, 4)
                        TextEditor(text: $ui.metadataDraft).font(.system(size: 11.5, design: .monospaced)).frame(height: 70).scrollContentBackground(.hidden).padding(6)
                            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6)).overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        HStack {
                            Text("Paste the identity provider's metadata XML or URL.").font(.inter(11.5)).foregroundStyle(Color.cText3)
                            Spacer()
                            BarButton(title: "Import metadata", prominent: true) {
                                let m = ui.metadataDraft.trimmingCharacters(in: .whitespacesAndNewlines)
                                Task { if await ui.updatePortal(app, m.hasPrefix("http") ? ["metadata_url": m] : ["metadata_xml": m]) { ui.metadataDraft = "" } }
                            }.fixedSize()
                        }
                    }
                    .padding(14)
                }
                .padding(.top, 20)

                Color.clear.frame(height: 0).id("asks-portal-domain")
                SettingsSection(title: "Custom domain", detail: "Serve the portal on your own domain, and send its emails from your own address.") {
                    VStack(alignment: .leading, spacing: 8) {
                        HStack(spacing: 8) {
                            TextField("Domain, like requests.yourcompany.com", text: $ui.domainDraft).textFieldStyle(.roundedBorder)
                            plainField("Sender, like requests@yourcompany.com", text: $ui.portalSenderDraft)
                            BarButton(title: "Save") { Task { await ui.updatePortal(app, ["domain": ui.domainDraft, "sender_address": ui.portalSenderDraft]) } }.fixedSize()
                        }
                        let records = [p.domainRecord].compactMap { $0 } + (p.senderDomain?.records ?? [])
                        if !records.isEmpty {
                            AskDNSRecordsTable(records: records)
                            HStack {
                                Text(p.domainVerified ? "\(p.domain ?? "") is verified" : "Verification can take up to 48 hours; you can keep setting up meanwhile.")
                                    .font(.inter(12, .medium)).foregroundStyle(p.domainVerified ? Color(hexString: "#27A644") : Color.cText2)
                                Spacer()
                                BarButton(title: "Verify domain", glyph: "refresh-cw") { Task { await ui.verifyDomain(app) } }.fixedSize()
                            }
                        }
                        Text("Emails come from \(p.repliesFrom). Forward that mailbox to \(p.intakeAddress ?? "the portal's intake address") so replies reach the issue thread. Switching domains changes the SAML URLs above.")
                            .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(14)
                }
                .padding(.top, 16)
                if let n = ui.notice { Text(n).font(.inter(12)).foregroundStyle(Color.cText2).padding(.top, 6) }
            }
            .padding(.top, 28)
        }
    }

    private func spRow(_ label: String, _ value: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text(label).font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 170, alignment: .leading)
            Text(value).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText).textSelection(.enabled)
            Spacer(minLength: 0)
        }
    }
}

struct PortalPageCard: View {
    @Environment(AppModel.self) private var app
    let page: PortalPage
    let limit: Int
    var first = false
    var last = false

    private func field(_ title: String, @ViewBuilder _ content: () -> some View) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).frame(width: 90, alignment: .leading)
            content()
        }
    }

    var body: some View {
        let ui = AskEmailUI.shared
        let ws = app.workspace
        let open = ui.pageOpen.contains(page.id)
        VStack(alignment: .leading, spacing: 0) {
            Button {
                if open { ui.pageOpen.remove(page.id) } else { ui.pageOpen.insert(page.id) }
            } label: {
                HStack(spacing: 10) {
                    Image(systemName: "doc.text").font(.system(size: 13, weight: .medium)).foregroundStyle(Color.cText2).frame(width: 18)
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 6) {
                            Text(page.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                            Text("/asks/\(page.slug)").font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText3)
                        }
                        Text(page.forms.isEmpty ? "No forms yet" : page.forms.map(\.name).joined(separator: ", ")).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                    }
                    Spacer()
                    Button { Task { await ui.movePage(app, page.id, by: -1) } } label: { Image(systemName: "arrow.up").font(.system(size: 11, weight: .medium)).foregroundStyle(first ? Color.cText3.opacity(0.4) : Color.cText2).frame(width: 22, height: 22).contentShape(Rectangle()) }
                        .buttonStyle(.plain).disabled(first).help("Move up")
                    Button { Task { await ui.movePage(app, page.id, by: 1) } } label: { Image(systemName: "arrow.down").font(.system(size: 11, weight: .medium)).foregroundStyle(last ? Color.cText3.opacity(0.4) : Color.cText2).frame(width: 22, height: 22).contentShape(Rectangle()) }
                        .buttonStyle(.plain).disabled(last).help("Move down")
                    Glyph(name: open ? "chevron-down" : "chevron-right", size: 12).foregroundStyle(Color.cText3)
                }
                .padding(.horizontal, 14).frame(minHeight: 52).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            if open {
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
                VStack(alignment: .leading, spacing: 8) {
                    field("Name") { plainField("Page name, like IT", text: Binding(get: { ui.pageNameDrafts[page.id] ?? page.name }, set: { ui.pageNameDrafts[page.id] = $0 })) }
                    field("Description") { plainField("What people come to this page for", text: Binding(get: { ui.pageDescriptionDrafts[page.id] ?? page.description }, set: { ui.pageDescriptionDrafts[page.id] = $0 })) }
                    field("Address") {
                        HStack(spacing: 4) {
                            Text(verbatim: "/asks/").font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText3)
                            plainField("it", text: Binding(get: { ui.pageSlugDrafts[page.id] ?? page.slug }, set: { ui.pageSlugDrafts[page.id] = $0 }))
                        }
                    }
                    HStack {
                        Text("Lowercase letters, digits and \"-\". Changing the address breaks links to the old one.").font(.inter(11.5)).foregroundStyle(Color.cText3)
                        Spacer()
                        BarButton(title: "Save page") { Task { await ui.savePage(app, page) } }.fixedSize()
                    }
                    Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.vertical, 4)
                    Text("Forms (\(page.forms.count) of \(limit))").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                    let selected = page.forms.map(\.templateId)
                    ForEach(PortalRules.formTemplates(in: Array(ws.templates.values), teams: Set(ws.teams.keys))) { t in
                        let on = selected.contains(t.id)
                        HStack(spacing: 8) {
                            Toggle(t.name, isOn: Binding(get: { on }, set: { _ in
                                guard let next = PortalRules.toggling(t.id, in: selected, limit: limit) else { ui.error = "A page has at most \(limit) forms."; return }
                                Task { await ui.updatePage(app, page.id, ["template_ids": next]) }
                            }))
                            .labelsHidden()
                            #if os(macOS)
                            .toggleStyle(.checkbox)
                            #endif
                            Glyph(name: t.isForm ? "square-check" : "file-text", size: 13).foregroundStyle(Color.cText3)
                            Text(t.name).font(.inter(13)).foregroundStyle(on ? Color.cText : Color.cText2).accessibilityHidden(true)
                            Text(t.teamId.flatMap { ws.teams[$0]?.key } ?? "").font(.inter(11)).foregroundStyle(Color.cText3)
                            Spacer()
                        }
                        .frame(minHeight: 24)
                    }
                    Text("Confirmation email").font(.inter(12.5, .medium)).foregroundStyle(Color.cText).padding(.top, 6)
                    TextEditor(text: Binding(get: { ui.replyFormatDrafts[page.id] ?? page.replyFormat ?? "" }, set: { ui.replyFormatDrafts[page.id] = $0 }))
                        .font(.inter(12.5)).frame(height: 60).scrollContentBackground(.hidden).padding(6)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6)).overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    HStack {
                        Text(page.replyFormat == nil ? "Empty: the default confirmation is sent." : "Custom reply format").font(.inter(11.5)).foregroundStyle(Color.cText3)
                        Spacer()
                        BarButton(title: "Delete page", glyph: "trash-2") { Task { await ui.deletePage(app, page.id) } }.fixedSize()
                        BarButton(title: "Save") { Task { await ui.updatePage(app, page.id, ["reply_format": ui.replyFormatDrafts[page.id] ?? ""]); ui.replyFormatDrafts[page.id] = nil } }.fixedSize()
                    }
                }
                .padding(14)
            }
        }
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

/// Above an Ask's synced email thread on the issue.
struct AskThreadBadge: View {
    @Environment(AppModel.self) private var app
    let comment: Comment

    var body: some View {
        let ws = app.workspace
        if let issue = comment.issueId, let ask = ws.ask(forIssue: issue), AskThreadRules.isSyncedThread(comment, ask: ask) {
            HStack(spacing: 6) {
                Image(systemName: "envelope").font(.system(size: 11, weight: .medium))
                Text("Synced with email · \(ask.requesterEmail ?? "")").font(.inter(12, .medium))
                Text("Replies in this thread are emailed to the requester").font(.inter(12)).foregroundStyle(Color.cText3)
            }
            .foregroundStyle(Color.cText2)
            .padding(.bottom, 2)
        }
    }
}

/// A row of the email Ask settings: title and detail beside a control. A switch there reads
/// the title and detail to VoiceOver as one element (`RowText`), as in a `SettingsRow`.
private struct AskEmailRow<Control: View>: View {
    let title: String
    let detail: String
    let control: Control
    @State private var textTaken = false
    /// Its switch is disabled: the title steps down to ink 2 (`RowSwitchDisabled`, round 7).
    @State private var switchDisabled = false

    var body: some View {
        HStack(alignment: .center) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.inter(13, .medium)).foregroundStyle(switchDisabled ? Color.cText2 : Color.cText)
                Text(detail).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityHidden(textTaken)
            Spacer(minLength: 12)
            control
                .rowText(title, detail: detail)
                .onPreferenceChange(RowTextTaken.self) { textTaken = $0 }
                .onPreferenceChange(RowSwitchDisabled.self) { switchDisabled = $0 }
        }
        .padding(.top, 12)
    }
}
