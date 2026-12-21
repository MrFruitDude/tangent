import SwiftUI
import TangentKit

/// Jira sync state for Settings › Integrations › Jira and the banners (INT-28 to INT-40). Shared so
/// the automation verbs and the views drive the same calls.
@MainActor @Observable
final class JiraUI {
    static let shared = JiraUI()
    var overview: JiraOverview?
    var error: String?
    var busy = false
    /// Banner states by "issues:<id>" / "projects:<id>".
    var items: [String: JiraItemStatus] = [:]
    /// Shown after connecting with a manual webhook: the address for the Jira admin.
    var pendingWebhookURL: String?

    func load(_ app: AppModel) async { await run { try await app.sync.jiraOverview() } }

    func connect(_ app: AppModel, _ fields: [String: Any]) async {
        await run { try await app.sync.jiraConnect(fields) }
        if error == nil { pendingWebhookURL = overview?.pendingWebhookURL }
    }

    func disconnect(_ app: AppModel, site: String) async { await run { try await app.sync.jiraDisconnect(site: site) } }
    func saveSecret(_ app: AppModel, site: String, _ secret: String) async {
        await run { try await app.sync.jiraWebhook(site: site, secret: secret) }
        if error == nil { pendingWebhookURL = nil }
    }
    func setJQL(_ app: AppModel, site: String, _ jql: String) async { await run { try await app.sync.jiraWebhook(site: site, jql: jql) } }
    func refresh(_ app: AppModel, site: String) async { await run { try await app.sync.jiraRefresh(site: site) } }
    func addMapping(_ app: AppModel, site: String, space: String, team: String, direction: String) async {
        await run { try await app.sync.jiraAddMapping(site: site, space: space, team: team, direction: direction) }
    }
    func setDirection(_ app: AppModel, mapping: String, _ direction: String) async { await run { try await app.sync.jiraChangeMapping(mapping, direction: direction) } }
    func removeMapping(_ app: AppModel, mapping: String) async { await run { try await app.sync.jiraRemoveMapping(mapping) } }
    func linkAccount(_ app: AppModel, site: String, email: String?, token: String) async { await run { try await app.sync.jiraLinkAccount(site: site, email: email, token: token) } }
    func unlinkAccount(_ app: AppModel, site: String) async { await run { try await app.sync.jiraUnlinkAccount(site: site) } }

    func item(_ app: AppModel, _ kind: String, _ id: String) async {
        if let s = try? await app.sync.jiraItem(kind, id: id) { items["\(kind):\(id)"] = s }
    }

    private func run(_ work: () async throws -> JiraOverview) async {
        busy = true
        defer { busy = false }
        do {
            let o = try await work()
            overview = o
            error = nil
        } catch { self.error = error.localizedDescription }
    }
}

// ---- Settings › Integrations › Jira --------------------------------------------------------------

struct JiraSettingsSection: View {
    @Environment(AppModel.self) private var app
    @State private var connecting = false
    private var ui: JiraUI { JiraUI.shared }

    var body: some View {
        let mayManage = JiraRules.mayManage(me: app.workspace.me, permissions: app.memberAdmin.permissions)
        SettingsSection(title: "Jira", detail: "Keep Jira spaces and Tangent teams in step. New Jira issues and epics arrive here, and edits flow both ways.") {
            let o = ui.overview
            let sites = o?.sites ?? []
            if sites.isEmpty && !mayManage {
                SettingsRow(label: "Managed by workspace admins", detail: "Ask someone who manages integrations to connect Jira.", last: true) { EmptyView() }
            }
            ForEach(sites) { s in
                JiraSiteBlock(site: s, overview: o ?? JiraOverview(), mayManage: mayManage)
            }
            if mayManage {
                if sites.isEmpty || connecting {
                    JiraConnectForm { connecting = false }
                } else {
                    SettingsRow(label: "Another Jira site", detail: "Connect a second site; each keeps its own spaces and webhook.", last: true) {
                        BarButton(title: "Connect site") { connecting = true }.fixedSize()
                    }
                }
            }
            if let e = ui.error {
                Text(e).font(.inter(12)).foregroundStyle(Color.red)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 14).padding(.vertical, 10)
                    .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
            }
            Color.clear.frame(height: 1).id("integrations-jira-end")
        }
        .task { await ui.load(app) }
    }
}

/// One connected site: its account and health, the webhook, the JQL filter, the synced spaces and
/// your own Atlassian account.
private struct JiraSiteBlock: View {
    @Environment(AppModel.self) private var app
    let site: JiraSite
    let overview: JiraOverview
    let mayManage: Bool
    @State private var secret = ""
    @State private var jql = ""
    @State private var space = ""
    @State private var team = ""
    @State private var direction = "jira"
    @State private var email = ""
    @State private var token = ""
    private var ui: JiraUI { JiraUI.shared }

    var body: some View {
        if mayManage {
            SettingsRow(label: site.host, detail: site.summary) {
                Button("Disconnect", role: .destructive) { Task { await ui.disconnect(app, site: site.id) } }
                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
            }
            if site.manualWebhook {
                SettingsRow(label: site.awaitingSecret ? "Webhook secret" : "Manual webhook",
                            detail: site.awaitingSecret ? "Give this address to a Jira admin. They create the webhook in Jira and share the secret they chose; save it here." : "A Jira admin installed this webhook. Paste a new secret if they change it.") {
                    VStack(alignment: .trailing, spacing: 6) {
                        if let url = site.webhookURL {
                            Text(url).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).lineLimit(1).truncationMode(.middle)
                                .textSelection(.enabled).frame(maxWidth: 280, alignment: .trailing)
                        }
                        HStack(spacing: 6) {
                            JiraField(placeholder: "Webhook secret", text: $secret, secure: true, width: 180)
                            BarButton(title: "Save", prominent: site.awaitingSecret) { Task { await ui.saveSecret(app, site: site.id, secret); if ui.error == nil { secret = "" } } }
                                .fixedSize().disabled(secret.count < 8)
                        }
                    }
                }
            }
            SettingsRow(label: "JQL filter", detail: site.manualWebhook ? "Add the same query to the webhook's issue events in Jira › System › Webhooks." : "Only Jira issues matching this query sync. Tangent writes it into the webhook's issue events filter.") {
                HStack(spacing: 6) {
                    JiraField(placeholder: "No filter: every issue syncs", text: $jql, width: 200)
                    BarButton(title: "Save") { Task { await ui.setJQL(app, site: site.id, jql) } }
                        .fixedSize().disabled(jql == (site.jql ?? ""))
                }
            }
            HStack(spacing: 8) {
                Text("Synced spaces").font(.inter(12.5, .semibold)).foregroundStyle(Color.cText2)
                Text(site.metadataLine()).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                Spacer()
                Button { Task { await ui.refresh(app, site: site.id) } } label: {
                    Label("Refresh", systemImage: "arrow.clockwise").font(.inter(12, .medium)).foregroundStyle(Color.cText2)
                }
                .buttonStyle(.plain).help("Read the spaces, statuses and fields from Jira again")
                .accessibilityLabel("Refresh Jira metadata for \(site.host)")
            }
            .padding(.horizontal, 14).padding(.top, 12).padding(.bottom, 6)
            .overlay(alignment: .top) { Rectangle().fill(Color.cBorder).frame(height: 1) }
            ForEach(overview.mappings.filter { $0.siteId == site.id }) { m in
                SettingsRow(label: "\(m.spaceKey) \(m.spaceName ?? "")  →  \(m.teamName ?? m.teamKey ?? "Team")", detail: m.detail) {
                    HStack(spacing: 8) {
                        Menu {
                            Button(JiraRules.directionLabel("jira")) { Task { await ui.setDirection(app, mapping: m.id, "jira") } }
                            Button(JiraRules.directionLabel("both")) { Task { await ui.setDirection(app, mapping: m.id, "both") } }
                        } label: { Chip { Text(m.twoWay ? "Two-way" : "One-way") } }
                            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                        Button { Task { await ui.removeMapping(app, mapping: m.id) } } label: {
                            Image(systemName: "xmark").font(.system(size: 10.5, weight: .semibold)).foregroundStyle(Color.cText3)
                        }
                        .buttonStyle(.plain).help("Stop syncing \(m.spaceKey)").accessibilityLabel("Remove the \(m.spaceKey) link")
                    }
                }
            }
            let free = overview.unmappedSpaces(site: site.id)
            SettingsRow(label: "Link a space", detail: free.isEmpty ? "Every space this account can see already syncs. Refresh after adding spaces in Jira." : "Each Jira space goes to one team; several spaces can feed the same team.") {
                HStack(spacing: 6) {
                    Picker("", selection: $space) {
                        Text("Space").tag("")
                        ForEach(free) { sp in Text("\(sp.key) \(sp.name)").tag(sp.key) }
                    }.labelsHidden().frame(width: 140)
                    Picker("", selection: $team) {
                        Text("Team").tag("")
                        ForEach(app.workspace.sortedTeams) { t in Text(t.name).tag(t.id) }
                    }.labelsHidden().frame(width: 120)
                    Picker("", selection: $direction) {
                        Text("One-way").tag("jira")
                        Text("Two-way").tag("both")
                    }.labelsHidden().frame(width: 96)
                    BarButton(title: "Link") { Task { await ui.addMapping(app, site: site.id, space: space, team: team, direction: direction); if ui.error == nil { space = "" } } }
                        .fixedSize().disabled(space.isEmpty || team.isEmpty)
                }
            }
        }
        accountRow
            .onAppear { jql = site.jql ?? "" }
            .onChange(of: site.jql) { _, v in jql = v ?? "" }
    }

    @ViewBuilder private var accountRow: some View {
        if let mine = site.myAccount {
            SettingsRow(label: "Your Atlassian account", detail: "Linked as \(mine) on \(site.host). Assignee and creator map to you, and your comments on synced issues post to Jira as you.") {
                Button("Unlink") { Task { await ui.unlinkAccount(app, site: site.id) } }
                    .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            }
        } else {
            SettingsRow(label: "Your Atlassian account", detail: site.kind == "server" ? "Paste a personal access token from your Jira profile so your comments post as you." : "Link it with your email and an API token from id.atlassian.com so assignee, creator and your comments map to you.") {
                HStack(spacing: 6) {
                    if site.kind != "server" { JiraField(placeholder: "you@company.com", text: $email, width: 150) }
                    JiraField(placeholder: site.kind == "server" ? "Personal access token" : "API token", text: $token, secure: true, width: 140)
                    BarButton(title: "Link account") { Task { await ui.linkAccount(app, site: site.id, email: email, token: token); if ui.error == nil { token = "" } } }
                        .fixedSize().disabled(token.isEmpty)
                }
            }
        }
    }
}

/// Settings › Integrations › Jira: connecting a site.
private struct JiraConnectForm: View {
    @Environment(AppModel.self) private var app
    var done: () -> Void
    @State private var host = ""
    @State private var kind = "cloud"
    @State private var email = ""
    @State private var token = ""
    @State private var serviceAccount = false
    @State private var manual = false
    private var ui: JiraUI { JiraUI.shared }

    var body: some View {
        SettingsRow(label: "Jira site", detail: "The host, such as acme.atlassian.net, or your Jira Server address.") {
            HStack(spacing: 6) {
                Picker("", selection: $kind) {
                    Text("Cloud").tag("cloud")
                    Text("Server").tag("server")
                }.labelsHidden().frame(width: 90)
                JiraField(placeholder: "acme.atlassian.net", text: $host, width: 200)
            }
        }
        SettingsRow(label: kind == "server" ? "Username" : "Email", detail: kind == "server" ? "The Jira user the personal access token belongs to." : "The Atlassian account the token belongs to. It needs Jira's ADMINISTER permission to install the webhook.") {
            JiraField(placeholder: kind == "server" ? "jdoe" : "admin@company.com", text: $email, width: 200).disabled(serviceAccount)
        }
        SettingsRow(label: kind == "server" ? "Personal access token" : "API token", detail: "Create it with a one-year expiry so the sync keeps working.") {
            JiraField(placeholder: "Token", text: $token, secure: true, width: 200)
        }
        SettingsRow(label: "Service account", detail: "Use a Jira service account's scoped token (read:jira-user, read:jira-work, write:jira-work). It can't install webhooks, so the webhook is manual.") {
            Toggle("Service account", isOn: $serviceAccount).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
        }
        SettingsRow(label: "Manual webhook", detail: "A Jira admin installs the webhook from the address Tangent shows, then shares its secret.", last: true) {
            HStack(spacing: 10) {
                Toggle("Manual webhook", isOn: Binding(get: { JiraRules.manualWebhook(requested: manual, serviceAccount: serviceAccount) }, set: { manual = $0 }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).disabled(serviceAccount)
                let ready = JiraRules.connectReady(host: host, token: token, email: email, kind: kind, serviceAccount: serviceAccount)
                BarButton(title: ui.busy ? "Connecting…" : "Connect", prominent: true) {
                    Task {
                        var f: [String: Any] = ["host": host, "kind": kind, "token": token, "service_account": serviceAccount, "manual_webhook": JiraRules.manualWebhook(requested: manual, serviceAccount: serviceAccount)]
                        if !serviceAccount { f[kind == "server" ? "username" : "email"] = email }
                        await ui.connect(app, f)
                        if ui.error == nil { token = ""; done() }
                    }
                }
                .fixedSize().disabled(!ready || ui.busy)
            }
        }
    }
}

private struct JiraField: View {
    let placeholder: String
    @Binding var text: String
    var secure = false
    var width: CGFloat = 200
    /// Disabled (a service account needs no email): the field's text in ink 3 on the raised
    /// fill, the one disabled style, instead of the whole field at half opacity.
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        Group {
            if secure { SecureField(placeholder, text: $text) } else { TextField(placeholder, text: $text) }
        }
        .textFieldStyle(.plain).font(.inter(13)).foregroundStyle(enabled ? Color.cText : Color.cText3)
        .padding(.horizontal, 9).frame(width: width, height: 28)
        .background(enabled ? Color.cPanel : Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

// ---- the banner on synced issues and projects (INT-37) ----------------------------------------------

struct JiraSyncBanner: View {
    @Environment(AppModel.self) private var app
    /// `issues` or `projects`.
    let kind: String
    let id: String
    /// Changes when the item changes, so the banner reads the sync state again.
    var revision: String = ""
    private var ui: JiraUI { JiraUI.shared }

    var body: some View {
        let s = ui.items["\(kind):\(id)"]
        Group {
            if let s, s.linked {
                HStack(alignment: .top, spacing: 9) {
                    Image(systemName: s.isError ? "exclamationmark.triangle.fill" : "arrow.triangle.2.circlepath")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(s.isError ? Color.red : Color.cText2)
                        .padding(.top, 1)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(s.title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                        if let d = s.detail {
                            Text(d).font(.inter(12)).foregroundStyle(s.isError ? Color.red.opacity(0.9) : Color.cText3)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    Spacer(minLength: 8)
                    if let host = s.host { Text(host).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1) }
                    if let url = s.url.flatMap(URL.init(string:)) {
                        Link("Open in Jira", destination: url).font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                    }
                }
                .padding(.horizontal, 12).padding(.vertical, 9)
                .background(s.isError ? Color.red.opacity(0.08) : Color.cHover, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(s.isError ? Color.red.opacity(0.35) : Color.cBorder, lineWidth: 1))
                .accessibilityElement(children: .combine)
                .padding(.bottom, 14)
            }
        }
        .task(id: "\(kind):\(id):\(revision)") { await ui.item(app, kind, id) }
    }
}
