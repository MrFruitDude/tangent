import SwiftUI
import TangentKit

// MARK: Settings › Notifications (INBOX-15, INBOX-18, INBOX-19, INBOX-21)

/// Which channel page is open. Kept outside the view so automation can open one.
@Observable
@MainActor
final class NotificationSettingsUI {
    static let shared = NotificationSettingsUI()
    var channel: NotificationChannel?
    var status: DeliveryStatus?
    var statusError: String?

    func loadStatus(_ app: AppModel) async {
        do {
            status = try await app.sync.deliveryStatus()
            statusError = nil
        } catch {
            statusError = error.localizedDescription
        }
    }
}

/// Every notification lands in the inbox; this page chooses where else each kind alerts me:
/// a list of channels, each opening its own page with an on/off switch and the event groups.
struct NotificationSettings: View {
    @Environment(AppModel.self) private var app
    private var ui: NotificationSettingsUI { .shared }
    /// The server's delivery status as this page last loaded it. The shared model's change alone
    /// could arrive while the channel page was mid-update and be lost: Mobile, opened switched
    /// off, never showed "Push isn't set up" (round 4). Setting this state after the load
    /// always redraws the page, and the page takes the status as an input.
    @State private var loaded: DeliveryStatus?
    #if os(macOS)
    @State private var badge = DockBadge.enabled
    #endif

    var body: some View {
        Group {
            if let channel = ui.channel {
                ChannelPage(channel: channel, status: ui.status ?? loaded)
            } else {
                overview
            }
        }
        .task {
            await ui.loadStatus(app)
            loaded = ui.status
        }
    }

    @ViewBuilder private var overview: some View {
        let c = app.workspace.notificationChannels
        Text("Notifications").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
        Text("Every notification lands in your inbox. Choose where else Tangent alerts you, and about what. You never get notified about your own changes.")
            .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true).padding(.bottom, 22)
        SettingsSection(title: "Channels") {
            ForEach(Array(NotificationChannel.allCases.enumerated()), id: \.element) { i, ch in
                Button { ui.channel = ch } label: {
                    HStack(spacing: 12) {
                        Circle().fill(isOn(ch, c) ? Color(red: 0.30, green: 0.72, blue: 0.51) : Color.cText3.opacity(0.45)).frame(width: 8, height: 8)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(ch.title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                            Text(summary(ch, c)).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                        }
                        Spacer()
                        Glyph(name: "chevron-right", size: 12).foregroundStyle(Color.cText3)
                    }
                    .padding(.horizontal, 14).frame(minHeight: 52).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .overlay(alignment: .bottom) { if i < NotificationChannel.allCases.count - 1 { SettingsDivider() } }
            }
        }
        #if os(macOS)
        SettingsSection(title: "This Mac") {
            SettingsRow(label: "Unread badge on the Dock icon", detail: "Show how many inbox items are unread on Tangent's icon.", last: true) {
                Toggle("Unread badge on the Dock icon", isOn: $badge).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                    .onChange(of: badge) { _, v in DockBadge.enabled = v }
            }
        }
        #endif
        if PulseUI.shared.settings.enabled, app.workspace.me?.isGuest != true { PulseSummarySection() }  // PulseViews.swift (INBOX-23)
        ServerMailSection()
    }

    private func isOn(_ ch: NotificationChannel, _ c: NotificationChannels) -> Bool {
        ch == .slack ? slackDirectMessages(app) : c.isEnabled(ch)
    }

    private func summary(_ ch: NotificationChannel, _ c: NotificationChannels) -> String {
        guard isOn(ch, c) else {
            if ch == .slack { return slackLinked(app) ? "Off" : "Link your Slack account to turn this on" }
            return "Off"
        }
        if ch == .slack { return "On for everything in your inbox" }
        let n = c.enabledCount(ch), total = NotificationCategory.all.count
        var parts = [n == total ? "On for all \(total) types" : "On for \(n) of \(total) types"]
        if ch == .email { parts.append(c.emailDigest ? "Digest" : "Each notification") }
        if ch == .mobile, c.schedule.enabled { parts.append(c.schedule.summary) }
        return parts.joined(separator: " · ")
    }
}

@MainActor func slackLinked(_ app: AppModel) -> Bool {
    guard let s = app.slack.status, let i = app.slack.install else { return false }
    return s.me(in: i).linked
}

@MainActor func slackDirectMessages(_ app: AppModel) -> Bool {
    guard let s = app.slack.status, let i = app.slack.install else { return false }
    return s.me(in: i).dm
}

/// One channel: its switch, channel options (email format, reachable hours) and event groups.
private struct ChannelPage: View {
    @Environment(AppModel.self) private var app
    let channel: NotificationChannel
    let status: DeliveryStatus?
    private var ui: NotificationSettingsUI { .shared }

    var body: some View {
        let ws = app.workspace
        let c = ws.notificationChannels
        let on = channel == .slack ? slackDirectMessages(app) : c.isEnabled(channel)
        #if DEBUG
        let _ = ChannelPageProbe.rendered(status: status != nil)
        #endif
        Button { ui.channel = nil } label: {
            HStack(spacing: 4) {
                Glyph(name: "chevron-left", size: 12)
                Text("Notifications").font(.inter(12.5, .medium))
            }
            .foregroundStyle(Color.cText3)
        }
        .buttonStyle(.plain).padding(.bottom, 10)
        Text(channel.title).font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 6)
        Text(channel.detail).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.bottom, 22)

        if let note = channel.serverNotice(status: status, slackLinked: slackLinked(app)) {
            HStack(alignment: .top, spacing: 8) {
                Glyph(name: "bell", size: 13)
                Text(note).font(.inter(12.5)).fixedSize(horizontal: false, vertical: true)
            }
            .foregroundStyle(Color.cText2)
            .padding(.horizontal, 12).padding(.vertical, 8).frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            .padding(.bottom, 16)
        }

        SettingsSection(title: "Delivery") {
            SettingsRow(label: "Enable \(channel == .slack ? "Slack" : channel.title.lowercased()) notifications", last: channel != .email) {
                Toggle("Enable \(channel == .slack ? "Slack" : channel.title.lowercased()) notifications", isOn: Binding(get: { on }, set: { v in setChannel(v) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                    .disabled(channel == .slack && !slackLinked(app))
            }
            if channel == .email {
                SettingsRow(label: "Notification format", detail: c.emailDigest
                    ? "A summary of what you haven't read yet. It waits a few minutes for assignments, mentions and urgent issues, half an hour for most changes, and a few hours for finished or backlog work."
                    : "An email for each notification as it arrives.", last: true) {
                    Menu {
                        Button("Digest") { ws.updateNotificationChannels { $0.setEmailDigest(true) } }
                        Button("Each notification") { ws.updateNotificationChannels { $0.setEmailDigest(false) } }
                    } label: { Chip { Text(c.emailDigest ? "Digest" : "Each notification") } }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                        .disabled(!on)
                }
            }
        }
        if channel == .mobile { ReachableHoursSection(disabled: !on) }

        SettingsSection(title: "Notify me about", detail: channel == .slack
                        ? "Slack direct messages carry everything that reaches your inbox; types can't be picked for Slack yet."
                        : channel == .email ? "Types are grouped; a group is switched as a whole. Notifications you already read in Tangent are never emailed."
                        : "Types are grouped; a group is switched as a whole.") {
            let all = NotificationCategory.all
            ForEach(Array(all.enumerated()), id: \.element.id) { i, cat in
                SettingsRow(label: cat.title, detail: cat.detail, last: i == all.count - 1) {
                    Toggle(cat.title, isOn: Binding(get: { channel == .slack ? on : c.isOn(cat.id, for: channel) },
                                             set: { v in ws.updateNotificationChannels { $0.setCategory(cat.id, for: channel, on: v) } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                        .disabled(!on || channel == .slack)
                }
            }
        }
        // Off: the one disabled style (labels in ink 3, the switches' own disabled look), not an
        // opacity over the whole card.
        .disabled(!on)
        .id("notify-me-about")
    }

    private func setChannel(_ on: Bool) {
        if channel == .slack {
            guard let w = app.slack.install?.workspaceId else { return }
            Task { await app.slackChange { _ = try await app.sync.slackSetDirectMessages(on, workspace: w) } }
            return
        }
        app.workspace.updateNotificationChannels { $0.setEnabled(channel, on) }
    }
}

#if DEBUG
/// How often the channel page's body ran and what it saw (`r5 channel`).
enum ChannelPageProbe {
    nonisolated(unsafe) static var renders = 0
    nonisolated(unsafe) static var lastSawStatus = false
    static func rendered(status: Bool) { renders += 1; lastSawStatus = status }
}
#endif

/// Reachable hours for phone push (INBOX-18).
private struct ReachableHoursSection: View {
    @Environment(AppModel.self) private var app
    let disabled: Bool

    var body: some View {
        let ws = app.workspace
        let h = ws.notificationChannels.schedule
        let set: (ReachableHours) -> Void = { new in ws.updateNotificationChannels { $0.setSchedule(new) } }
        SettingsSection(title: "Reachable hours", detail: "Outside these hours your phone stays quiet; notifications wait in your inbox.") {
            SettingsRow(label: "Only push during reachable hours", detail: h.enabled ? h.summary + " (\(h.timeZone.replacingOccurrences(of: "_", with: " ")))" : "Push at any time.", last: !h.enabled) {
                Toggle("Only push during reachable hours", isOn: Binding(get: { h.enabled }, set: { v in var n = h; n.enabled = v; set(n) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            if h.enabled {
                SettingsRow(label: "Days") {
                    HStack(spacing: 4) {
                        ForEach(1...7, id: \.self) { d in
                            let name = ["M", "T", "W", "T", "F", "S", "S"][d - 1]
                            let picked = h.days.contains(d)
                            Button {
                                var n = h
                                if picked { n.days.removeAll { $0 == d } } else { n.days.append(d) }
                                set(n)
                            } label: {
                                Text(name).font(.inter(12, .medium)).foregroundStyle(picked ? Color.white : Color.cText2)
                                    .frame(width: 24, height: 24)
                                    .background(picked ? Color.accentColor : Color.cHover, in: RoundedRectangle(cornerRadius: 5))
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
                SettingsRow(label: "From") {
                    hourMenu(h.start) { var n = h; n.start = $0; set(n) }
                }
                SettingsRow(label: "Until") {
                    hourMenu(h.end) { var n = h; n.end = $0; set(n) }
                }
                SettingsRow(label: "Time zone", last: true) {
                    Picker("", selection: Binding(get: { h.timeZone }, set: { v in var n = h; n.timeZone = v; set(n) })) {
                        ForEach(TimeZone.knownTimeZoneIdentifiers.sorted(), id: \.self) { Text($0.replacingOccurrences(of: "_", with: " ")).tag($0) }
                        if !TimeZone.knownTimeZoneIdentifiers.contains(h.timeZone) { Text(h.timeZone).tag(h.timeZone) }
                    }
                    .labelsHidden().frame(width: 220)
                }
            }
        }
        .disabled(disabled)  // SettingsSection and SettingsRow draw the disabled ink
    }

    private func hourMenu(_ value: String, _ pick: @escaping (String) -> Void) -> some View {
        Menu {
            ForEach(0..<48, id: \.self) { i in
                let t = String(format: "%02d:%02d", i / 2, (i % 2) * 30)
                Button(t) { pick(t) }
            }
        } label: { Chip { Text(value) } }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

/// Mail from the server itself (INBOX-21): the self-hosted counterpart of product mail.
private struct ServerMailSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let c = ws.notificationChannels
        let kinds = ServerMailKind.allCases
        SettingsSection(title: "Updates from your server", detail: "Email your server's admins send to everyone who wants it, separate from notifications.") {
            ForEach(Array(kinds.enumerated()), id: \.element) { i, k in
                SettingsRow(label: k.title, detail: k.detail, last: i == kinds.count - 1) {
                    Toggle(k.title, isOn: Binding(get: { c.wantsMail(k) }, set: { v in ws.updateNotificationChannels { $0.setMail(k, v) } }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                }
            }
        }
    }
}

// MARK: Intake email (ISS-04, ISS-05)

/// The workspace's team and template intake addresses, loaded on demand.
@Observable
@MainActor
final class IntakeEmailUI {
    static let shared = IntakeEmailUI()
    var list: IntakeEmailList?
    /// Why loading the addresses failed.
    var error: String?
    /// Why a team's switch didn't change (TangentKit `IntakeEmailError`, e.g. "Only admins
    /// can change this"), shown under that switch until it next changes.
    var teamErrors: [String: String] = [:]

    func load(_ app: AppModel) async {
        do {
            list = try await app.sync.intakeEmail()
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }

    @discardableResult
    func setTeam(_ app: AppModel, team: String, on: Bool) async -> String? {
        do {
            _ = try await app.sync.setTeamIntakeEmail(team: team, enabled: on)
            teamErrors[team] = nil
            await load(app)
            return nil
        } catch {
            teamErrors[team] = error.localizedDescription
            return error.localizedDescription
        }
    }

    @discardableResult
    func setTemplate(_ app: AppModel, template: String, on: Bool, team: String? = nil) async -> String? {
        do {
            _ = try await app.sync.setTemplateIntakeEmail(template: template, enabled: on, team: team)
            await load(app)
            return nil
        } catch {
            self.error = error.localizedDescription
            return self.error
        }
    }
}

/// Team settings: "Create issues by email" with the generated address.
struct TeamIntakeEmailSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String
    private var ui: IntakeEmailUI { .shared }

    var body: some View {
        let address = ui.list?.team(teamId)
        SettingsSection(title: "Email intake", detail: "Anyone, with or without an account, can file an issue by emailing this team. The subject becomes the title and the message the description; attachments up to 25 MB are copied. Senders get no reply.") {
            let problem = ui.teamErrors[teamId] ?? (ui.list == nil ? ui.error.map { "Couldn't load the address: \($0)" } : nil)
            SettingsRow(label: "Create issues by email", detail: address == nil ? "Generates a private address for this team." : nil, last: address == nil && problem == nil) {
                Toggle("Create issues by email", isOn: Binding(get: { address != nil }, set: { v in Task { await ui.setTeam(app, team: teamId, on: v) } }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            if let problem {
                Text(problem).font(.inter(12)).foregroundStyle(Color.red)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 14).padding(.bottom, 10)
                .accessibilityLabel("Email intake: \(problem)")
            }
            if let address {
                SettingsRow(label: "Address", detail: ui.list?.domain == nil ? "Your server has no intake domain yet (TANGENT_INBOUND_EMAIL_DOMAIN)." : intakeDetail(address), last: true) {
                    IntakeAddressText(address: address)
                }
            }
        }
        .task { if ui.list == nil { await ui.load(app) } }
    }

    private func intakeDetail(_ a: IntakeAddress) -> String {
        a.lastUsedAt == nil ? "No email received yet." : "Last email \(Dates.parse(a.lastUsedAt).map { $0.formatted(date: .abbreviated, time: .shortened) } ?? "")."
    }
}

/// An address with a copy button.
struct IntakeAddressText: View {
    @Environment(AppModel.self) private var app
    let address: IntakeAddress
    var body: some View {
        HStack(spacing: 6) {
            Text(address.display).font(.system(size: 12, design: .monospaced)).foregroundStyle(Color.cText2)
                .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
            Button { app.copy(address.display) } label: { Glyph(name: "copy", size: 12).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain).help("Copy address")
        }
    }
}
