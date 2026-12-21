import SwiftUI
import TangentKit

// Settings › Asks (server/src/asks.rs): the switch and feature level, who manages the
// configuration, and the intake channels with their teams, templates, default template and
// template-free Asks. Also the request card on an issue that came in as an Ask.

/// What the Asks page keeps between redraws: expanded channels, the token just minted, and the
/// new-channel sheet. Automation verbs (Automation+Asks.swift) drive the same state.
@MainActor @Observable
final class AsksUI {
    static let shared = AsksUI()
    var expanded: Set<String> = [IntakeChannel.privateId]
    var creating = false
    /// Each channel's intake tokens, as the server lists them (no secrets).
    var tokens: [String: [AskToken]] = [:]
    /// Channels whose tokens I may not manage (the server answers 404 when I can't see one of
    /// their teams): no token controls there.
    var tokensHidden: Set<String> = []
    /// The "New token" form: which channel, the name and whether the transport vouches.
    var tokenFormFor: String?
    var tokenName = ""
    var tokenVouches = false
    /// The token just made, shown once with its URL.
    var minted: (channel: String, token: AskToken)?
    var error: String?

    func loadTokens(_ channel: String, _ app: AppModel) async {
        guard let config = app.sync.config else { return }
        do {
            tokens[channel] = try await AsksAPI.tokens(config, channel: channel)
            tokensHidden.remove(channel)
        } catch let f as Membership.Failure where f.status == 404 || f.status == 403 {
            tokens[channel] = nil
            tokensHidden.insert(channel)
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
        }
    }

    @discardableResult
    func createToken(_ channel: String, _ app: AppModel) async -> AskToken? {
        guard let config = app.sync.config else { return nil }
        let name = tokenName.trimmingCharacters(in: .whitespaces)
        do {
            let t = try await AsksAPI.createToken(config, channel: channel, name: name.isEmpty ? "Intake token" : name, vouches: tokenVouches)
            minted = (channel, t)
            tokenFormFor = nil; tokenName = ""; tokenVouches = false
            error = nil
            await loadTokens(channel, app)
            return t
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            return nil
        }
    }

    @discardableResult
    func revokeToken(_ channel: String, _ token: AskToken, _ app: AppModel) async -> Bool {
        guard let config = app.sync.config else { return false }
        do {
            try await AsksAPI.revokeToken(config, channel: channel, token: token.id)
            if minted?.token.id == token.id { minted = nil }
            error = nil
            await loadTokens(channel, app)
            return true
        } catch {
            self.error = (error as? Membership.Failure)?.message ?? error.localizedDescription
            return false
        }
    }

    /// Whether the signed-in person may manage channels, teams and templates (`manage_asks`).
    func canManage(_ app: AppModel) -> Bool {
        MemberRules.may("manage_asks", me: app.workspace.me, permissions: app.memberAdmin.permissions)
    }
}

struct AsksSettingsPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = AsksUI.shared
        let s = ws.asksSettings
        let admin = ws.me?.isAdmin == true
        VStack(alignment: .leading, spacing: 0) {
            Text("Asks").font(.inter(22, .semibold)).foregroundStyle(Color.cText)
            Text("Let anyone file a request from the tools they already use. Each request becomes an issue in the receiving team's triage (or its default status when triage is off), even when the person asking has no Tangent account.")
                .font(.inter(13)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                .padding(.top, 6).padding(.bottom, 28)

            SettingsSection(title: "General") {
                SettingsRow(label: "Enable Asks", detail: "Requests are refused while Asks is off; the configuration stays.") {
                    Toggle("Enable Asks", isOn: Binding(get: { s?.enabled ?? false }, set: { ws.updateAsksSettings(["enabled": .bool($0)]) }))
                        .toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small).disabled(!admin)
                }
                SettingsRow(label: "Feature level", detail: "Basic covers channels, private Asks, templates and form fields. Advanced adds web forms and more Slack options.") {
                    Picker("", selection: Binding(get: { s?.level ?? "basic" }, set: { ws.updateAsksSettings(["level": .string($0)]) })) {
                        Text("Basic").tag("basic")
                        Text("Advanced").tag("advanced")
                    }
                    .pickerStyle(.segmented).labelsHidden().frame(width: 180).disabled(!admin)
                }
                SettingsRow(label: "Web forms", detail: "Portal pages whose forms file Asks. Advanced level only.") {
                    Toggle("Web forms", isOn: Binding(get: { s?.webForms ?? false }, set: { ws.updateAsksSettings(["web_forms": .bool($0)]) }))
                        .toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small).disabled(!admin || s?.isAdvanced != true)
                }
                // The workspace switch makes it possible; each Slack channel turns it on below.
                SettingsRow(label: "Create an Ask from every message", detail: AsksRules.workspaceAutoCreateDetail(ws), last: true) {
                    Toggle("Create an Ask from every message", isOn: Binding(get: { s?.slackAdvanced ?? false }, set: { ws.updateAsksSettings(["slack_advanced": .bool($0)]) }))
                        .toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small).disabled(!admin || s?.isAdvanced != true)
                }
            }

            SettingsSection(title: "Configuration access", detail: "Who can connect channels and choose their teams and templates.") {
                SettingsRow(label: "Manage Asks configuration", last: true) {
                    Picker("", selection: Binding(get: { app.memberAdmin.permissions?.permissions["manage_asks"] ?? "admin" },
                                                  set: { v in Task { await app.memberAdmin.setPermission("manage_asks", v, app) } })) {
                        Text("Only admins").tag("admin")
                        Text("All members").tag("member")
                    }
                    .labelsHidden().fixedSize().disabled(!admin)
                }
            }

            HStack(alignment: .firstTextBaseline) {
                Text("Channels").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                if ui.canManage(app) { BarButton(title: "New channel", glyph: "plus") { ui.creating = true } }
            }
            .id("asks-channels")
            Text("Each channel files into the teams connected to it. Only a team's own templates can be turned on, and the default template is used when an Ask is created automatically.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.top, 4)
            VStack(spacing: 10) {
                ForEach(ws.intakeChannels.filter { !AskEmailUI.shared.managedIds.contains($0.id) }) { ch in IntakeChannelCard(channelId: ch.id).id("asks-card-" + ch.id) }
            }
            .padding(.top, 12)
            if let e = ui.error { Text(e).font(.inter(12)).foregroundStyle(Color.cText2).padding(.top, 8) }
            // Slack: options, workspaces and the channels the app is in (SlackAsksSettings.swift).
            AsksSlackSection()
            // Email addresses and the web forms portal (AsksEmailSettings.swift).
            AsksEmailSection()
            AsksPortalSection()
            if let e = AskEmailUI.shared.error { Text(e).font(.inter(12)).foregroundStyle(Color.cText2).padding(.top, 8) }
        }
        .task { await app.memberAdmin.refresh(app); await AskEmailUI.shared.load(app) }
        .sheet(isPresented: Binding(get: { ui.creating }, set: { ui.creating = $0 })) { NewIntakeChannelSheet().environment(app) }
    }
}

/// One intake channel: its teams, their templates, the default template and template-free Asks.
struct IntakeChannelCard: View {
    @Environment(AppModel.self) private var app
    let channelId: String

    var body: some View {
        let ws = app.workspace
        let ui = AsksUI.shared
        if let ch = ws.intakeChannel(channelId) {
            let open = ui.expanded.contains(ch.id)
            let manage = ui.canManage(app)
            VStack(alignment: .leading, spacing: 0) {
                Button {
                    if open { ui.expanded.remove(ch.id) } else { ui.expanded.insert(ch.id) }
                } label: {
                    HStack(spacing: 10) {
                        Image(systemName: ch.kind.glyph).font(.system(size: 13, weight: .medium)).foregroundStyle(Color.cText2).frame(width: 18)
                        VStack(alignment: .leading, spacing: 2) {
                            HStack(spacing: 6) {
                                Text(ch.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                                Text(ch.kind.title).font(.inter(11.5)).foregroundStyle(Color.cText3)
                            }
                            Text(AsksRules.summary(ch, in: ws)).font(.inter(12)).foregroundStyle(Color.cText3)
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
                        if ch.isPrivate {
                            Text("Requests sent to the Tangent bot in direct messages or its home. They stay between the requester and the team, so only private teams can be connected.")
                                .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.bottom, 10)
                        }
                        ForEach(ch.teams, id: \.teamId) { entry in teamBlock(ch, entry, manage: manage) }
                        if manage { connectMenu(ch) }
                        Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.vertical, 10)
                        HStack {
                            VStack(alignment: .leading, spacing: 2) {
                                Text("Create Asks without a template").font(.inter(13, .medium)).foregroundStyle(manage ? Color.cText : Color.cText2)
                                Text("People may file with no template; only the team is set.").font(.inter(12)).foregroundStyle(Color.cText3)
                            }
                            .accessibilityHidden(true)
                            Spacer()
                            Toggle("Create Asks without a template", isOn: Binding(get: { ch.allowNoTemplate }, set: { ws.updateIntakeChannel(ch.id, ["allow_no_template": .bool($0)]) }))
                                .toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small).disabled(!manage)
                                .rowText("Create Asks without a template", detail: "People may file with no template; only the team is set.")
                        }
                        // Every message needs a public channel of its own: not All public Slack
                        // channels, and never a private channel (the server never files those).
                        if ch.kind == .slack && SlackAsksRules.offersEveryMessage(intakeId: ch.id, config: SlackAsksUI.shared.config) { autoCreateRow(ch, manage: manage) }
                        if ch.kind == .slack || ch.isPrivate { SlackAskChannelOptions(channelId: ch.id) }
                        if ch.teams.count > 1 {
                            HStack {
                                Text("Default team").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                                Spacer()
                                Picker("", selection: Binding(get: { ch.defaultTeamId }, set: { ws.updateIntakeChannel(ch.id, ["default_team_id": .from($0)]) })) {
                                    Text("None").tag(String?.none)
                                    ForEach(ch.teams, id: \.teamId) { t in Text(ws.teams[t.teamId]?.name ?? "Team").tag(Optional(t.teamId)) }
                                }
                                .labelsHidden().fixedSize().disabled(!manage)
                            }
                            .padding(.top, 8)
                        }
                        if manage, !ui.tokensHidden.contains(ch.id) {
                            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.vertical, 10)
                            AskTokensBlock(channelId: ch.id).id("asks-tokens-" + ch.id)
                        }
                        if manage, !ch.isReserved {
                            HStack { BarButton(title: "Delete channel", glyph: "trash-2") { ws.deleteIntakeChannel(ch.id) } }.padding(.top, 12)
                        }
                    }
                    .padding(14)
                }
            }
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
        }
    }

    /// A Slack channel's own "every message becomes an Ask" switch, behind the workspace's.
    private func autoCreateRow(_ ch: IntakeChannel, manage: Bool) -> some View {
        let ws = app.workspace
        let state = AsksRules.autoCreate(ch, settings: ws.asksSettings)
        let paused = ch.autoCreate && state != .available
        // Turning it off always works; on needs the workspace switch.
        let locked = !manage || (!ch.autoCreate && state != .available)
        return HStack(alignment: .center) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text("Create an Ask from every message").font(.inter(13, .medium)).foregroundStyle(locked ? Color.cText2 : Color.cText)
                    if paused {
                        Text("Paused").font(.inter(11, .medium)).foregroundStyle(Color.cText2)
                            .padding(.horizontal, 6).frame(height: 18).background(Color.cHover, in: Capsule())
                    }
                }
                Text(AsksRules.autoCreateDetail(ch, settings: ws.asksSettings)).font(.inter(12)).foregroundStyle(Color.cText3)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityHidden(true)
            Spacer(minLength: 12)
            Toggle("Create an Ask from every message", isOn: Binding(get: { ch.autoCreate }, set: { ws.setAskAutoCreate(ch.id, $0) }))
                .toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small)
                .rowText("Create an Ask from every message" + (paused ? ", paused" : ""), detail: AsksRules.autoCreateDetail(ch, settings: ws.asksSettings))
                .disabled(locked)
        }
        .padding(.top, 8)
    }

    @ViewBuilder private func teamBlock(_ ch: IntakeChannel, _ entry: IntakeChannelTeam, manage: Bool) -> some View {
        let ws = app.workspace
        if let team = ws.teams[entry.teamId] {
            let templates = AsksRules.eligibleTemplates(team: team.id, in: Array(ws.templates.values))
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    TeamBadge(team: team, size: 16)
                    Text(team.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    if team.isPrivate { Image(systemName: "lock").font(.system(size: 10)).foregroundStyle(Color.cText3) }
                    Spacer()
                    if manage {
                        Button("Disconnect") { ws.disconnectTeam(team.id, from: ch.id) }.buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText3)
                    }
                }
                if templates.isEmpty {
                    Text("\(team.name) has no templates yet. Create team templates in Settings › Templates.").font(.inter(12)).foregroundStyle(Color.cText3).padding(.leading, 24)
                }
                ForEach(templates) { t in
                    let on = entry.templateIds.contains(t.id)
                    let isDefault = ch.defaultTemplateId == t.id
                    HStack(spacing: 8) {
                        Toggle(t.name, isOn: Binding(get: { on }, set: { _ in ws.toggleAskTemplate(t.id, team: team.id, in: ch.id) }))
                            .labelsHidden().disabled(!manage)
                            #if os(macOS)
                            .toggleStyle(.checkbox)
                            #endif
                        Glyph(name: t.isForm ? "square-check" : "file-text", size: 13).foregroundStyle(Color.cText3)
                        Text(t.name).font(.inter(13)).foregroundStyle(on ? Color.cText : Color.cText2).accessibilityHidden(true)
                        if t.form.contains(where: \.required) { Text("Required inputs").font(.inter(11)).foregroundStyle(Color.cText3) }
                        Spacer()
                        if isDefault {
                            Text("Default").font(.inter(11.5, .medium)).foregroundStyle(Color.cText2)
                                .padding(.horizontal, 7).frame(height: 20).background(Color.cHover, in: Capsule())
                            if manage { Button("Clear") { ws.setDefaultAskTemplate(nil, in: ch.id) }.buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText3) }
                        } else if on, manage {
                            Button("Set as default") { ws.setDefaultAskTemplate(t.id, in: ch.id) }.buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText3)
                        }
                    }
                    .padding(.leading, 24).frame(minHeight: 26)
                }
            }
            .padding(.bottom, 10)
        }
    }

    private func connectMenu(_ ch: IntakeChannel) -> some View {
        let ws = app.workspace
        let teams = AsksRules.connectableTeams(ch, in: ws)
        return Menu {
            ForEach(teams) { t in Button(t.name) { ws.connectTeam(t.id, to: ch.id) } }
            if teams.isEmpty { Text(ch.isPrivate ? "No private team to connect" : "Every team is connected") }
        } label: {
            HStack(spacing: 6) { Glyph(name: "plus", size: 12); Text("Connect team") }.font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

/// A channel's intake tokens: one per transport, each with its own name, made with "New token"
/// (shown once) and revoked on its own (`docs/integrations/asks.md`).
struct AskTokensBlock: View {
    @Environment(AppModel.self) private var app
    let channelId: String

    var body: some View {
        @Bindable var ui = AsksUI.shared
        let ws = app.workspace
        let list = ui.tokens[channelId] ?? []
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Intake tokens").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    Text("Give each app or gateway that files into this channel its own token, so you can revoke one without cutting off the others.")
                        .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 12)
                if ui.tokenFormFor != channelId {
                    BarButton(title: "New token", glyph: "plus") { ui.tokenFormFor = channelId; ui.tokenName = ""; ui.tokenVouches = false }.fixedSize()
                }
            }
            if let m = ui.minted, m.channel == channelId, let url = m.token.url {
                VStack(alignment: .leading, spacing: 4) {
                    Text("\(m.token.name) is ready").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                    Text(url).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).textSelection(.enabled)
                        .padding(8).frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    Text("Shown once: copy it now. Send requests to this address with POST.").font(.inter(11.5)).foregroundStyle(Color.cText3)
                }
                .padding(.top, 10)
            }
            if ui.tokenFormFor == channelId {
                VStack(alignment: .leading, spacing: 8) {
                    TextField("Name, like Slack app or Email gateway", text: $ui.tokenName).textFieldStyle(.roundedBorder)
                    HStack {
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Vouches for requesters").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                            Text("Only for a transport that checks who each requester is, like Slack's verified email. Asks are then linked to matching accounts.")
                                .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                        }
                        .accessibilityHidden(true)
                        Spacer(minLength: 12)
                        Toggle("Vouches for requesters", isOn: $ui.tokenVouches).toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small)
                            .rowText("Vouches for requesters", detail: "Only for a transport that checks who each requester is, like Slack's verified email. Asks are then linked to matching accounts.")
                    }
                    HStack(spacing: 8) {
                        Spacer()
                        BarButton(title: "Cancel") { ui.tokenFormFor = nil }.fixedSize()
                        BarButton(title: "Create token", prominent: true) { Task { await ui.createToken(channelId, app) } }.fixedSize()
                    }
                }
                .padding(10)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
                .padding(.top, 10)
            }
            if list.isEmpty, ui.tokens[channelId] != nil {
                Text("No tokens yet. Nothing can file into this channel until you make one.").font(.inter(12)).foregroundStyle(Color.cText3).padding(.top, 10)
            }
            ForEach(list) { t in
                HStack(spacing: 10) {
                    Image(systemName: "key").font(.system(size: 12)).foregroundStyle(Color.cText3).frame(width: 18)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(t.name).font(.inter(13)).foregroundStyle(Color.cText)
                        Text(AsksRules.tokenDetail(t, creator: t.createdBy.flatMap { ws.users[$0]?.name })).font(.inter(11.5)).foregroundStyle(Color.cText3)
                    }
                    Spacer()
                    Button("Revoke", role: .destructive) { Task { await ui.revokeToken(channelId, t, app) } }
                        .buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color(hexString: "#E5484D"))
                }
                .frame(minHeight: 36)
                .padding(.top, 6)
            }
        }
        .task(id: channelId) { await ui.loadTokens(channelId, app) }
    }
}

struct NewIntakeChannelSheet: View {
    @Environment(AppModel.self) private var app
    @State private var name = ""
    @State private var kind: IntakeChannelKind = .slack
    @State private var ref = ""

    var body: some View {
        let s = app.workspace.asksSettings
        let kinds = IntakeChannelKind.allCases.filter { $0 != .private && ($0 != .portal || s?.allowsWebForms == true) }
        VStack(alignment: .leading, spacing: 12) {
            Text("New channel").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            TextField("Name, like #it-help", text: $name).textFieldStyle(.roundedBorder)
            Picker("Kind", selection: $kind) { ForEach(kinds, id: \.self) { Text($0.title).tag($0) } }
            TextField("Channel id, address or page (optional)", text: $ref).textFieldStyle(.roundedBorder)
            HStack {
                Spacer()
                Button("Cancel") { AsksUI.shared.creating = false }.keyboardShortcut(.cancelAction)
                Button("Create") {
                    let n = name.trimmingCharacters(in: .whitespaces)
                    guard !n.isEmpty else { return }
                    let id = app.workspace.createIntakeChannel(name: n, kind: kind, externalRef: ref)
                    AsksUI.shared.expanded.insert(id)
                    AsksUI.shared.creating = false
                }
                .keyboardShortcut(.defaultAction)
            }
        }
        .padding(20).frame(width: 420)
    }
}

/// On an issue that came in as an Ask: who asked, through which channel, and whether it is private.
struct AskRequestCard: View {
    @Environment(AppModel.self) private var app
    let issueId: String

    var body: some View {
        let ws = app.workspace
        if let ask = ws.ask(forIssue: issueId) {
            let ch = ask.channelId.flatMap { ws.intakeChannel($0) }
            HStack(spacing: 10) {
                Image(systemName: ask.isPrivate ? "lock" : (ch?.kind.glyph ?? "bubble.left")).font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText2)
                    .frame(width: 26, height: 26).background(Color.cHover, in: RoundedRectangle(cornerRadius: 6))
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 4) {
                        Text("Ask from").foregroundStyle(Color.cText3)
                        Text(ask.requesterLabel).foregroundStyle(Color.cText)
                        if let e = ask.requesterEmail, ask.requesterName != nil { Text(e).foregroundStyle(Color.cText3) }
                    }
                    .font(.inter(13, .medium))
                    Text([ch.map { "via \($0.name)" }, ask.isPrivate ? "Private: only the requester and this team see it" : nil,
                          ask.requesterUserId == nil ? "No Tangent account" : nil].compactMap { $0 }.joined(separator: " · "))
                        .font(.inter(12)).foregroundStyle(Color.cText3)
                }
                Spacer()
            }
            .padding(10)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            .padding(.top, 18)
        }
    }
}
