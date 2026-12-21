import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

// External MCP connectors (AI-51 to AI-56): the admin page (Settings › MCP connectors under
// Administration), the list in Agent personalization and in a team's settings (Agent
// connectors), and the pieces automations use (AUTO-23 to AUTO-25). The server is
// server/src/agent/connectors.rs; these pages only call it.

@MainActor @Observable
final class ConnectorsModel {
    static let shared = ConnectorsModel()

    var state = ConnectorsState()
    var loaded = false
    var error: String?
    /// The connector whose details are open, and whether its whole tool list shows.
    var expanded: String?
    var showAllTools = false
    /// The add panel and where it adds (`workspace`, `personal`, `team`).
    var adding: AddForm?
    /// A sign-in opened in the browser for this connector: the list refreshes until it lands.
    var waitingFor: String?
    /// Adding one of my own connectors connects it right away (the automation port adds without).
    var connectAfterAdd = true
    /// Opens a sign-in page (the browser). The automation port swaps in a headless follower.
    var openSignIn: (URL) -> Void = { url in
        // Only web pages: never a file, an app or a script the server named.
        guard ConnectorRules.signInURL(url.absoluteString) != nil else { return }
        #if os(macOS)
        NSWorkspace.shared.open(url)
        #else
        UIApplication.shared.open(url)
        #endif
    }

    struct AddForm: Equatable {
        var scope: String
        var teamId: String?
        var query = ""
        var custom = false
        var url = ""
        var name = ""
        var advanced = false
        /// `oauth`, `custom_oauth` or `headers`.
        var auth = "oauth"
        var clientId = ""
        var clientSecret = ""
        var headers = ""
        var error: String?
    }

    func reset() { state = ConnectorsState(); loaded = false; error = nil; expanded = nil; adding = nil; waitingFor = nil }

    func load(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        do {
            state = try await ConnectorsAPI.state(c)
            loaded = true
            error = nil
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
        }
    }

    @discardableResult
    private func run(_ app: AppModel, _ what: String, _ body: (ServerConfig) async throws -> Void) async -> Bool {
        guard let c = app.sync.config else { error = "\(what): not connected"; return false }
        do {
            try await body(c)
            error = nil
            await load(app)
            return true
        } catch {
            self.error = "\(what): \((error as? Membership.Failure)?.message ?? error.localizedDescription)"
            await load(app)
            return false
        }
    }

    func setPolicy(_ app: AppModel, enabled: Bool? = nil, mode: String? = nil) async {
        await run(app, "Couldn't change MCP connectors") { c in try await ConnectorsAPI.setPolicy(c, enabled: enabled, mode: mode) }
    }

    /// Add from the catalog (`catalogKey`) or the custom form; returns the new connector.
    @discardableResult
    func add(_ app: AppModel, form: AddForm, catalogKey: String? = nil) async -> MCPConnector? {
        guard let c = app.sync.config else { return nil }
        do {
            let headersAuth = form.custom && form.advanced && form.auth == "headers"
            let k = try await ConnectorsAPI.add(c, url: catalogKey == nil ? form.url.trimmingCharacters(in: .whitespaces) : nil, catalogKey: catalogKey,
                                                name: catalogKey == nil ? form.name.trimmingCharacters(in: .whitespaces) : nil, scope: form.scope, teamId: form.teamId,
                                                auth: catalogKey == nil ? (form.advanced ? form.auth : "oauth") : nil,
                                                clientId: form.auth == "custom_oauth" ? form.clientId : nil, clientSecret: form.auth == "custom_oauth" ? form.clientSecret : nil)
            adding = nil
            error = nil
            await load(app)
            // A person's own connector: connect it right away (with the headers they typed).
            if form.scope != "workspace" && connectAfterAdd {
                await connect(app, k, headers: headersAuth ? ConnectorRules.headers(form.headers) : [:])
            }
            return k
        } catch {
            adding?.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            return nil
        }
    }

    /// Connect my account: at once (no sign-in, or headers), or by signing in in the browser.
    func connect(_ app: AppModel, _ k: MCPConnector, headers: [String: String] = [:]) async {
        guard let c = app.sync.config else { return }
        do {
            switch try await ConnectorsAPI.connect(c, id: k.id, headers: headers) {
            case .connected:
                expanded = k.id
                await load(app)
            case .signIn(let url):
                guard ConnectorRules.signInURL(url.absoluteString) != nil else {
                    error = "Couldn't connect \(k.name): the server sent a sign-in address Tangent won't open"
                    return
                }
                waitingFor = k.id
                openSignIn(url)
                // The sign-in comes back to the server; check until the account shows up.
                for _ in 0..<90 where waitingFor == k.id {
                    try? await Task.sleep(for: .seconds(2))
                    await load(app)
                    if state.connectors.first(where: { $0.id == k.id })?.account?.status == "connected" { break }
                }
                if waitingFor == k.id { waitingFor = nil }
                expanded = k.id
            }
            error = nil
        } catch {
            self.error = "Couldn't connect \(k.name): \((error as? Membership.Failure)?.message ?? error.localizedDescription)"
        }
    }

    func disconnect(_ app: AppModel, _ k: MCPConnector) async {
        await run(app, "Couldn't disconnect \(k.name)") { c in try await ConnectorsAPI.disconnect(c, id: k.id) }
    }

    func remove(_ app: AppModel, _ k: MCPConnector) async {
        await run(app, "Couldn't remove \(k.name)") { c in try await ConnectorsAPI.remove(c, id: k.id) }
    }

    func refreshTools(_ app: AppModel, _ k: MCPConnector) async {
        await run(app, "Couldn't list \(k.name)'s tools") { c in _ = try await ConnectorsAPI.refreshTools(c, id: k.id) }
    }

    func toggle(_ k: MCPConnector) {
        if expanded == k.id { expanded = nil } else { expanded = k.id; showAllTools = false }
    }

    /// Approve or deny a connector call a run waits on (AUTO-25).
    func decide(_ app: AppModel, run: String, approval: String, approve: Bool) async -> Bool {
        guard let c = app.sync.config else { return false }
        do {
            try await ConnectorsAPI.decide(c, run: run, approval: approval, approve: approve)
            error = nil
            return true
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            return false
        }
    }
}

// MARK: - Settings › MCP connectors (admins, AI-52)

struct MCPConnectorsAdminPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let model = ConnectorsModel.shared
        let s = model.state
        let directory = ConnectorRules.directory(s)
        VStack(alignment: .leading, spacing: 24) {
            HStack(spacing: 12) {
                Text("MCP connectors").font(.inter(22, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                Toggle("Enable connectors", isOn: Binding(get: { s.policy.enabled }, set: { on in
                    Task { await model.setPolicy(app, enabled: on) }
                })).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(!s.canAdmin)
                    .help("Allow agents to use external tools in this workspace")
            }.id("policy")
            if let e = model.error {
                HStack {
                    Text(e).foregroundStyle(Color.cText)
                    Spacer()
                    Button("Retry") { Task { await model.load(app) } }
                }
            }
            if !model.loaded && model.error == nil {
                ProgressView().controlSize(.small)
            } else if !s.policy.enabled {
                Text(s.canAdmin ? "Turn on connectors to let agents use external tools." : "Connectors are off for this workspace.")
                    .font(.inter(13)).foregroundStyle(Color.cText2)
            } else {
                HStack {
                    Text("Members can add").font(.inter(13.5, .medium))
                    Spacer()
                    Picker("Members can add", selection: Binding(get: { s.policy.mode }, set: { m in
                        Task { await model.setPolicy(app, mode: m) }
                    })) {
                        Text("Any connector").tag("all")
                        Text("Directory only").tag("directory")
                    }.labelsHidden().pickerStyle(.menu).disabled(!s.canAdmin).frame(maxWidth: 180)
                }
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text("Workspace directory").font(.inter(15, .semibold))
                        Spacer()
                        if s.canAdmin && model.adding?.scope != "workspace" {
                            BarButton(title: "Add connector", glyph: "plus", prominent: true) {
                                model.adding = .init(scope: "workspace")
                            }
                        }
                    }
                    if let form = model.adding, form.scope == "workspace" {
                        ConnectorAddPanel(form: form)
                    } else if directory.isEmpty {
                        Text("No shared connectors").font(.inter(13)).foregroundStyle(Color.cText2).padding(.vertical, 8)
                    }
                    ForEach(directory) { k in DirectoryRow(connector: k, canEdit: s.canAdmin) }
                }.id("directory")
            }
        }
        .task { await model.load(app) }
    }
}

/// A directory entry on the admin page: name, address and how people sign in.
private struct DirectoryRow: View {
    @Environment(AppModel.self) private var app
    let connector: MCPConnector
    let canEdit: Bool
    @State private var confirmingRemoval = false

    var body: some View {
        HStack(spacing: 10) {
            ConnectorMark(name: connector.catalogKey == nil ? "" : connector.name)
            VStack(alignment: .leading, spacing: 2) {
                Text(connector.name).lineLimit(1).help(connector.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text("\(connector.url) · \(ConnectorRules.authTitle(connector.auth))").font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1).truncationMode(.middle)
            }
            Spacer()
            if canEdit {
                Button("Remove") { confirmingRemoval = true }
                    .confirmationDialog("Remove \(connector.name) from the workspace directory?", isPresented: $confirmingRemoval) {
                        Button("Remove", role: .destructive) { Task { await ConnectorsModel.shared.remove(app, connector) } }
                    }
                    .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
            }
        }
        .padding(.horizontal, 14).frame(minHeight: 48)
        .overlay(alignment: .bottom) { SettingsDivider() }
    }
}

// MARK: - Agent personalization › MCP connectors (AI-53, AI-54, AI-55) and team connectors (AI-56)

struct AgentConnectorsSection: View {
    @Environment(AppModel.self) private var app
    /// nil: my connectors (Agent personalization); a team: its shared connectors.
    let teamId: String?

    var body: some View {
        let model = ConnectorsModel.shared
        let s = model.state
        let list = teamId.map { ConnectorRules.team(s, $0) } ?? ConnectorRules.mine(s, me: app.workspace.meId)
        let scope = teamId == nil ? "personal" : "team"
        let mayAdd = s.policy.enabled && (teamId.map { ConnectorRules.mayShare(s, team: $0) } ?? true) && app.workspace.me?.isGuest != true
        SettingsSection(title: teamId == nil ? "MCP connectors" : "Agent connectors",
                        detail: teamId == nil
                            ? "Services the agent can use for you. Connect your own account, then ask the agent to use a service by name."
                            : "MCP connectors shared with this team. Each member connects their own account.") {
            if !s.policy.enabled, model.loaded {
                Text("Connectors are off in workspace settings.").font(.inter(12.5)).foregroundStyle(Color.cText3)
                    .padding(.horizontal, 14).padding(.vertical, 12).frame(maxWidth: .infinity, alignment: .leading)
            } else if list.isEmpty, model.adding.map({ $0.scope == scope && $0.teamId == teamId }) != true {
                Text(teamId == nil ? "No connectors yet." : "No connectors shared with this team yet.").font(.inter(12.5)).foregroundStyle(Color.cText3)
                    .padding(.horizontal, 14).padding(.vertical, 12).frame(maxWidth: .infinity, alignment: .leading)
            }
            ForEach(list) { k in ConnectorRow(connector: k) }
            if let f = model.adding, f.scope == scope, f.teamId == teamId {
                ConnectorAddPanel(form: f)
            } else if mayAdd {
                AddConnectorButton(title: teamId == nil ? "Add connector" : "Share a connector") { model.adding = .init(scope: scope, teamId: teamId) }
            }
            if let e = model.error, model.loaded {
                Text(e).font(.inter(12)).foregroundStyle(Color.red).padding(.horizontal, 14).padding(.vertical, 8).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .task { await model.load(app) }
    }
}

private struct AddConnectorButton: View {
    let title: String
    let action: () -> Void
    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                Image(systemName: "plus").font(.system(size: 11, weight: .medium))
                Text(title).font(.inter(12.5, .medium))
            }
            .foregroundStyle(Color.cText2).padding(.horizontal, 14).frame(height: 36).frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

/// Use the unmodified application icon when the corresponding Mac app is installed.
/// Other entries use a neutral service glyph. No vendor artwork or remote image requests.
struct ConnectorMark: View {
    let name: String
    var size: CGFloat = 24

    #if os(macOS)
    private static let icons: [String: NSImage] = [
        "linear": "com.linear", "figma": "com.figma.Desktop", "slack": "com.tinyspeck.slackmacgap",
        "discord": "com.hnc.Discord", "github": "com.github.GitHubClient", "notion": "notion.id",
        "microsoft teams": "com.microsoft.teams2", "zoom": "us.zoom.xos", "dropbox": "com.getdropbox.dropbox",
        "visual studio code": "com.microsoft.VSCode", "safari": "com.apple.Safari"
    ].compactMapValues { id in
        guard let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: id) else { return nil }
        return NSWorkspace.shared.icon(forFile: url.path)
    }
    #endif

    var body: some View {
        #if os(macOS)
        if !AppModel.automated, let icon = Self.icons[name.lowercased()] {
            Image(nsImage: icon).resizable().scaledToFit().frame(width: size, height: size).accessibilityHidden(true)
        } else { fallback }
        #else
        fallback
        #endif
    }

    private var symbol: String {
        switch name.lowercased() {
        case "github", "gitlab", "origin": "chevron.left.forwardslash.chevron.right"
        case "linear": "list.bullet"
        case "mcp server", "appdeploy": "server.rack"
        case "11.ai": "waveform"
        case "intercom", "slack", "discord": "bubble.left.and.bubble.right"
        case "mixpanel", "mixpanel (eu)", "mixpanel (india)", "posthog": "chart.bar"
        case "notion", "paper": "doc.text"
        case "sentry": "exclamationmark.triangle"
        case "stripe": "creditcard"
        case "figma", "canva ai connector": "paintbrush"
        case "agentteams", "attio agents": "person.2"
        default: "link"
        }
    }

    private var fallback: some View {
        Image(systemName: symbol).font(.system(size: size * 0.50)).foregroundStyle(Color.cText2)
            .frame(width: size, height: size)
            .background(Color.cHover, in: RoundedRectangle(cornerRadius: size * 0.22))
            .accessibilityHidden(true)
    }
}

/// One connector: name, whose it is, my account's state, Connect; click for its tools.
struct ConnectorRow: View {
    @Environment(AppModel.self) private var app
    let connector: MCPConnector

    var body: some View {
        let model = ConnectorsModel.shared
        let k = connector
        let open = model.expanded == k.id
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                Button { model.toggle(k) } label: {
                    HStack(spacing: 10) {
                        ConnectorMark(name: k.catalogKey == nil ? "" : k.name)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(k.name).lineLimit(1).help(k.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                            Text("\(ConnectorRules.whose(k)) · \(model.waitingFor == k.id ? "Waiting for sign-in…" : ConnectorRules.status(k, policy: model.state.policy))")
                                .font(.inter(12)).foregroundStyle(k.account?.status == "expired" ? Color.orange : Color.cText3)
                        }
                        Spacer(minLength: 8)
                        Image(systemName: open ? "chevron.down" : "chevron.right").font(.system(size: 10, weight: .semibold)).foregroundStyle(Color.cText3)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                if k.account?.status != "connected" && k.allowed && model.state.policy.enabled && k.auth != "headers" {
                    BarButton(title: k.account == nil ? "Connect" : "Sign in again", prominent: k.account == nil) { Task { await model.connect(app, k) } }.fixedSize()
                }
                Menu {
                    if k.account != nil { Button("Disconnect my account") { Task { await model.disconnect(app, k) } } }
                    if k.account?.status == "connected" { Button("Refresh tools") { Task { await model.refreshTools(app, k) } } }
                    if k.canEdit { Divider(); Button(k.scope == "workspace" ? "Remove from directory" : "Remove", role: .destructive) { Task { await model.remove(app, k) } } }
                } label: {
                    Image(systemName: "ellipsis").font(.system(size: 12)).foregroundStyle(Color.cText3).frame(width: 24, height: 24).contentShape(Rectangle())
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            .padding(.horizontal, 14).padding(.vertical, 10)
            if open { ConnectorDetail(connector: k) }
        }
        .overlay(alignment: .bottom) { SettingsDivider() }
    }
}

/// A connector's details: where it lives, how it signs in, and the tools the server exposes.
struct ConnectorDetail: View {
    @Environment(AppModel.self) private var app
    let connector: MCPConnector
    @State private var headers = ""

    var body: some View {
        let model = ConnectorsModel.shared
        let k = connector
        VStack(alignment: .leading, spacing: 10) {
            if !k.description.isEmpty { Text(k.description).font(.inter(12.5)).foregroundStyle(Color.cText2) }
            HStack(spacing: 14) {
                detail("Server", k.url)
                detail("Sign-in", ConnectorRules.authTitle(k.auth))
                if let n = k.account?.serverName { detail("Reports as", n) }
            }
            if let e = k.account?.lastError { Text(e).font(.inter(12)).foregroundStyle(Color.orange).fixedSize(horizontal: false, vertical: true) }
            if k.auth == "headers" && k.account?.status != "connected" {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Authentication headers, one per line (Name: value)").font(.inter(12)).foregroundStyle(Color.cText3)
                    TextEditor(text: $headers).font(.system(size: 12, design: .monospaced)).scrollContentBackground(.hidden).frame(height: 54)
                        .padding(4).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    BarButton(title: "Connect", prominent: true) { Task { await model.connect(app, k, headers: ConnectorRules.headers(headers)) } }.fixedSize()
                }
            }
            if let tools = k.account?.tools {
                VStack(alignment: .leading, spacing: 0) {
                    HStack {
                        Text("Tools").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                        Text("\(tools.count)").font(.inter(12)).foregroundStyle(Color.cText3)
                        Spacer()
                        if tools.count > 5 {
                            Button(model.showAllTools ? "Show fewer" : "Show all") { model.showAllTools.toggle() }.buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cAccent)
                        }
                    }
                    .padding(.bottom, 6)
                    ForEach(ConnectorRules.shown(tools, all: model.showAllTools)) { t in
                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            Image(systemName: t.readOnly == true ? "eye" : "wrench.and.screwdriver").font(.system(size: 10)).foregroundStyle(Color.cText3).frame(width: 14)
                            Text(t.displayName).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                            Text(t.description ?? "").font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                        }
                        .padding(.vertical, 3)
                    }
                }
                .padding(10).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
            } else if k.auth != "headers" {
                Text("Connect to see available tools.").font(.inter(12)).foregroundStyle(Color.cText3)
            }
        }
        .padding(.leading, 48).padding(.trailing, 14).padding(.bottom, 12)
    }

    private func detail(_ label: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(label).font(.inter(11)).foregroundStyle(Color.cText3)
            Text(value).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1).truncationMode(.middle)
        }
    }
}

/// Adding a connector: search the catalog, or Add custom MCP… with a URL, and under Advanced…
/// auth headers or your own OAuth client.
struct ConnectorAddPanel: View {
    @Environment(AppModel.self) private var app
    @State var form: ConnectorsModel.AddForm

    var body: some View {
        let model = ConnectorsModel.shared
        VStack(alignment: .leading, spacing: 10) {
            if !form.custom {
                HStack(spacing: 12) {
                    ConnectorSearch(prompt: "Search connectors", query: $form.query)
                    Button("Cancel") { model.adding = nil }.buttonStyle(.plain).foregroundStyle(Color.cText2).fixedSize()
                }
                VStack(spacing: 0) {
                    let matches = ConnectorRules.search(model.state.catalog, form.query)
                    if matches.isEmpty { Text("No matching connectors").foregroundStyle(Color.cText2).padding(.vertical, 10) }
                    ForEach(matches) { e in
                        Button { Task { await model.add(app, form: form, catalogKey: e.key) } } label: {
                            HStack(spacing: 10) {
                                ConnectorMark(name: e.name, size: 28)
                                VStack(alignment: .leading, spacing: 1) {
                                    Text(e.name).lineLimit(1).help(e.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                                    Text(e.description).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1).help(e.description)
                                }
                                Spacer()
                                if !e.allowed && form.scope != "workspace" {
                                    Text("Not in directory").font(.inter(12)).foregroundStyle(Color.cText3)
                                } else {
                                    Image(systemName: "plus").font(.system(size: 13)).foregroundStyle(Color.cText2)
                                }
                            }
                            .padding(.horizontal, 4).frame(minHeight: 48).contentShape(Rectangle())
                        }
                        .buttonStyle(.plain).disabled(!e.allowed && form.scope != "workspace")
                    }
                }
                Button { form.custom = true } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "link").font(.system(size: 11))
                        Text("Custom connector…").font(.inter(12.5, .medium))
                    }
                    .foregroundStyle(Color.cAccent)
                }
                .buttonStyle(.plain)
            } else {
                field("Connector URL", text: $form.url, placeholder: "https://example.com/mcp")
                field("Name (optional)", text: $form.name, placeholder: "Shown to the agent and in lists")
                Button { form.advanced.toggle() } label: {
                    HStack(spacing: 4) {
                        Image(systemName: form.advanced ? "chevron.down" : "chevron.right").font(.system(size: 9, weight: .semibold))
                        Text("Advanced…").font(.inter(12.5))
                    }
                    .foregroundStyle(Color.cText2)
                }
                .buttonStyle(.plain)
                if form.advanced {
                    Picker("", selection: $form.auth) {
                        Text("OAuth").tag("oauth")
                        Text("Custom OAuth").tag("custom_oauth")
                        Text("Authentication headers").tag("headers")
                    }
                    .labelsHidden().pickerStyle(.segmented).fixedSize()
                    switch form.auth {
                    case "custom_oauth":
                        field("Client ID", text: $form.clientId)
                        SecureField("Client secret", text: $form.clientSecret).textFieldStyle(.plain).font(.inter(13)).padding(.horizontal, 9).frame(height: 28)
                            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6)).overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        if let r = model.state.redirectUri { Text("Redirect URI to register: \(r)").font(.inter(11.5)).foregroundStyle(Color.cText3).textSelection(.enabled) }
                    case "headers":
                        if form.scope == "personal" {
                            Text("Headers, one per line (Name: value)").font(.inter(12)).foregroundStyle(Color.cText3)
                            TextEditor(text: $form.headers).font(.system(size: 12, design: .monospaced)).scrollContentBackground(.hidden).frame(height: 54)
                                .padding(4).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6)).overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        } else {
                            Text("Each person enters their own headers when they connect.").font(.inter(12)).foregroundStyle(Color.cText3)
                        }
                    default:
                        Text("Tangent finds the server's sign-in and registers itself.").font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                }
            }
            if let e = form.error { Text(e).font(.inter(12)).foregroundStyle(Color.red).fixedSize(horizontal: false, vertical: true) }
            if form.custom {
                HStack {
                    Button("Back") { form.custom = false }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
                    Spacer()
                    Button("Cancel") { model.adding = nil }.buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
                    Button { Task { await model.add(app, form: form) } } label: {
                        Text("Add connector").font(.inter(13, .medium))
                    }
                    .buttonStyle(BarButtonStyle(prominent: true)).disabled(form.url.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
        }
        .padding(.horizontal, form.scope == "workspace" ? 0 : 14).padding(.vertical, 12)
        .onChange(of: model.adding) { _, f in if let f, f.error != form.error { form.error = f.error } }
    }

    private func field(_ label: String, text: Binding<String>, placeholder: String = "") -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label).font(.inter(12)).foregroundStyle(Color.cText3)
            TextField(placeholder, text: text).textFieldStyle(.plain).font(.inter(13)).padding(.horizontal, 9).frame(height: 28)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6)).overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
        }
    }
}
