import SwiftUI
import TangentKit

// Settings › Asks › Slack (server/src/chat/asks.rs): the Slack options of Asks, the Slack
// workspaces that take Asks, the channels the bot is in (each can get a configuration of its
// own), and on each Slack channel card its 🎫 switch, requester pings and customer.

/// What the Slack part of the Asks page holds: the server's answer and the last error.
/// Automation verbs (Automation+SlackAsks.swift) call the same functions.
@MainActor @Observable
final class SlackAsksUI {
    static let shared = SlackAsksUI()
    var config: SlackAsksConfig?
    var error: String?
    var loading = false

    func load(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        loading = true
        defer { loading = false }
        do { config = try await SlackAsksAPI.config(c); error = nil } catch { self.error = Self.message(error) }
    }

    @discardableResult
    func setOption(_ key: String, _ value: Any, _ app: AppModel) async -> Bool {
        guard let c = app.sync.config else { return false }
        do { config = try await SlackAsksAPI.setOptions(c, [key: value]); error = nil; return true } catch { self.error = Self.message(error); return false }
    }

    @discardableResult
    func setChannel(_ intakeId: String, _ key: String, _ value: Any, _ app: AppModel) async -> Bool {
        guard let c = app.sync.config else { return false }
        do { config = try await SlackAsksAPI.setChannel(c, intakeId, [key: value]); error = nil; return true } catch { self.error = Self.message(error); return false }
    }

    @discardableResult
    func configure(_ channel: SlackAsksConfig.Channel, _ app: AppModel) async -> String? {
        guard let c = app.sync.config else { return nil }
        do {
            let id = try await SlackAsksAPI.configure(c, workspace: channel.workspaceId, channel: channel.channelId)
            AsksUI.shared.expanded.insert(id)
            await load(app)
            return id
        } catch {
            self.error = Self.message(error)
            return nil
        }
    }

    func refresh(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        do { config = try await SlackAsksAPI.refresh(c); error = nil } catch { self.error = Self.message(error) }
    }

    static func message(_ e: Error) -> String { (e as? Membership.Failure)?.message ?? e.localizedDescription }
}

/// The "Slack" section under the channel list.
struct AsksSlackSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = SlackAsksUI.shared
        let manage = AsksUI.shared.canManage(app)
        let advanced = app.workspace.asksSettings?.isAdvanced == true
        VStack(alignment: .leading, spacing: 0) {
            Text("Slack").font(.inter(15, .semibold)).foregroundStyle(Color.cText).padding(.top, 28).id("asks-slack")
            Text("One Tangent app in Slack files Asks from a ticket reaction, a message that starts with a ticket, More actions › Create Ask, /ask, a direct message, the app home, or by mentioning the app.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.top, 4).padding(.bottom, 12)
            if let c = ui.config {
                SettingsSection(title: "Behaviour in Slack") {
                    toggleRow("Asks bot", "Mentioning the app starts a conversation that picks a template and asks for any required fields it still needs.", c.options.agent, key: "agent", manage: manage)
                    toggleRow("Join new public channels", "When All public Slack channels files on a ticket reaction, the app joins public channels as they are created or unarchived.", c.options.autoJoin, key: "auto_join", manage: manage)
                    toggleRow("Outside people can change status and priority", "Slack people without a Tangent account may change an Ask's status and priority from Slack. Assigning always needs an account.", c.options.externalActions, key: "external_actions", manage: manage)
                    SettingsRow(label: "Customer field in Slack", detail: "Who sees the customer picker on Ask forms. It reveals your customer list; people from other organizations never see it.") {
                        Picker("", selection: Binding(get: { c.options.customerVisibility }, set: { v in Task { await ui.setOption("customer_visibility", v.rawValue, app) } })) {
                            ForEach(SlackAskCustomerVisibility.allCases, id: \.self) { Text($0.title).tag($0) }
                        }
                        .labelsHidden().fixedSize().disabled(!manage)
                    }
                    toggleRow("Previews of Ask links", "Show rich previews with quick actions for Ask links posted in Slack. Asks in private teams never preview.", c.options.unfurls, key: "unfurls", manage: manage, last: true)
                }
                SettingsSection(title: "Slack workspaces", detail: "Each connected Slack workspace, including an Enterprise Grid organization. Connect more in Settings › Advanced › Other services.") {
                    if c.workspaces.isEmpty {
                        SettingsRow(label: "No Slack workspace connected", last: true) { EmptyView() }
                    }
                    ForEach(Array(c.workspaces.enumerated()), id: \.element.id) { i, w in
                        SettingsRow(label: w.title, detail: SlackAsksRules.workspaceDetail(w), last: i == c.workspaces.count - 1) {
                            Image(systemName: w.asksAllowed ? "checkmark.circle.fill" : "exclamationmark.circle").foregroundStyle(w.asksAllowed ? Color(hexString: "#4CB782") : Color.cText3)
                        }
                    }
                }
                HStack(alignment: .firstTextBaseline) {
                    Text("Channels the app is in").font(.inter(13, .semibold)).foregroundStyle(Color.cText)
                    Spacer()
                    if manage { BarButton(title: "Refresh", glyph: "rotate-ccw") { Task { await ui.refresh(app) } }.fixedSize() }
                }
                .padding(.top, 4).id("asks-slack-channels")
                Text(advanced ? "Public channels use All public Slack channels unless you give them a configuration of their own. Private channels need one to take Asks. Invite the app with /invite first."
                              : "Public channels use All public Slack channels. A configuration for a single channel, private channels included, needs the Advanced level.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.top, 2).padding(.bottom, 8)
                VStack(spacing: 0) {
                    if c.channels.isEmpty {
                        Text("The app isn't in any channel yet.").font(.inter(12)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity, alignment: .leading).padding(12)
                    }
                    ForEach(Array(c.channels.enumerated()), id: \.element.id) { i, ch in
                        if i > 0 { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                        channelRow(ch, config: c, manage: manage, advanced: advanced)
                    }
                }
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
            } else if ui.loading {
                ProgressView().controlSize(.small)
            }
            if let e = ui.error { Text(e).font(.inter(12)).foregroundStyle(Color.cText2).padding(.top, 8) }
        }
        .task { await ui.load(app) }
    }

    private func toggleRow(_ label: String, _ detail: String, _ on: Bool, key: String, manage: Bool, last: Bool = false) -> some View {
        SettingsRow(label: label, detail: detail, last: last) {
            Toggle(label, isOn: Binding(get: { on }, set: { v in Task { await SlackAsksUI.shared.setOption(key, v, app) } }))
                .toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small).disabled(!manage)
        }
    }

    private func channelRow(_ ch: SlackAsksConfig.Channel, config: SlackAsksConfig, manage: Bool, advanced: Bool) -> some View {
        let ws = app.workspace
        let configured = ch.intakeChannelId.flatMap { ws.intakeChannel($0) }
        return HStack(spacing: 10) {
            Image(systemName: ch.isPrivate ? "lock" : (ch.isShared ? "person.2" : "number")).font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText2).frame(width: 18)
            VStack(alignment: .leading, spacing: 2) {
                Text(ch.label).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Text([SlackAsksRules.channelKind(ch), configured.map { _ in "Own configuration" } ?? (ch.isPrivate ? "No configuration: takes no Asks" : "Uses All public Slack channels"),
                      config.workspaces.count > 1 ? config.workspaces.first { $0.workspaceId == ch.workspaceId }?.title : nil].compactMap { $0 }.joined(separator: " · "))
                    .font(.inter(12)).foregroundStyle(Color.cText3)
            }
            Spacer()
            if let configured {
                Button("Show") { AsksUI.shared.expanded.insert(configured.id); app.settingsScrollTarget = "asks-channels" }
                    .buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText3)
            } else if manage && advanced {
                BarButton(title: "Configure", glyph: "plus") { Task { await SlackAsksUI.shared.configure(ch, app) } }.fixedSize()
            }
        }
        .padding(.horizontal, 12).frame(minHeight: 46)
    }
}

/// On a Slack channel card (and Private Asks): the ticket switch, requester pings and customer.
struct SlackAskChannelOptions: View {
    @Environment(AppModel.self) private var app
    let channelId: String

    var body: some View {
        let ui = SlackAsksUI.shared
        let manage = AsksUI.shared.canManage(app)
        if let config = ui.config {
            let o = config.channel(channelId)
            VStack(alignment: .leading, spacing: 8) {
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.vertical, 2)
                if channelId != IntakeChannel.privateId {
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Create Asks with a ticket").font(.inter(13, .medium)).foregroundStyle(manage ? Color.cText : Color.cText2)
                            Text("A :ticket: reaction on a message, or a message that starts with one (bot posts too), files an Ask with the default template.")
                                .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                        }
                        .accessibilityHidden(true)
                        Spacer(minLength: 12)
                        Toggle("Create Asks with a ticket", isOn: Binding(get: { o.emoji }, set: { v in Task { await ui.setChannel(channelId, "emoji", v, app) } }))
                            .toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small).disabled(!manage)
                            .rowText("Create Asks with a ticket", detail: "A :ticket: reaction on a message, or a message that starts with one (bot posts too), files an Ask with the default template.")
                    }
                }
                HStack(alignment: .top) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Update the requester").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                        Text("\(SlackAsksRules.pingsSummary(o.pings)), the requester is pinged in the Ask's thread. The thread always shows the current status and assignee.")
                            .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                    }
                    Spacer(minLength: 12)
                    VStack(alignment: .leading, spacing: 4) {
                        ForEach(SlackAskPing.allCases, id: \.self) { p in
                            Toggle(p.title, isOn: Binding(get: { o.pings.contains(p) }, set: { _ in
                                Task { await ui.setChannel(channelId, "pings", SlackAsksRules.toggle(p, in: o.pings).map(\.rawValue), app) }
                            }))
                            .font(.inter(12.5)).disabled(!manage)
                            #if os(macOS)
                            .toggleStyle(.checkbox)
                            #endif
                        }
                    }
                    .fixedSize()
                }
                if SlackAsksRules.takesCustomer(intakeId: channelId, config: config) {
                    let ws = app.workspace
                    let customers = ws.customers.values.sorted { $0.name < $1.name }
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Customer").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                            Text(ws.customersEnabled ? "Asks filed in this channel are requests from this customer." : "Turn on Customers to tie this channel to one.")
                                .font(.inter(12)).foregroundStyle(Color.cText3)
                        }
                        Spacer(minLength: 12)
                        Picker("", selection: Binding(get: { o.customerId }, set: { v in Task { await ui.setChannel(channelId, "customer_id", v.map { $0 as Any } ?? NSNull(), app) } })) {
                            Text("None").tag(String?.none)
                            ForEach(customers, id: \.id) { c in Text(c.name).tag(Optional(c.id)) }
                        }
                        .labelsHidden().fixedSize().disabled(!manage || !ws.customersEnabled)
                    }
                }
            }
            .padding(.top, 8)
        }
    }
}
