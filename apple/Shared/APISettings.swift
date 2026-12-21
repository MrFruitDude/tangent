import SwiftUI
import TangentKit

/// Settings › API: personal and scoped keys (API-03/04), apps you authorized (SEC-10), app
/// requests (SEC-17), apps you registered with secret rotation (API-06/07), and for admins every
/// key in the workspace (API-05). State lives on `AppModel` so automation drives the same calls.
@MainActor @Observable
final class APIAccessModel {
    var myKeys: [APIKey] = []
    var allKeys: [APIKey] = []
    var authorizations: [AppAuthorization] = []
    var requests: [AppRequest] = []
    var apps: [OAuthApp] = []
    var editingListing: String?
    var catalogID = ""
    var installPage = ""
    var showcase = ""

    func editListing(_ a: OAuthApp) {
        editingListing = a.id
        catalogID = a.catalogId ?? ""
        installPage = a.marketplaceInstallUrl ?? ""
        showcase = (a.showcase ?? []).joined(separator: "\n")
    }

    func reloadListing(_ id: String, _ app: AppModel) async {
        guard !busy else { return }
        await load(app)
        guard error == nil else { return }
        if let current = apps.first(where: { $0.id == id && $0.public }) {
            editListing(current)
        } else {
            editingListing = nil
        }
    }

    var submission: DirectoryAction { .submit(catalog: catalogID, install: installPage, images: showcase) }

    @discardableResult
    func changeListing(_ a: OAuthApp, _ action: DirectoryAction, _ app: AppModel) async -> Bool {
        guard !busy else { return false }
        return await run(app, "Couldn’t update the listing") { config in
            let updated = try await APIAccessAPI.changeListing(config, clientId: a.id, action: action)
            if let index = apps.firstIndex(where: { $0.id == a.id }) { apps[index] = updated }
            editingListing = nil
        }
    }

    var editingEvents: String?
    var eventSelection: Set<String> = []
    let streams = [
        ("AppUserNotification", "App notifications", "Assignments, mentions, comments, status changes and reactions."),
        ("PermissionChange", "Team access changes", "Teams added to or removed from the app’s access."),
        ("OAuthAuthorization", "Authorization revoked", "Someone disconnects the app or an admin uninstalls it."),
        ("IssueSLA", "Issue SLAs", "Deadlines set, at risk or breached.")
    ]

    func editEvents(_ client: OAuthApp) {
        editingEvents = client.id
        eventSelection = Set(client.webhookEvents ?? [])
    }

    @discardableResult
    func saveEvents(_ client: OAuthApp, _ app: AppModel) async -> Bool {
        guard editingEvents == client.id, !busy else { return false }
        let selection = eventSelection
        return await run(app, "Couldn't update webhook events") { c in
            let updated = try await APIAccessAPI.setWebhookEvents(c, clientId: client.id, events: selection)
            if let index = apps.firstIndex(where: { $0.id == client.id }) { apps[index] = updated }
            editingEvents = nil
        }
    }

    var error: String?
    var busy = false
    /// A key just minted, shown once.
    var minted: MintedKey?
    /// A secret just rotated, shown once: (app name, what, secret).
    var rotated: (app: String, what: String, secret: String)?
    // The new-key form.
    var label = ""
    var levels: Set<String> = []
    var teams: [String] = []
    var confirmRevokeAll = false
    /// A section to bring into view (`keys`, `authorized`, `requests`, `apps`, `workspace-keys`):
    /// automation scrolls with it, since it never synthesises scroll input.
    var scrollTarget: String?
    /// Settings › API › Webhooks (`WebhookSettings.swift`).
    let webhooks = WebhooksModel()

    func reset() {
        webhooks.reset()
        editingListing = nil
        catalogID = ""; installPage = ""; showcase = ""
        editingEvents = nil
        eventSelection = []
        myKeys = []; allKeys = []; authorizations = []; requests = []; apps = []; error = nil; minted = nil; rotated = nil
        label = ""; levels = []; teams = []; confirmRevokeAll = false
    }

    private func run(_ app: AppModel, _ what: String, _ body: (ServerConfig) async throws -> Void) async -> Bool {
        guard let config = app.sync.config else { return false }
        busy = true; defer { busy = false }
        do { try await body(config); error = nil; return true }
        catch { self.error = "\(what): \((error as? Membership.Failure)?.message ?? error.localizedDescription)"; return false }
    }

    func load(_ app: AppModel) async {
        let admin = app.workspace.me?.isAdmin == true
        _ = await run(app, "Couldn't load API settings") { c in
            myKeys = try await APIAccessAPI.myKeys(c)
            authorizations = try await APIAccessAPI.authorizations(c)
            requests = try await APIAccessAPI.requests(c)
            apps = try await APIAccessAPI.apps(c)
            allKeys = admin ? try await APIAccessAPI.allKeys(c) : []
        }
    }

    @discardableResult
    func mint(_ app: AppModel) async -> Bool {
        let ok = await run(app, "Couldn't create the key") { c in
            minted = try await APIAccessAPI.mint(c, label: label, levels: levels, teamIds: teams)
        }
        if ok { label = ""; levels = []; teams = []; await load(app) }
        return ok
    }

    @discardableResult
    func revoke(_ key: APIKey, anyone: Bool, _ app: AppModel) async -> Bool {
        let ok = await run(app, "Couldn't revoke the key") { c in try await APIAccessAPI.revokeKey(c, id: key.id, anyone: anyone) }
        if ok { if minted?.id == key.id { minted = nil }; await load(app) }
        return ok
    }

    @discardableResult
    func revokeAll(_ app: AppModel) async -> Int? {
        var n: Int?
        if await run(app, "Couldn't revoke the keys", { c in n = try await APIAccessAPI.revokeAll(c) }) { minted = nil; await load(app) }
        return n
    }

    @discardableResult
    func revokeAuthorization(_ a: AppAuthorization, _ app: AppModel) async -> Bool {
        let ok = await run(app, "Couldn't revoke \(a.name)") { c in try await APIAccessAPI.revokeAuthorization(c, clientId: a.clientId) }
        if ok { await load(app) }
        return ok
    }

    @discardableResult
    func decide(_ requestId: String, approve: Bool, _ app: AppModel) async -> Bool {
        let ok = await run(app, "Couldn't save the decision") { c in try await APIAccessAPI.decide(c, id: requestId, approve: approve) }
        if ok { await load(app) }
        return ok
    }

    @discardableResult
    func rotate(_ a: OAuthApp, signing: Bool, _ app: AppModel) async -> Bool {
        await run(app, "Couldn't rotate the secret") { c in
            let s = signing ? try await APIAccessAPI.rotateSigningSecret(c, clientId: a.clientId) : try await APIAccessAPI.rotateSecret(c, clientId: a.clientId)
            rotated = (a.name, signing ? "Webhook signing secret" : "Client secret", s)
        }
    }

    func request(_ id: String) -> AppRequest? { requests.first { $0.id == id } }
}

struct APISettings: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    @Environment(\.scenePhase) private var scenePhase
    @State private var copiedEditorID: String?
    @State private var registeringEditor = false
    @Environment(\.openSettings) private var openSettings

    var body: some View {
        let model = app.apiAccess
        let ws = app.workspace
        let admin = ws.me?.isAdmin == true
        ScrollViewReader { proxy in
            VStack(alignment: .leading, spacing: 0) {
                Text("API").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 24)
                personalKeys(model).id("keys")
                if let e = model.error { Text(e).font(.inter(12)).foregroundStyle(Color.red).padding(.top, -20).padding(.bottom, 24) }
                authorized(model).id("authorized")
                if admin || !model.requests.isEmpty { requestsSection(model, admin: admin, owner: APIAccessRules.canDecideAppRequests(ws.me)).id("requests") }
                appsSection(model).id("apps")
                if admin { WebhooksSection().id("webhooks") }
                if admin { workspaceKeys(model).id("workspace-keys") }
                SettingsSection(title: "Who may create keys and connect apps", detail: "Set the lowest role allowed in Members › Workspace permissions. Below it, members ask a workspace owner before connecting an outside app.") {
                    SettingsRow(label: "Workspace permissions", last: true) {
                        BarButton(title: "Open") { openSettings?(.members) }.fixedSize()
                    }
                }
            }
            .onChange(of: model.scrollTarget) { _, t in
                guard let t else { return }
                proxy.scrollTo(t, anchor: .top)
                model.scrollTarget = nil
            }
        }
        .task { await model.load(app) }
        #if os(macOS)
        .onChange(of: scenePhase) { _, phase in
            guard phase == .active, registeringEditor, !model.busy else { return }
            registeringEditor = false
            Task { await model.load(app) }
        }
        #endif
    }

    // MARK: Personal keys

    @ViewBuilder private func personalKeys(_ model: APIAccessModel) -> some View {
        let ws = app.workspace
        let mayMint = MemberRules.may("create_api_keys", me: ws.me, permissions: app.memberAdmin.permissions)
        SettingsSection(title: "Personal API keys", detail: "A key acts as you in scripts and tools through the GraphQL API. Limit it to some permissions or teams; a limited key works only on /graphql.") {
            ForEach(model.myKeys) { k in
                SettingsRow(label: k.label, detail: "\(summary(k)) · created \(created(k))") {
                    revokeButton { Task { await model.revoke(k, anyone: false, app) } }
                }
            }
            if let m = model.minted {
                SettingsRow(label: "New key \u{201C}\(m.label)\u{201D}", detail: "Shown once. Copy it now; revoke it if it leaks.") { SecretField(text: m.key) }
            }
            if mayMint {
                SettingsRow(label: "New key", last: true) { newKeyForm(model) }
            } else {
                SettingsRow(label: "Only admins can create keys", detail: "An admin changed this in Workspace permissions.", last: true) { EmptyView() }
            }
        }
    }

    private func newKeyForm(_ model: APIAccessModel) -> some View {
        @Bindable var model = model
        let ws = app.workspace
        return HStack(spacing: 6) {
            TextField("Label, e.g. Release script", text: $model.label).textFieldStyle(.plain).font(.inter(13))
                .padding(.horizontal, 9).frame(width: 170, height: 28)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            Menu {
                Button { model.levels = [] } label: { Text("Full access") + Text(model.levels.isEmpty ? "  ✓" : "") }
                Divider()
                ForEach(APIAccessRules.levels, id: \.key) { l in
                    Button { toggle(&model.levels, l.key) } label: { Text(l.title) + Text(model.levels.contains(l.key) ? "  ✓" : "") }
                        .disabled(l.key == "admin" && !model.teams.isEmpty)
                }
            } label: { Chip { Text(levelSummary(model)).lineLimit(1) } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            Menu {
                Button { model.teams = [] } label: { Text("All teams") + Text(model.teams.isEmpty ? "  ✓" : "") }
                Divider()
                // Teams in use, plus any out of use the key is still limited to so it can be taken off.
                ForEach(ws.allTeamsSorted.filter { $0.isActive || model.teams.contains($0.id) }) { t in
                    Button {
                        if let i = model.teams.firstIndex(of: t.id) { model.teams.remove(at: i) } else { model.teams.append(t.id); model.levels.remove("admin") }
                    } label: { Text(t.name) + Text(model.teams.contains(t.id) ? "  ✓" : "") }
                }
            } label: { Chip { Text(model.teams.isEmpty ? "All teams" : model.teams.compactMap { ws.teams[$0]?.key }.joined(separator: ", ")).lineLimit(1) } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            BarButton(title: "Create", prominent: true) { Task { await model.mint(app) } }.fixedSize().disabled(model.busy)
        }
    }

    private func levelSummary(_ model: APIAccessModel) -> String {
        guard let s = APIAccessRules.scopes(levels: model.levels, teamIds: model.teams) else { return "Full access" }
        return s.map(APIAccessRules.title).joined(separator: ", ")
    }

    // MARK: Authorized apps (SEC-10)

    @ViewBuilder private func authorized(_ model: APIAccessModel) -> some View {
        SettingsSection(title: "Authorized apps", detail: "Apps you let act as you. Revoking one ends every token it holds for you.") {
            if model.authorizations.isEmpty {
                SettingsRow(label: "No apps", detail: "Apps you authorize from their consent screen appear here.", last: true) { EmptyView() }
            }
            ForEach(Array(model.authorizations.enumerated()), id: \.element.id) { i, a in
                SettingsRow(label: a.name, detail: ([a.developer].compactMap { $0 } + [a.scopes.map(APIAccessRules.title).joined(separator: ", ")]
                                                    + [a.teamIds.map { ids in "Only " + ids.map { app.workspace.teams[$0]?.key ?? "a hidden team" }.joined(separator: ", ") }].compactMap { $0 }
                                                    + ["since \(date(a.authorizedAt))"]).joined(separator: " · "),
                            last: i == model.authorizations.count - 1) {
                    revokeButton { Task { await model.revokeAuthorization(a, app) } }
                }
            }
        }
    }

    // MARK: Requests (SEC-17)

    @ViewBuilder private func requestsSection(_ model: APIAccessModel, admin: Bool, owner: Bool) -> some View {
        let detail = owner ? "Members ask before connecting an outside app when Workspace permissions require it. Approving lets every member authorize that app."
            : admin ? "Members ask before connecting an outside app when Workspace permissions require it. Only the workspace owner can approve or decline." : "Your requests to use outside apps."
        SettingsSection(title: "App requests", detail: detail) {
            if model.requests.isEmpty {
                SettingsRow(label: "No requests", last: true) { EmptyView() }
            }
            ForEach(Array(model.requests.enumerated()), id: \.element.id) { i, r in
                SettingsRow(label: "\(r.requesterName) \u{2192} \(r.appName)", detail: "\u{201C}\(r.reason)\u{201D} · \(r.scopes.map(APIAccessRules.title).joined(separator: ", ")) · \(date(r.createdAt))", last: i == model.requests.count - 1) {
                    if r.isPending && owner {
                        HStack(spacing: 6) {
                            BarButton(title: "Decline") { Task { await model.decide(r.id, approve: false, app) } }.fixedSize()
                            BarButton(title: "Approve", prominent: true) { Task { await model.decide(r.id, approve: true, app) } }.fixedSize()
                        }
                    } else {
                        Text(r.status.capitalized).font(.inter(12.5, .medium)).foregroundStyle(r.status == "approved" ? Color.cAccent : Color.cText3)
                    }
                }
            }
        }
    }

    // MARK: Your apps (API-06, API-07, API-11)

    @ViewBuilder private func appsSection(_ model: APIAccessModel) -> some View {
        let server = app.sync.serverURL
        SettingsSection(title: app.workspace.me?.isAdmin == true ? "OAuth apps" : "Your OAuth apps", detail: "Apps registered on this server. Rotating a secret stops the old one at once.") {
            ForEach(model.apps) { a in
                SettingsRow(label: a.name, detail: appDetail(a)) {
                    HStack(spacing: 6) {
                        BarButton(title: "New client secret") { Task { await model.rotate(a, signing: false, app) } }.fixedSize()
                        if a.webhookUrl?.isEmpty == false {
                            BarButton(title: "New signing secret") { Task { await model.rotate(a, signing: true, app) } }.fixedSize()
                        }
                    }
                }
                #if os(macOS)
                if let server, let setup = APIAccessAPI.editorSetup(server, clientID: a.clientId, callbacks: a.redirectUris) {
                    SettingsRow(label: "VS Code", detail: "Paste this setup link into Tangent Connect when signing in.") {
                        BarButton(title: copiedEditorID == a.id ? "Copied" : "Copy setup link") {
                            app.copy(setup)
                            copiedEditorID = a.id
                        }.fixedSize()
                    }.task(id: copiedEditorID) {
                        guard copiedEditorID == a.id else { return }
                        try? await Task.sleep(for: .seconds(2))
                        if !Task.isCancelled { copiedEditorID = nil }
                    }
                }
                #endif
                if a.public, let revision = a.listingRevision {
                    listingRows(model, client: a, revision: revision)
                }
                if a.webhookUrl?.isEmpty == false, let events = a.webhookEvents {
                    eventRows(model, client: a, events: events)
                }
            }
            if let r = model.rotated {
                SettingsRow(label: "\(r.what) for \(r.app)", detail: "Shown once. Update the app now.") { SecretField(text: r.secret) }
            }
            SettingsRow(label: "Register an app", detail: "Opens the new-app form in your browser. Tools can prefill it from a link or a manifest.", last: true) {
                HStack(spacing: 6) {
                    if let s = server, let u = APIAccessAPI.directoryURL(s) { BarButton(title: "App directory") { openURL(u) }.fixedSize() }
                    #if os(macOS)
                    if let s = server, let u = APIAccessAPI.editorRegistrationURL(s) {
                        BarButton(title: "VS Code") {
                            registeringEditor = true
                            openURL(u)
                        }.fixedSize().help("Register Tangent Connect for VS Code and Insiders")
                    }
                    #endif
                    if let s = server, let u = APIAccessAPI.newAppURL(s) { BarButton(title: "New app", glyph: "plus") { openURL(u) }.fixedSize() }
                }
            }
        }
    }

    @ViewBuilder private func listingRows(_ model: APIAccessModel, client a: OAuthApp, revision: String) -> some View {
        let reviewing = a.listing == "submitted" && app.workspace.me?.isAdmin == true
        let published = a.listing == "listed"
        let label = reviewing ? "Review" : published || a.listing == "submitted" ? "Manage" : "Submit listing"
        let scope = a.marketplaceInstallUrl == nil ? "Workspace directory" : "Workspace directory and shared marketplace"
        let status = ["none": "Unlisted", "listed": "Published", "submitted": "In review", "rejected": "Declined"][a.listing] ?? a.listing
        SettingsRow(label: "Directory listing", detail: status + " · " + scope) {
            if model.editingListing == a.id {
                BarButton(title: "Close") { model.editingListing = nil }.disabled(model.busy)
            } else {
                BarButton(title: label) { model.editListing(a) }
                    .disabled(model.busy || model.editingListing != nil)
                    .accessibilityLabel(label + " for " + a.name)
            }
        }
        if model.editingListing == a.id {
            listingEditor(model, client: a, review: reviewing ? revision : nil)
        }
    }

    private func listingEditor(_ model: APIAccessModel, client a: OAuthApp, review: String?) -> some View {
        @Bindable var model = model
        return VStack(alignment: .leading, spacing: 10) {
            Text([a.name, a.developer, a.description].compactMap { $0 }.joined(separator: " · ")).font(.inter(13, .medium))
            Text("Access · " + a.scopes.map(APIAccessRules.title).joined(separator: ", "))
            Text("Callbacks · " + a.redirectUris.joined(separator: ", ")).textSelection(.enabled)
            if let icon = a.iconUrl { Text("Icon · " + icon).textSelection(.enabled) }
            if let developer = a.developerUrl { Text("Publisher · " + developer).textSelection(.enabled) }
            if let review {
                if let key = a.catalogId { Text("Catalog entry · " + key) }
                if let url = a.marketplaceInstallUrl { Text("Publisher install page · " + url).textSelection(.enabled) }
                ForEach(Array((a.showcase ?? []).enumerated()), id: \.offset) { index, image in
                    Text("Screenshot \(index + 1) · " + image).textSelection(.enabled)
                }
                Text("Verify the publisher, links and requested permissions before publishing.").foregroundStyle(Color.cText3)
                HStack {
                    BarButton(title: "Decline") { Task { await model.changeListing(a, .review(approve: false, revision: review), app) } }
                    BarButton(title: "Publish", prominent: true) { Task { await model.changeListing(a, .review(approve: true, revision: review), app) } }
                }
            } else {
                Text("Leave the install page blank to list only on this server. For the shared marketplace, use an HTTPS page on your callback domain.")
                Text("Publisher install page").foregroundStyle(Color.cText3)
                TextField("Publisher install page (optional)", text: $model.installPage).textFieldStyle(.roundedBorder)
                Text("Catalog ID").foregroundStyle(Color.cText3)
                TextField("Third-party OAuth catalog ID (optional)", text: $model.catalogID).textFieldStyle(.roundedBorder)
                Text("Showcase").foregroundStyle(Color.cText3)
                TextField("Up to six screenshot URLs, one per line", text: $model.showcase, axis: .vertical)
                    .lineLimit(2...6).textFieldStyle(.roundedBorder)
                if a.listing == "listed" {
                    Text("Submitting changes hides the listing until an admin approves it again.").foregroundStyle(Color.cText3)
                }
                HStack {
                    if a.listing == "listed" || a.listing == "submitted" {
                        BarButton(title: "Withdraw") { Task { await model.changeListing(a, .withdraw, app) } }
                    }
                    BarButton(title: "Submit for review", prominent: true) { Task { await model.changeListing(a, model.submission, app) } }
                }
            }
            if let error = model.error {
                HStack {
                    Text(error).foregroundStyle(.red)
                    if review != nil {
                        BarButton(title: "Reload") { Task { await model.reloadListing(a.id, app) } }
                    }
                }
            }
        }
        .disabled(model.busy).font(.inter(12.5)).foregroundStyle(Color.cText2)
        .frame(maxWidth: .infinity, alignment: .leading).padding(14).background(Color.cPanel)
    }

    @ViewBuilder private func eventRows(_ model: APIAccessModel, client: OAuthApp, events: [String]) -> some View {
        let editing = model.editingEvents == client.id
        let count = editing ? model.eventSelection.count : events.count
        let detail = count == 0 ? "No optional events. Data and agent events continue." : "\(count) of \(model.streams.count) optional streams selected"
        SettingsRow(label: "Webhook events", detail: detail) {
            if editing {
                HStack(spacing: 6) {
                    BarButton(title: "Cancel") { model.editingEvents = nil }
                    BarButton(title: "Save", prominent: true) { Task { await model.saveEvents(client, app) } }
                        .disabled(model.eventSelection == Set(events))
                }.disabled(model.busy)
            } else {
                BarButton(title: "Choose events") { model.editEvents(client) }
                    .disabled(model.busy || model.editingEvents != nil)
                    .accessibilityLabel("Choose webhook events for \(client.name)")
            }
        }
        if editing {
            ForEach(model.streams, id: \.0) { stream in
                SettingsRow(label: stream.1, detail: stream.2) {
                    Toggle(stream.1, isOn: Binding(get: { model.eventSelection.contains(stream.0) }, set: { on in
                        if on { model.eventSelection.insert(stream.0) } else { model.eventSelection.remove(stream.0) }
                    })).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(model.busy)
                }
            }
            if let error = model.error {
                Text(error).font(.inter(12)).foregroundStyle(.red).padding(12)
            }
        }
    }

    private func appDetail(_ a: OAuthApp) -> String {
        var parts = [a.public ? "Public" : "Private"]
        if a.listing == "listed" { parts.append("in the directory") } else if a.listing == "submitted" { parts.append("listing in review") }
        if let i = a.installed { parts.append("installed with \(i.scopes.map(APIAccessRules.title).joined(separator: ", "))") }
        if a.clientCredentials { parts.append("client credentials on") }
        parts.append(a.authorizedUsers == 1 ? "1 person" : "\(a.authorizedUsers) people")
        return parts.joined(separator: " · ")
    }

    // MARK: Workspace keys (API-05)

    @ViewBuilder private func workspaceKeys(_ model: APIAccessModel) -> some View {
        @Bindable var model = model
        SettingsSection(title: "Workspace API keys", detail: "Every member's keys. Revoking one stops it at once.") {
            if model.allKeys.isEmpty {
                SettingsRow(label: "No keys", last: true) { EmptyView() }
            }
            ForEach(model.allKeys) { k in
                SettingsRow(label: k.label, detail: "\(k.userName) · \(summary(k)) · created \(created(k))") {
                    revokeButton { Task { await model.revoke(k, anyone: true, app) } }
                }
            }
            if !model.allKeys.isEmpty {
                SettingsRow(label: "Download the list", detail: "Labels, owners, permissions and teams as CSV; never the keys themselves.") {
                    BarButton(title: "Export CSV", glyph: "download") { Task { await ExportUI.shared.exportTable(.apiKeys, app) } }.fixedSize()
                }
                SettingsRow(label: "Revoke every key", detail: "Scripts and tools using any key stop working until people make new ones.", last: true) {
                    Button("Revoke all", role: .destructive) { model.confirmRevokeAll = true }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                }
            }
        }
        .confirmationDialog("Revoke all \(model.allKeys.count) API keys?", isPresented: $model.confirmRevokeAll) {
            Button("Revoke all", role: .destructive) { Task { await model.revokeAll(app) } }
        }
    }

    // MARK: Pieces

    private func revokeButton(_ action: @escaping () -> Void) -> some View {
        Button("Revoke", role: .destructive, action: action).buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
    }

    private func summary(_ k: APIKey) -> String {
        APIAccessRules.summary(scopes: k.scopes, teamIds: k.teamIds) { app.workspace.teams[$0]?.key }
    }

    private func created(_ k: APIKey) -> String { date(k.createdAt) }

    private func date(_ s: String) -> String { ISO8601DateFormatter.flexible(s).map { DateText.relative($0) } ?? s }

    private func toggle(_ set: inout Set<String>, _ v: String) {
        if set.contains(v) { set.remove(v) } else { set.insert(v) }
    }
}

/// A secret shown once: monospaced, selectable, with a copy button.
struct SecretField: View {
    @Environment(AppModel.self) private var app
    let text: String
    var body: some View {
        HStack(spacing: 6) {
            Text(text).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).lineLimit(1).truncationMode(.middle)
                .textSelection(.enabled)
            Button { app.copy(text) } label: { Glyph(name: "copy", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain).help("Copy")
        }
        .padding(.horizontal, 9).frame(width: 300, height: 28, alignment: .leading)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

/// The inbox's detail pane for an app request notification: who asked for which app and why,
/// with Approve and Decline for the workspace owner while it is pending (MEM-07).
struct AppRequestDetail: View {
    @Environment(AppModel.self) private var app
    let notification: InboxNotification

    var body: some View {
        let ws = app.workspace
        let n = notification
        let who = n.actorId.flatMap { ws.users[$0]?.name } ?? "Someone"
        let requestId = n.data["request_id"]?.string
        let request = requestId.flatMap { app.apiAccess.request($0) }
        VStack(alignment: .leading, spacing: 14) {
            Text(n.kind.title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText3)
            Text(n.data["app_name"]?.string ?? "App").font(.inter(20, .semibold)).foregroundStyle(Color.cText)
            Text(n.appRequestSentence(who: who)).font(.inter(13.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            if let request {
                Text("Permissions: \(request.scopes.map(APIAccessRules.title).joined(separator: ", "))").font(.inter(12.5)).foregroundStyle(Color.cText3)
                if request.isPending && APIAccessRules.canDecideAppRequests(ws.me) && n.kind == .appRequest {
                    HStack(spacing: 8) {
                        BarButton(title: "Decline") { Task { await app.apiAccess.decide(request.id, approve: false, app) } }.fixedSize()
                        BarButton(title: "Approve", prominent: true) { Task { await app.apiAccess.decide(request.id, approve: true, app) } }.fixedSize()
                    }
                } else {
                    Text("Status: \(request.status.capitalized)").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    if request.isPending && n.kind == .appRequest {
                        Text("Only the workspace owner can approve or decline app requests.").font(.inter(12.5)).foregroundStyle(Color.cText3)
                    }
                }
            }
            Spacer()
        }
        .padding(28)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .task(id: n.id) { await app.apiAccess.load(app) }
    }
}
