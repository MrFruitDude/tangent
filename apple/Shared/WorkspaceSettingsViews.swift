import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
import UniformTypeIdentifiers
#endif

/// Settings › Workspace (TEAM-02..06, MEM-19, MEM-20): name, logo and URL key, the fiscal
/// year, new-member onboarding, approved email domains and the invite link, announcements,
/// and deleting the workspace. Admins edit; owners delete. The calls go through `WorkspaceAPI`;
/// the synced `workspace` row brings every change back to every device.
@MainActor @Observable
final class WorkspaceSettingsModel {
    var admin: WorkspaceAdmin?
    var announcements: [Announcement] = []
    var domainsDraft = ""
    var announceTitle = ""
    var announceBody = ""
    /// Empty: everyone.
    var announceTeams: Set<String> = []
    var chatDraft = ""
    var deletionCode = ""
    var busy = false
    var error: String?
    var notice: String?

    func reset() {
        admin = nil; announcements = []; domainsDraft = ""; announceTitle = ""; announceBody = ""; announceTeams = []
        chatDraft = ""; deletionCode = ""; error = nil; notice = nil
    }

    /// Run one call; its error is shown on the page. True when it worked.
    @discardableResult
    func run(_ app: AppModel, _ body: (ServerConfig) async throws -> Void) async -> Bool {
        guard let c = app.sync.config else { error = "Not connected."; return false }
        busy = true; error = nil
        defer { busy = false }
        do {
            try await body(c)
            return true
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? "The server didn't answer. Try again."
            return false
        }
    }

    func load(_ app: AppModel) async {
        notice = nil
        await run(app) { c in
            let a = try await WorkspaceAPI.fetch(c)
            self.admin = a
            self.domainsDraft = a.approvedDomains.joined(separator: ", ")
            if a.editable { self.announcements = (try? await WorkspaceAPI.announcements(c)) ?? [] }
        }
    }

    func update(_ app: AppModel, _ fields: [String: Any]) async {
        guard let json = try? JSONSerialization.data(withJSONObject: fields) else { return }
        if await run(app, { try await WorkspaceAPI.update($0, json: json) }) { notice = "Saved" }
    }

    func saveDomains(_ app: AppModel) async {
        let list = WorkspaceRules.domains(in: domainsDraft)
        await run(app) { c in
            let saved = try await WorkspaceAPI.setDomains(c, list)
            self.domainsDraft = saved.joined(separator: ", ")
            self.admin?.approvedDomains = saved
        }
    }

    func resetLink(_ app: AppModel) async {
        await run(app) { c in
            // Call first: `admin?.x = try await …` would skip the call while `admin` is nil.
            let link = try await WorkspaceAPI.resetInviteLink(c)
            self.admin?.inviteLink = link
        }
    }

    func disableLink(_ app: AppModel) async {
        await run(app) { c in try await WorkspaceAPI.disableInviteLink(c); self.admin?.inviteLink = nil }
    }

    func saveChat(_ app: AppModel) async {
        let url = chatDraft.trimmingCharacters(in: .whitespaces)
        await run(app) { c in
            try await WorkspaceAPI.setChatWebhook(c, url: url.isEmpty ? nil : url)
            self.admin?.chatWebhook = !url.isEmpty
            self.chatDraft = ""
        }
    }

    func announce(_ app: AppModel) async {
        let title = announceTitle.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !title.isEmpty else { error = "Give the announcement a title."; return }
        await run(app) { c in
            let sent = try await WorkspaceAPI.announce(c, title: title, body: self.announceBody, teamIds: Array(self.announceTeams))
            self.notice = "Sent to \(sent.recipients) \(sent.recipients == 1 ? "person" : "people")" + (sent.emailed > 0 ? ", \(sent.emailed) by email" : "") + (sent.chat == "sent" ? ", and to chat" : "")
            self.announceTitle = ""; self.announceBody = ""; self.announceTeams = []
            self.announcements = (try? await WorkspaceAPI.announcements(c)) ?? self.announcements
        }
    }

    func requestDeletion(_ app: AppModel) async {
        if await run(app, { try await WorkspaceAPI.requestDeletion($0) }) {
            admin?.deletionCodeSent = true
            notice = "We emailed you a confirmation code."
        }
    }

    func confirmDeletion(_ app: AppModel) async {
        let code = deletionCode.filter(\.isNumber)
        guard code.count == 6 else { error = "The code has 6 digits."; return }
        if await run(app, { try await WorkspaceAPI.confirmDeletion($0, code: code) }) {
            admin?.deletionCodeSent = false; deletionCode = ""; notice = nil
        }
    }

    func cancelDeletion(_ app: AppModel) async {
        if await run(app, { try await WorkspaceAPI.cancelDeletion($0) }) { admin?.deletionCodeSent = false; notice = "Deletion cancelled" }
    }

    #if os(macOS)
    func chooseLogo(_ app: AppModel) {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.png, .jpeg, .gif]
        panel.allowsMultipleSelection = false
        guard panel.runModal() == .OK, let url = panel.url, let data = try? Data(contentsOf: url) else { return }
        Task { await uploadLogo(app, data: data, filename: url.lastPathComponent) }
    }
    #endif

    /// Upload an image and make it the logo (the automation passes bytes directly).
    func uploadLogo(_ app: AppModel, data: Data, filename: String) async {
        let type = filename.lowercased().hasSuffix(".png") ? "image/png" : filename.lowercased().hasSuffix(".gif") ? "image/gif" : "image/jpeg"
        await run(app) { c in
            let file = try await app.sync.upload(data, filename: filename, contentType: type)
            try await WorkspaceAPI.update(c, ["logo_url": file.url])
        }
    }
}

/// The workspace's logo: the uploaded image, else its initial on the accent colour.
struct WorkspaceLogo: View {
    let info: WorkspaceInfo?
    var size: CGFloat = 18
    @State private var loaded = 0

    var body: some View {
        let _ = loaded
        Group {
            if let url = info?.logoUrl, let image = MediaCache.shared.image(url) {
                #if os(macOS)
                Image(nsImage: image).resizable().scaledToFill()
                #else
                Image(uiImage: image).resizable().scaledToFill()
                #endif
            } else if let info, info.name != "Tangent" {
                RoundedRectangle(cornerRadius: size * 0.26).fill(Color.cAccent)
                    .overlay(Text(info.initials).font(.inter(size * 0.55, .semibold)).foregroundStyle(.white))
            } else {
                TangentMark()
            }
        }
        .frame(width: size, height: size)
        .clipShape(RoundedRectangle(cornerRadius: size * 0.26))
        .onReceive(NotificationCenter.default.publisher(for: MediaCache.didLoad)) { n in
            if let url = info?.logoUrl, n.object as? String == url { loaded += 1 }
        }
    }
}

struct WorkspaceSettings: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        @Bindable var model = app.workspaceSettings
        let ws = app.workspace
        let info = ws.info
        let editable = model.admin?.editable ?? (ws.me?.isAdmin == true)
        Text("Workspace").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 8).id("top")
        Text("Settings for everyone in \(info?.name ?? "this workspace"). Only admins can change them.")
            .font(.inter(13)).foregroundStyle(Color.cText3).padding(.bottom, 24)
        if let due = info?.deletionDueAt { deletionBanner(due, model) }
        if let message = model.error {
            Text(message).font(.inter(12.5)).foregroundStyle(Color(hexString: "#E5484D")).padding(.bottom, 12)
        } else if let notice = model.notice {
            Text(notice).font(.inter(12.5)).foregroundStyle(Color.cText2).padding(.bottom, 12)
        }

        SettingsSection(title: "General") {
            SettingsRow(label: "Logo", detail: "Shown in the workspace menu. PNG, JPEG or GIF; a square image works best.") {
                HStack(spacing: 10) {
                    WorkspaceLogo(info: info, size: 36)
                    #if os(macOS)
                    if editable { BarButton(title: info?.logoUrl == nil ? "Upload" : "Change") { model.chooseLogo(app) }.fixedSize() }
                    #endif
                    if editable, info?.logoUrl != nil { BarButton(title: "Remove") { Task { await model.update(app, ["logo_url": NSNull()]) } }.fixedSize() }
                }
            }
            SettingsRow(label: "Workspace name") {
                CommitField(placeholder: "Name", value: info?.name ?? "") { v in Task { await model.update(app, ["name": v]) } }
                    .disabled(!editable)
            }
            SettingsRow(label: "Workspace URL", detail: "Lower-case letters, digits and dashes.", last: true) {
                HStack(spacing: 4) {
                    Text(urlPrefix).font(.inter(13)).foregroundStyle(Color.cText3).lineLimit(1)
                    CommitField(placeholder: "url-key", value: info?.urlKey ?? "", width: 150, transform: { $0.lowercased().replacingOccurrences(of: " ", with: "-") }) { v in
                        guard WorkspaceRules.validURLKey(v) else { model.error = "The URL uses 3-40 lower-case letters, digits and single dashes."; return }
                        Task { await model.update(app, ["url_key": v]) }
                    }
                    .disabled(!editable)
                }
            }
        }

        SettingsSection(title: "Time and region", detail: "Quarters, halves and years in project and initiative dates count from the month the fiscal year starts.") {
            SettingsRow(label: "Fiscal year starts in", last: true) {
                Menu {
                    ForEach(1...12, id: \.self) { m in
                        Button(WorkspaceRules.monthNames[m - 1]) { Task { await model.update(app, ["fiscal_year_start_month": m]) } }
                    }
                } label: {
                    HStack(spacing: 6) {
                        Text(WorkspaceRules.monthNames[(info?.fiscalYearStartMonth ?? 1) - 1]).font(.inter(13))
                        Glyph(name: "chevron-down", size: 12)
                    }
                    .foregroundStyle(Color.cText).padding(.horizontal, 9).frame(height: 28)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().disabled(!editable)
            }
        }

        WorkspaceHomeSection().id("onboarding")  // new-member onboarding: default home and welcome message (KeyboardNav.swift)

        if editable {
            joining(model).id("joining")
            announcementsSection(model).id("announcements")
        }
        if model.admin?.mayDelete == true || info?.deletionDueAt != nil { dangerZone(model, info).id("delete") }

        Color.clear.frame(height: 1)
            .task(id: "\(app.workspace.meId ?? "")|\(app.sync.config?.url.absoluteString ?? "")") { await model.load(app) }
    }

    private var urlPrefix: String {
        guard let url = app.sync.config?.url else { return "" }
        return (url.host ?? "") + (url.port.map { ":\($0)" } ?? "") + "/"
    }

    // MARK: Joining

    @ViewBuilder
    private func joining(_ model: WorkspaceSettingsModel) -> some View {
        @Bindable var model = model
        SettingsSection(title: "Joining", detail: "Besides invites: people with an approved email address, or anyone holding the invite link, can join as members. They confirm their address with an emailed code.") {
            VStack(alignment: .leading, spacing: 8) {
                Text("Approved email domains").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text("Anyone with an address on these domains can join without an invite. People who left or were suspended still need an admin.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 8) {
                    TextField("example.com, example.org", text: $model.domainsDraft)
                        .textFieldStyle(.plain).font(.inter(13)).padding(.horizontal, 9).frame(height: 28)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        .onSubmit { Task { await model.saveDomains(app) } }
                    BarButton(title: "Save") { Task { await model.saveDomains(app) } }.fixedSize()
                }
                if let domains = model.admin?.approvedDomains, !domains.isEmpty {
                    HStack(spacing: 6) {
                        ForEach(domains, id: \.self) { d in
                            Text("@" + d).font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                                .padding(.horizontal, 8).frame(height: 22).background(Color.cSelected, in: Capsule())
                        }
                    }
                }
            }
            .padding(14)
            .overlay(alignment: .bottom) { SettingsDivider() }
            VStack(alignment: .leading, spacing: 8) {
                Text("Invite link").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text("A link anyone can use, as often as needed. Resetting it makes the old link stop working at once.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                if let link = model.admin?.inviteLink {
                    HStack(spacing: 8) {
                        Text(link).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText).lineLimit(1).truncationMode(.middle)
                            .textSelection(.enabled)
                            .padding(.horizontal, 9).frame(maxWidth: .infinity, minHeight: 28, alignment: .leading)
                            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        BarButton(title: "Copy", glyph: "copy") { app.copy(link) }.fixedSize()
                        BarButton(title: "Reset") { Task { await model.resetLink(app) } }.fixedSize()
                        BarButton(title: "Turn off") { Task { await model.disableLink(app) } }.fixedSize()
                    }
                } else {
                    BarButton(title: "Create invite link", glyph: "link") { Task { await model.resetLink(app) } }.fixedSize()
                }
            }
            .padding(14)
        }
    }

    // MARK: Announcements

    @ViewBuilder
    private func announcementsSection(_ model: WorkspaceSettingsModel) -> some View {
        @Bindable var model = model
        let ws = app.workspace
        SettingsSection(title: "Announcements", detail: "Tell everyone, or the members of some teams, something they should know. It arrives in their inbox, by email when email is set up, and in your chat channel when one is connected.") {
            VStack(alignment: .leading, spacing: 10) {
                TextField("Title", text: $model.announceTitle)
                    .textFieldStyle(.plain).font(.inter(14, .medium)).padding(.horizontal, 9).frame(height: 30)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                TextEditor(text: $model.announceBody).font(.inter(13)).frame(height: 80).scrollContentBackground(.hidden)
                    .padding(4).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                HStack(spacing: 8) {
                    Text("To").font(.inter(12.5)).foregroundStyle(Color.cText3)
                    Menu {
                        Button { model.announceTeams = [] } label: { Text(model.announceTeams.isEmpty ? "✓ Everyone" : "Everyone") }
                        Divider()
                        ForEach(ws.sortedTeams) { t in
                            Button { model.announceTeams.formSymmetricDifference([t.id]) } label: { Text((model.announceTeams.contains(t.id) ? "✓ " : "") + t.name) }
                        }
                    } label: {
                        HStack(spacing: 6) {
                            Glyph(name: model.announceTeams.isEmpty ? "users" : "hexagon", size: 13)
                            Text(audience(model, ws)).font(.inter(12.5, .medium)).lineLimit(1)
                            Glyph(name: "chevron-down", size: 11)
                        }
                        .foregroundStyle(Color.cText2).padding(.horizontal, 8).frame(height: 26)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                    Spacer()
                    BarButton(title: "Send announcement", prominent: true) { Task { await model.announce(app) } }.fixedSize()
                        .disabled(model.busy || model.announceTitle.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
            .padding(14)
            .overlay(alignment: .bottom) { SettingsDivider() }
            SettingsRow(label: "Chat channel", detail: model.admin?.chatWebhook == true ? "Connected. Announcements are posted there too." : "An incoming-webhook URL (Slack, Mattermost and others accept the same message).", last: model.announcements.isEmpty) {
                HStack(spacing: 6) {
                    TextField(model.admin?.chatWebhook == true ? "Replace webhook URL" : "https://hooks…", text: $model.chatDraft)
                        .textFieldStyle(.plain).font(.inter(12.5)).padding(.horizontal, 8).frame(width: 190, height: 28)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    BarButton(title: model.chatDraft.isEmpty && model.admin?.chatWebhook == true ? "Remove" : "Save") { Task { await model.saveChat(app) } }.fixedSize()
                }
            }
            ForEach(Array(model.announcements.prefix(5).enumerated()), id: \.element.id) { i, a in
                SettingsRow(label: a.title, detail: sentLine(a, ws), last: i == min(4, model.announcements.count - 1)) { EmptyView() }
            }
        }
    }

    private func audience(_ model: WorkspaceSettingsModel, _ ws: Workspace) -> String {
        if model.announceTeams.isEmpty { return "Everyone" }
        let names = ws.sortedTeams.filter { model.announceTeams.contains($0.id) }.map(\.name)
        return names.count <= 2 ? names.joined(separator: ", ") : "\(names.count) teams"
    }

    private func sentLine(_ a: Announcement, _ ws: Workspace) -> String {
        let to = a.teamIds.isEmpty ? "everyone" : a.teamIds.compactMap { ws.teams[$0]?.name }.joined(separator: ", ")
        let when = Dates.parse(a.createdAt).map(DateText.short) ?? ""
        return "\(when) · to \(to) · \(a.recipients) \(a.recipients == 1 ? "person" : "people")"
    }

    // MARK: Deletion

    private func deletionBanner(_ due: Date, _ model: WorkspaceSettingsModel) -> some View {
        HStack(spacing: 10) {
            Glyph(name: "trash-2", size: 14).foregroundStyle(Color(hexString: "#E5484D"))
            VStack(alignment: .leading, spacing: 2) {
                Text("This workspace will be deleted on \(DateText.moment(due)).").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text("Every issue, page, project, setting and account goes with it. Admins can cancel until then.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            if app.workspace.me?.isAdmin == true {
                BarButton(title: "Cancel deletion", prominent: true) { Task { await model.cancelDeletion(app) } }.fixedSize()
            }
        }
        .padding(12)
        .background(Color(hexString: "#E5484D").opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color(hexString: "#E5484D").opacity(0.35), lineWidth: 1))
        .padding(.bottom, 24)
    }

    @ViewBuilder
    private func dangerZone(_ model: WorkspaceSettingsModel, _ info: WorkspaceInfo?) -> some View {
        @Bindable var model = model
        SettingsSection(title: "Delete workspace", detail: "Deletes every issue, page, project, setting and account in this workspace for good. We email you a code to confirm; then admins have 48 hours to cancel.") {
            if info?.deletionDueAt != nil {
                SettingsRow(label: "Deletion scheduled", detail: "See the notice at the top of this page.", last: true) { EmptyView() }
            } else if model.admin?.deletionCodeSent == true {
                SettingsRow(label: "Confirmation code", detail: "Enter the 6-digit code we emailed you.", last: true) {
                    HStack(spacing: 6) {
                        TextField("123456", text: $model.deletionCode)
                            .textFieldStyle(.plain).font(.inter(13)).padding(.horizontal, 9).frame(width: 90, height: 28)
                            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        BarButton(title: "Delete in 48 hours", prominent: true) { Task { await model.confirmDeletion(app) } }.fixedSize()
                        BarButton(title: "Cancel") { Task { await model.cancelDeletion(app) } }.fixedSize()
                    }
                }
            } else {
                SettingsRow(label: "Delete this workspace", detail: model.admin?.email == false ? "Email isn't set up on this server, so the code can't be sent." : "Only owners can do this.", last: true) {
                    BarButton(title: "Delete workspace…") { Task { await model.requestDeletion(app) } }.fixedSize()
                        .disabled(model.admin?.email == false)
                }
            }
        }
    }
}

/// The detail pane for an announcement in the inbox.
struct AnnouncementDetail: View {
    @Environment(AppModel.self) private var app
    let notification: InboxNotification

    var body: some View {
        let ws = app.workspace
        let n = notification
        let who = n.actorId.flatMap { ws.users[$0] }
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 8) {
                WorkspaceLogo(info: ws.info, size: 18)
                Text("Announcement · \(ws.info?.name ?? "Workspace")").font(.inter(12.5, .medium)).foregroundStyle(Color.cText3)
            }
            Text(n.data["title"]?.string ?? "Announcement").font(.inter(20, .semibold)).foregroundStyle(Color.cText)
            HStack(spacing: 6) {
                Avatar(user: who, size: 18)
                Text("\(who?.name ?? "An admin") · \(DateText.moment(n.createdAt))").font(.inter(12.5)).foregroundStyle(Color.cText2)
            }
            if let body = n.data["body"]?.string, !body.isEmpty {
                Text(.init(body)).font(.inter(14)).foregroundStyle(Color.cText).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
            }
            Spacer()
        }
        .padding(28)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
}
