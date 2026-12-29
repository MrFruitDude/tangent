import SwiftUI
import TangentKit

struct ConnectorSearch: View {
    let prompt: String
    @Binding var query: String

    var body: some View {
        HStack(spacing: 10) {
            Glyph(name: "ribbon.search", size: 14).foregroundStyle(Color.cText2)
            TextField(prompt, text: $query).textFieldStyle(.plain)
            if !query.isEmpty {
                Button { query = "" } label: { Image(systemName: "xmark.circle.fill") }
                    .buttonStyle(.plain).foregroundStyle(Color.cText3).accessibilityLabel("Clear search")
            }
        }
        .padding(.horizontal, 10).frame(height: 34)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: Tokens.hairline))
    }
}

// MARK: Integration directory (INT-83)

/// The directory at the top of Settings › Integrations: every listing from the server's
/// catalog, searchable and filtered by category, with its health and where setup starts.
struct IntegrationDirectorySection: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    @Environment(\.scenePhase) private var scenePhase

    private enum StatusFilter { case all, connected, attention }
    @State private var filter: StatusFilter = .all
    @State private var showAll = false

    var body: some View {
        let state = app.integrationDirectory
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                Text("Integrations").font(.inter(22, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                if let url = state.directory?.marketplaceURL {
                    Button { openURL(url) } label: { Label("Marketplace", systemImage: "arrow.up.right") }
                        .buttonStyle(.plain).foregroundStyle(Color.cText2).help(url.absoluteString)
                }
                Button { Task { await app.loadIntegrationDirectory() } } label: {
                    Image(systemName: "arrow.clockwise").frame(width: 24, height: 24)
                }.buttonStyle(.plain).help("Refresh integrations").accessibilityLabel("Refresh integrations")
            }.padding(.bottom, 20)
            SettingsSection(title: "Tangent MCP", detail: "Paste the setup prompt into your agent to connect this workspace and install both skills.") {
                MCPSetupPanel(server: app.sync.serverURL)
                    .padding(.horizontal, 14).padding(.vertical, 12)
            }
            .id("integrations-mcp")
            if let error = state.error {
                Text(error).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, 12)
            }
            if let d = state.directory {
                controls(d)
                let groups = d.grouped(query: state.query, category: state.category)
                let entries = groups.flatMap(\.entries).filter { e in
                    filter == .all || (!e.sharesHealth && e.health.state == (filter == .connected ? .connected : .attention))
                }
                let limit = showAll ? entries.count : max(18, (entries.firstIndex { $0.id == state.expanded } ?? 0) + 1)
                let visible = Array(entries.prefix(limit))
                let linear = showsLinear
                #if os(macOS)
                if linear {
                    HStack(spacing: 12) {
                        ConnectorMark(name: "Linear", size: 28)
                        Text("Linear").font(.inter(13.5, .medium))
                        Spacer()
                        BarButton(title: "Open", glyph: "arrow-up-right") { app.go(.linearFeed) }
                    }.padding(.horizontal, 4).frame(height: 52)
                }
                #endif
                if entries.isEmpty && !linear {
                    HStack(spacing: 12) {
                        Text(filter == .connected ? "No connected apps" : filter == .attention ? "Nothing needs attention" : "No matches")
                            .foregroundStyle(Color.cText2)
                        Button("Clear filters") {
                            app.integrationDirectory.query = ""
                            app.integrationDirectory.category = nil
                            filter = .all
                        }.buttonStyle(.plain).foregroundStyle(Color.cAccent)
                    }.padding(.vertical, 24)
                }
                ForEach(visible) { e in
                    row(e, last: visible.last?.id == e.id)
                }
                if limit < entries.count {
                    Button("Show all \(entries.count)") { showAll = true }
                        .buttonStyle(.plain).font(.inter(13, .medium)).foregroundStyle(Color.cText2).padding(.vertical, 16)
                }
            } else if state.error == nil {
                ProgressView().controlSize(.small).padding(.top, 12)
            }
        }
        .padding(.bottom, 32)
        .task { await app.loadIntegrationDirectory() }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active, app.integrationDirectory.expanded != nil {
                Task { await app.loadIntegrationDirectory() }
            }
        }
    }

    private var showsLinear: Bool {
        #if os(macOS)
        let state = app.integrationDirectory
        let query = state.query.trimmingCharacters(in: .whitespacesAndNewlines)
        return filter == .all && state.category == nil && (query.isEmpty || "Linear".localizedCaseInsensitiveContains(query))
        #else
        return false
        #endif
    }

    private func controls(_ d: IntegrationDirectory) -> some View {
        @Bindable var app = app
        return VStack(alignment: .leading, spacing: 14) {
            ConnectorSearch(prompt: "Search integrations", query: $app.integrationDirectory.query)
            HStack(spacing: 8) {
                Picker("Status", selection: $filter) {
                    Text("All").tag(StatusFilter.all)
                    Text("Connected").tag(StatusFilter.connected)
                    if d.summary.attention > 0 || filter == .attention { Text("Needs attention").tag(StatusFilter.attention) }
                }.pickerStyle(.segmented).labelsHidden().frame(maxWidth: d.summary.attention > 0 ? 300 : 160)
                Spacer(minLength: 0)
                Menu {
                    Picker("Category", selection: $app.integrationDirectory.category) {
                        Text("All categories").tag(String?.none)
                        ForEach(d.categories.filter { c in d.entries.contains { $0.category == c.id } }) { c in
                            Text(c.name).tag(Optional(c.id))
                        }
                    }.pickerStyle(.inline)
                } label: {
                    HStack(spacing: 5) {
                        Text(d.categories.first { $0.id == app.integrationDirectory.category }?.name ?? "All categories").lineLimit(1)
                        Image(systemName: "chevron.down").font(.system(size: 10))
                    }.foregroundStyle(Color.cText2)
                }.menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
            }
        }
        .font(.inter(13)).padding(.bottom, 14)
        .onChange(of: filter) { showAll = false }
        .onChange(of: app.integrationDirectory.category) { showAll = false }
        .onChange(of: app.integrationDirectory.query) { showAll = false }
    }

    private func row(_ e: IntegrationDirectory.Entry, last: Bool) -> some View {
        let adapter = InboundSetup.adapter(for: e)
        let open = app.integrationDirectory.expanded == e.id
        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                ConnectorMark(name: e.name, size: 28)
                VStack(alignment: .leading, spacing: 3) {
                    Text(e.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1).help(e.name)
                    if !e.isFirstParty && e.publisher.caseInsensitiveCompare(e.name) != .orderedSame {
                        Text(e.publisher).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
                    }
                }
                Spacer(minLength: 6)
                if e.health.state == .attention || e.health.state == .unavailable {
                    Image(systemName: "exclamationmark.circle").foregroundStyle(Color.cText2)
                        .help(e.health.detail).accessibilityLabel(e.health.detail)
                }
                action(e).fixedSize()
            }
            .padding(.horizontal, 4).frame(minHeight: 52).help(e.summary)
            if open {
                Text(e.summary).font(.inter(13)).foregroundStyle(Color.cText2)
                    .fixedSize(horizontal: false, vertical: true).padding(.vertical, 8)
                if let adapter { AdapterSetupPanel(entry: e, adapter: adapter) }
                if adapter == nil || e.reviewed != nil { DirectorySetupPanel(entry: e) }
            }
        }.overlay(alignment: .bottom) { if !last { SettingsDivider().padding(.leading, 44) } }
    }

    @ViewBuilder private func action(_ e: IntegrationDirectory.Entry) -> some View {
        if InboundSetup.adapter(for: e) != nil {
            // Takes deliveries through an inbound address: the panel below makes one with the
            // vendor's signing secret and shows the URL to paste there.
            BarButton(title: app.integrationDirectory.expanded == e.id ? "Done" : "Set up") { Task { await app.toggleAdapterSetup(e) } }
                .fixedSize()
        } else {
            installAction(e)
        }
    }

    @ViewBuilder private func installAction(_ e: IntegrationDirectory.Entry) -> some View {
        if e.install.kind == "setup" || e.reviewed != nil {
            let open = app.integrationDirectory.expanded == e.id
            BarButton(title: open ? "Done" : (e.reviewed == nil ? "Set up" : "Review app")) {
                app.integrationDirectory.expanded = open ? nil : e.id
            }.fixedSize()
        } else {
            switch e.install.kind {
            case "settings":
                BarButton(title: e.health.state == .connected && e.health.key == e.id ? "Manage" : "Set up") { app.settingsScrollTarget = "integrations-\(e.install.target)" }
                    .fixedSize()
            case "url":
                BarButton(title: "Install") { if let u = URL(string: e.install.target) { openURL(u) } }.fixedSize()
            default:
                // An older server can still point to a repository setup guide.
                BarButton(title: "Copy guide path") { app.copy(e.install.target) }.fixedSize()
            }
        }
    }
}

/// A listing's health: a status dot and a short line.
struct HealthLabel: View {
    let health: IntegrationDirectory.Health
    /// The listing works through a connection method others share (an inbound address, the API):
    /// "Ready" rather than "Set up", since nothing was installed for this listing itself.
    var shared = false

    var body: some View {
        HStack(spacing: 6) {
            Circle().fill(color).frame(width: 7, height: 7)
            Text(title).font(.inter(11.5, .medium)).foregroundStyle(Color.cText2)
            if !health.detail.isEmpty {
                Text(health.detail).font(.inter(11.5)).foregroundStyle(Color.cText3).lineLimit(1).truncationMode(.tail)
            }
        }
    }

    private var title: String {
        switch health.state {
        case .connected: shared ? "Ready" : "Set up"
        case .attention: "Needs attention"
        case .available: "Not set up"
        case .unavailable: "Server not configured"
        }
    }

    private var color: Color {
        switch health.state {
        case .connected: Color(hexString: "#4CB782")
        case .attention: Color(hexString: "#F2994A")
        case .available: Color.cText3.opacity(0.5)
        case .unavailable: Color.cText3.opacity(0.25)
        }
    }
}

/// What the directory section shows: the loaded catalog, the search and the category.
struct IntegrationDirectoryState {
    var directory: IntegrationDirectory?
    var requestID: UUID?
    var error: String?
    var query = ""
    var category: String?
    /// The listing whose adapter setup panel is open.
    var expanded: String?
    var adapter = AdapterSetupState()
}

extension AppModel {
    func loadIntegrationDirectory() async {
        let request = UUID()
        integrationDirectory.requestID = request
        do {
            var d = try await sync.integrationDirectory()
            // OAuth listings read as set up when their app is installed or authorized here
            // (admins see every app; others their own and their grants).
            if let c = sync.config {
                let apps = (try? await APIAccessAPI.apps(c)) ?? []
                let mine = (try? await APIAccessAPI.authorizations(c)) ?? []
                d = d.withApps(apps, authorizations: mine).includingPublished(apps: apps, authorizations: mine)
            }
            await tmetric.restore(self)
            guard integrationDirectory.requestID == request else { return }
            if workspace.me?.isGuest == false { d.showTMetric(connected: tmetric.connected) }
            if let selected = integrationDirectory.category, !d.categories.contains(where: { $0.id == selected }) {
                integrationDirectory.category = nil
            }
            if let selected = integrationDirectory.expanded, !d.entries.contains(where: { $0.id == selected }) {
                integrationDirectory.expanded = nil
            }
            integrationDirectory.directory = d
            integrationDirectory.error = nil
        } catch {
            guard integrationDirectory.requestID == request else { return }
            integrationDirectory.error = "Couldn't load the directory: \(error.localizedDescription)"
        }
    }
}

private struct DirectorySetupPanel: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    @Environment(\.openSettings) private var openSettings
    @State private var failure: String?
    @State private var teamKey = ""
    let entry: IntegrationDirectory.Entry

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let server = app.sync.serverURL {
                if let setup = entry.setup, setup.method != "links", setup.method != "oauth" || entry.reviewed == nil {
                    Text(setup.instructions)
                        .font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                }
                ForEach(entry.reviewed ?? []) { client in
                    reviewed(client, server: server)
                }
                options(server)
                if let failure { Text(failure).font(.inter(12)).foregroundStyle(.red) }
            } else {
                Text("Connect to the workspace to set up this integration.").font(.inter(12.5)).foregroundStyle(Color.cText3)
            }
        }
        .padding(.horizontal, 14).padding(.bottom, 14).frame(maxWidth: .infinity, alignment: .leading)
    }

    private func reviewed(_ client: IntegrationDirectory.Published, server: URL) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(client.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text(client.workspace ? "Workspace" : "Personal").font(.inter(11.5)).foregroundStyle(Color.cText3)
                Spacer()
                if let url = client.url(on: server, install: false) {
                    BarButton(title: "Details") { launch(url) }
                }
                if let url = client.url(on: server, install: true) {
                    BarButton(title: client.connected == true ? "Reconnect" : "Install", prominent: true) { launch(url) }
                }
            }
            Text(client.developer ?? "Independent developer").font(.inter(12)).foregroundStyle(Color.cText2)
            if let description = client.description, description != entry.summary {
                Text(description).font(.inter(12)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            }
            Text("Access · " + client.scopes.map(APIAccessRules.title).joined(separator: " · "))
                .font(.inter(12)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
            Text(client.connected == true ? "Connected" : client.workspace
                 ? "A workspace admin must approve access in the browser." : "Review access in the browser, then refresh the directory.")
                .font(.inter(11.5)).foregroundStyle(Color.cText3)
        }
        .padding(12).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    @ViewBuilder private func options(_ server: URL) -> some View {
        let method = entry.setup?.method
        let base = server.absoluteString.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        if method == "key" || (method == "oauth" && entry.reviewed == nil) { endpoint(base + "/graphql") }
        if method == "mcp" { MCPSetupPanel(server: server) }
        if method == "links" {
            let teams = app.workspace.sortedTeams
            let selected = teams.first { $0.key == teamKey } ?? teams.first
            Text("Add these addresses as a custom issue tracker. Keep the $(id) placeholder.")
                .font(.inter(12.5)).foregroundStyle(Color.cText2)
            if let selected {
                Picker("Team for new issues", selection: Binding(get: { selected.key }, set: { teamKey = $0 })) {
                    ForEach(teams) { team in Text(team.name).tag(team.key) }
                }.fixedSize().controlSize(.small)
                endpoint(base + "/team/" + selected.key + "/new")
            } else {
                Text("Join a team to get a new issue link.").font(.inter(12)).foregroundStyle(Color.cText3)
            }
            endpoint(base + "/issue/$(id)")
        }
        HStack(spacing: 8) {
            if method == "key" || method == "webhooks" {
                if method == "webhooks" && app.workspace.me?.isAdmin != true {
                    Text("Ask an admin to configure webhooks.").font(.inter(12)).foregroundStyle(Color.cText3)
                } else {
                    BarButton(title: method == "key" ? "API keys" : "Webhooks") {
                        show(.api)
                        if method == "webhooks" {
                            Task { await Task.yield(); app.apiAccess.scrollTarget = "webhooks" }
                        }
                    }
                }
            } else if method == "connectors" {
                if app.workspace.me?.isAdmin == true {
                    BarButton(title: "MCP connectors") { show(.mcpConnectors) }
                }
                BarButton(title: "Agent settings") { show(.agent) }
            } else if method == "figma" {
                BarButton(title: "Connect Figma") { app.settingsScrollTarget = "integrations-figma" }
            } else if entry.install.kind == "settings" {
                BarButton(title: "Open settings") { app.settingsScrollTarget = "integrations-" + entry.install.target }
            }
            if let url = entry.setup?.registrationURL(on: server), entry.reviewed == nil {
                BarButton(title: "Register client") { launch(url) }
            }
            if let site = entry.publisherURL {
                BarButton(title: "Publisher website") { launch(site) }
            }
            if entry.setup != nil {
                BarButton(title: "Copy setup link") {
                    app.copy(server.appendingPathComponent("integrations").appendingPathComponent(entry.id).absoluteString)
                }
            }
        }
    }

    private func endpoint(_ text: String) -> some View {
        HStack {
            Text(text).textSelection(.enabled).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1).truncationMode(.middle)
            Spacer()
            BarButton(title: "Copy") { app.copy(text) }.accessibilityLabel("Copy " + text)
        }.padding(.horizontal, 10).padding(.vertical, 5).background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
    }

    private func show(_ page: SettingsPage) {
        if let openSettings { openSettings(page) } else { app.go(.settings(page)) }
    }

    private func launch(_ url: URL) {
        failure = nil
        openURL(url) { accepted in
            if !accepted { failure = "Couldn’t open the link. Check your default browser and try again." }
        }
    }
}
