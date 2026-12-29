import SwiftUI
import AVFoundation
import TangentKit

// The Updates feed in the sidebar (INBOX-22) with For me, Popular, Recent and private custom
// feeds (INBOX-25); its subscribe menu with the digest schedule (INBOX-23); Settings › Updates
// for admins (INBOX-24); the digest in the inbox, read aloud on request (INBOX-26).
// Rules: TangentKit/Pulse.swift and server/src/pulse.rs. Automation verbs: macOS/Automation+Pulse.swift.

/// What the feed keeps between redraws. The automation verbs drive the same state.
@MainActor @Observable
final class PulseUI {
    static let shared = PulseUI()

    var settings = PulseSettings()
    var loaded = false
    var tab: PulseTab = .forMe
    /// One of my custom feeds, shown instead of the built-in tabs' filterless list.
    var feedId: String?
    var creatingFeed = false
    var lastError: String?
    let speaker = PulseSpeaker()

    /// The sidebar shows the feed while the workspace has it on, never to guests, as I chose.
    static func showsInSidebar(_ ws: Workspace) -> Bool {
        guard ws.me?.isGuest != true, shared.settings.enabled else { return false }
        switch ws.pulsePrefs.sidebar {
        case .always: return true
        case .badged: return ws.pulseBadge() > 0
        case .never: return false
        }
    }

    func refresh(_ app: AppModel) async {
        guard app.workspace.meId != nil else { return }
        if let s = try? await app.sync.pulseSettings() { settings = s; loaded = true }
        // The feed leaves initiative updates out while initiatives are off, as the server does.
        if let i = try? await app.sync.initiativeSettings() { app.workspace.initiativesEnabled = i.enabled }
    }

    /// Admins turn the feed on or off and set the default digest schedule.
    func save(_ s: PulseSettings, _ app: AppModel) async {
        do { settings = try await app.sync.setPulseSettings(s); lastError = nil } catch { lastError = "\(error)" }
    }

    /// The list on screen: the tab, narrowed by the chosen custom feed.
    func entries(_ ws: Workspace) -> [InitiativeFeedUpdate] {
        let feed = feedId.flatMap { id in ws.pulsePrefs.feeds.first { $0.id == id }?.id }
        return ws.pulseFeed(feed == nil ? tab : .recent, feed: feed)
    }
}

/// Reads a digest aloud with the system voice (INBOX-26). In automated runs the volume is zero,
/// so a test run never makes the Mac talk; the speech itself still runs and reports its state.
@MainActor @Observable
final class PulseSpeaker: NSObject, AVSpeechSynthesizerDelegate {
    private let synth = AVSpeechSynthesizer()
    /// The notification being read, while it is read.
    private(set) var playingId: String?
    private(set) var text = ""
    /// Characters spoken so far (the word being spoken starts here).
    private(set) var spoken = 0
    private(set) var finished = 0
    private(set) var started = 0

    override init() {
        super.init()
        synth.delegate = self
    }

    var isSpeaking: Bool { playingId != nil }

    func play(_ notificationId: String, text: String) {
        stop()
        let u = AVSpeechUtterance(string: text)
        u.rate = AVSpeechUtteranceDefaultSpeechRate
        u.voice = AVSpeechSynthesisVoice(language: "en-US")
        if AppModel.automated { u.volume = 0 }
        self.text = text
        spoken = 0
        playingId = notificationId
        synth.speak(u)
    }

    func stop() {
        if synth.isSpeaking { synth.stopSpeaking(at: .immediate) }
        playingId = nil
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didStart utterance: AVSpeechUtterance) {
        Task { @MainActor in self.started += 1 }
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, willSpeakRangeOfSpeechString range: NSRange, utterance: AVSpeechUtterance) {
        Task { @MainActor in self.spoken = range.location }
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didFinish utterance: AVSpeechUtterance) {
        Task { @MainActor in self.playingId = nil; self.finished += 1 }
    }

    nonisolated func speechSynthesizer(_ s: AVSpeechSynthesizer, didCancel utterance: AVSpeechUtterance) {
        Task { @MainActor in if !self.synth.isSpeaking { self.playingId = nil } }
    }

    /// For the automation readout.
    var synthesizerSpeaking: Bool { synth.isSpeaking }
}

// MARK: Feed page

struct PulsePage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = PulseUI.shared
        @Bindable var bui = ui
        let prefs = ws.pulsePrefs
        let entries = ui.entries(ws)
        VStack(spacing: 0) {
            PageBar(tabs: true) {
                ForEach(PulseTab.allCases, id: \.self) { t in
                    InitiativePill(label: t.title, on: ui.feedId == nil && ui.tab == t) { ui.feedId = nil; ui.tab = t }
                }
                // My private feeds: only I see them (INBOX-25).
                ForEach(prefs.feeds) { f in
                    InitiativePill(label: f.name, on: ui.feedId == f.id) { ui.feedId = f.id }
                        .contextMenu {
                            Button("Delete feed", role: .destructive) { if ui.feedId == f.id { ui.feedId = nil }; ws.removePulseFeed(f.id) }
                        }
                }
                Button { ui.creatingFeed = true } label: { RoundFaceGlyph(glyph: "plus") }
                    .buttonStyle(.plain).help("New feed")
            } trailing: {
                PulseSubscribeMenu()
                if ws.me?.isAdmin == true {
                    Button { app.go(.settings(.pulse)) } label: { RoundFaceGlyph(glyph: "settings") }
                        .buttonStyle(.plain).help("Update feed settings")
                }
            }
            if ui.loaded, !ui.settings.enabled {
                PageEmpty(glyph: "activity", title: "The update feed is off",
                          detail: ws.me?.isAdmin == true
                              ? "The feed collects project and initiative updates in one place and sends people summaries of what they follow."
                              : "An admin can turn on the feed of project and initiative updates.",
                          art: .updates, actionTitle: ws.me?.isAdmin == true ? "Turn on the feed" : nil) {
                    Task { await ui.save(PulseSettings(enabled: true, schedule: ui.settings.schedule), app) }
                }
            } else if entries.isEmpty {
                PageEmpty(glyph: "activity", title: emptyTitle(ui), detail: emptyDetail(ui), art: .updates)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 18) {
                        ForEach(entries) { e in
                            VStack(alignment: .leading, spacing: 0) {
                                InitiativeFeedSourceLabel(update: e)  // InitiativeTreeViews.swift
                                switch e {
                                case .project(let u): UpdateCard(update: u)
                                case .initiative(let u): InitiativeUpdateCard(update: u)
                                }
                            }
                            .id(e.id)
                        }
                    }
                    .frame(maxWidth: 720, alignment: .leading)
                    .padding(.horizontal, 24).padding(.vertical, 20)
                    .frame(maxWidth: .infinity)
                }
            }
        }
        .task {
            await ui.refresh(app)
            // The device's zone, unless I chose one in Settings › Notifications.
            ws.notePulseTimeZone()
            ws.markPulseSeen()
        }
        .sheet(isPresented: $bui.creatingFeed) { PulseNewFeedSheet { ui.creatingFeed = false }.environment(app) }
    }

    private func emptyTitle(_ ui: PulseUI) -> String {
        if ui.feedId != nil { return "Nothing in this feed" }
        return ui.tab == .forMe ? "No updates for you yet" : "No updates yet"
    }

    private func emptyDetail(_ ui: PulseUI) -> String {
        if ui.feedId != nil { return "No update matches this feed's filters." }
        switch ui.tab {
        case .forMe: return "Updates from projects you're part of or follow, and from initiatives you own, show up here. Subscribe to more from the bell menu."
        case .popular: return "Updates people reacted to or commented on in the last 30 days show up here."
        case .recent: return "Every project and initiative update you can see shows up here, newest first."
        }
    }
}

/// The bell menu: my digest schedule and what I subscribe to beyond what I follow anyway.
struct PulseSubscribeMenu: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let prefs = ws.pulsePrefs
        let ui = PulseUI.shared
        Menu {
            Section("Summaries in your inbox") {
                Button { ws.updatePulsePrefs { $0.schedule = nil } } label: {
                    check(prefs.schedule == nil, "Workspace default (\(ui.settings.schedule.title.lowercased()))")
                }
                ForEach(PulseSchedule.allCases, id: \.self) { s in
                    Button { ws.updatePulsePrefs { $0.schedule = s } } label: { check(prefs.schedule == s, s.title) }
                }
            }
            Menu("Initiatives") {
                ForEach(ws.initiatives.values.sorted { $0.sortOrder < $1.sortOrder }) { i in
                    Button { ws.togglePulseSubscription(initiative: i.id) } label: { check(prefs.initiatives.contains(i.id), i.name) }
                }
            }
            Menu("Teams") {
                ForEach(TeamRules.sidebarTeams(ws)) { t in
                    Button { ws.togglePulseSubscription(team: t.id) } label: { check(prefs.teams.contains(t.id), t.name) }
                }
            }
            Section("Sidebar") {
                ForEach(PulseSidebar.allCases, id: \.self) { s in
                    Button { ws.updatePulsePrefs { $0.sidebar = s } } label: { check(prefs.sidebar == s, s.title) }
                }
            }
        } label: {
            RoundFaceGlyph(glyph: "bell")
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Subscriptions and summaries")
    }

    @ViewBuilder private func check(_ on: Bool, _ title: String) -> some View {
        if on { Label(title, systemImage: "checkmark") } else { Text(title) }
    }
}

/// A new private feed: a name and the filters it keeps.
struct PulseNewFeedSheet: View {
    @Environment(AppModel.self) private var app
    let done: () -> Void
    @State private var name = ""
    @State private var filter = PulseFilter()

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 14) {
            Text("New feed").font(.inter(16, .semibold)).foregroundStyle(Color.cText)
            Text("Only you see your feeds. They narrow the updates you read without changing what you follow.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            TextField("Feed name", text: $name).textFieldStyle(.roundedBorder)
            chips("Kind", options: [("project", "Projects"), ("initiative", "Initiatives")], selection: $filter.kinds)
            chips("Health", options: ProjectHealth.allCases.map { ($0.rawValue, $0.title) }, selection: $filter.health)
            chips("Teams", options: TeamRules.sidebarTeams(ws).map { ($0.id, $0.name) }, selection: $filter.teams)
            chips("Initiatives", options: ws.initiatives.values.sorted { $0.sortOrder < $1.sortOrder }.map { ($0.id, $0.name) }, selection: $filter.initiatives)
            HStack {
                Spacer()
                Button("Cancel") { done() }.keyboardShortcut(.cancelAction)
                Button("Create feed") {
                    let id = ws.addPulseFeed(name: name.trimmingCharacters(in: .whitespaces), filter: filter)
                    PulseUI.shared.feedId = id
                    done()
                }
                .keyboardShortcut(.defaultAction)
                .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(20).frame(width: 460)
    }

    private func chips(_ label: String, options: [(String, String)], selection: Binding<[String]>) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(label).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            FlowLayout(spacing: 6) {
                ForEach(options, id: \.0) { (id, title) in
                    let on = selection.wrappedValue.contains(id)
                    Button {
                        if on { selection.wrappedValue.removeAll { $0 == id } } else { selection.wrappedValue.append(id) }
                    } label: {
                        Text(title).font(.inter(12.5)).foregroundStyle(on ? Color.cText : Color.cText3)
                            .padding(.horizontal, 9).frame(height: 24)
                            .background(Capsule().fill(on ? Color.cSelected : Color.clear))
                            .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
                            .contentShape(Capsule())
                    }
                    .buttonStyle(.plain)
                }
            }
        }
    }
}

// MARK: Digest in the inbox

/// A digest notification opened in the inbox: what came in, with Play to hear it.
struct PulseDigestDetail: View {
    @Environment(AppModel.self) private var app
    let notification: InboxNotification

    var body: some View {
        let ui = PulseUI.shared
        if let d = PulseDigest(notification) {
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    header(d)
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(Array(d.items.enumerated()), id: \.element.id) { i, item in
                            row(item)
                            if i < d.items.count - 1 { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
                        }
                    }
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 10))
                    .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.cBorder, lineWidth: 1))
                    Text("Summaries go out around 6:00 in your time zone (\(d.timezone)). Change how often from the update feed's bell menu or here.")
                        .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                }
                .frame(maxWidth: 680, alignment: .leading)
                .padding(.horizontal, 28).padding(.vertical, 24)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .task { await ui.refresh(app) }
            .onDisappear { if ui.speaker.playingId == notification.id { ui.speaker.stop() } }
        } else {
            PageEmpty(glyph: "activity", title: "Summary unavailable", detail: "This summary could not be read.")
        }
    }

    private func header(_ d: PulseDigest) -> some View {
        let ws = app.workspace
        let ui = PulseUI.shared
        let playing = ui.speaker.playingId == notification.id
        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                Glyph(name: "activity", size: 18).foregroundStyle(Color.cAccent)
                VStack(alignment: .leading, spacing: 2) {
                    Text(d.title).font(.inter(17, .semibold)).foregroundStyle(Color.cText)
                    Text(d.dateTitle).font(.inter(12.5)).foregroundStyle(Color.cText3)
                }
                Spacer()
                Button {
                    if playing { ui.speaker.stop() } else { ui.speaker.play(notification.id, text: ws.pulseNarration(d)) }
                } label: {
                    HStack(spacing: 6) {
                        Glyph(name: playing ? "square" : "volume-2", size: 13)
                        Text(playing ? "Stop" : "Play").font(.inter(12.5, .medium))
                    }
                    .foregroundStyle(playing ? Color.white : Color.cText)
                    .padding(.horizontal, 11).frame(height: 28)
                    .background(playing ? Color.cAccent : Color.cPanelRaised, in: Capsule())
                    .overlay(Capsule().strokeBorder(playing ? Color.clear : Color.cBorder, lineWidth: 1))
                    .contentShape(Capsule())
                }
                .buttonStyle(.plain)
                .help(playing ? "Stop reading" : "Read this summary aloud")
                .accessibilityLabel(playing ? "Stop reading the summary" : "Play the summary")
                scheduleMenu
            }
            HStack(spacing: 14) {
                Text(d.items.count == 1 ? "1 update" : "\(d.items.count) updates").font(.inter(13, .medium)).foregroundStyle(Color.cText2)
                ForEach(d.tally, id: \.0) { h, n in
                    HStack(spacing: 5) {
                        HealthIcon(state: ProjectHealthState(health: h), size: 12)
                        Text("\(n) \(h.title.lowercased())").font(.inter(12.5)).foregroundStyle(Color.cText2)
                    }
                }
            }
        }
    }

    private var scheduleMenu: some View {
        let ws = app.workspace
        let prefs = ws.pulsePrefs
        let ui = PulseUI.shared
        return Menu {
            Button { ws.updatePulsePrefs { $0.schedule = nil } } label: {
                if prefs.schedule == nil { Label("Workspace default", systemImage: "checkmark") } else { Text("Workspace default") }
            }
            ForEach(PulseSchedule.allCases, id: \.self) { s in
                Button { ws.updatePulsePrefs { $0.schedule = s } } label: {
                    if prefs.schedule == s { Label(s.title, systemImage: "checkmark") } else { Text(s.title) }
                }
            }
        } label: {
            Text(ws.effectivePulseSchedule(workspace: ui.settings).title).font(.inter(12.5)).foregroundStyle(Color.cText2)
        }
        .menuStyle(.button).fixedSize()
        .help("How often summaries arrive")
    }

    private func row(_ item: PulseDigestItem) -> some View {
        let ws = app.workspace
        let agent = item.isProject ? ws.projectUpdates[item.updateId]?.agentId : ws.initiativeUpdates[item.updateId]?.agentId
        return Button {
            if item.isProject { app.openUpdate(item.targetId, item.updateId) } else {
                app.go(.initiative(item.targetId))
                InitiativeUI.shared.tab = .updates
                InitiativeUI.shared.focusedUpdateId = item.updateId
            }
        } label: {
            HStack(alignment: .top, spacing: 10) {
                HealthIcon(state: ProjectHealthState(health: item.health), size: 13).padding(.top, 2)
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        if item.isProject, let p = ws.projects[item.targetId] { ProjectIcon(project: p, size: 13) } else if !item.isProject { Glyph(name: "target", size: 13).foregroundStyle(Color.cText3) }
                        Text(item.targetName).font(.inter(13.5, .semibold)).foregroundStyle(Color.cText).lineLimit(1)
                        Text(item.health.title).font(.inter(12, .medium)).foregroundStyle(item.health.color)
                        Spacer(minLength: 4)
                        AuthorAvatar(userId: item.userId, agentId: agent, size: 16)
                        Text(ws.author(item.userId, agent: agent)?.name ?? "Someone").font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
                        if let at = item.createdAt { Text(DateText.relative(at)).font(.inter(12)).foregroundStyle(Color.cText3) }
                    }
                    if !item.excerpt.isEmpty {
                        Text(item.excerpt).font(.inter(13)).foregroundStyle(Color.cText2).lineLimit(3).multilineTextAlignment(.leading)
                    }
                }
            }
            .padding(.horizontal, 14).padding(.vertical, 12)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

// MARK: Settings › Notifications: my summary schedule

/// Update summaries in Settings › Notifications: how often mine arrive (INBOX-23).
struct PulseSummarySection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = PulseUI.shared
        let prefs = ws.pulsePrefs
        let device = TimeZone.current.identifier
        SettingsSection(title: "Update summaries", detail: "A summary of the project and initiative updates you follow, in your inbox around 6:00 in your time zone.") {
            SettingsRow(label: "Send me a summary", detail: prefs.schedule == nil ? "Following the workspace default." : nil) {
                Picker("", selection: Binding(get: { prefs.schedule?.rawValue ?? "default" },
                                              set: { v in ws.updatePulsePrefs { $0.schedule = PulseSchedule(rawValue: v) } })) {
                    Text("Workspace default (\(ui.settings.schedule.title.lowercased()))").tag("default")
                    ForEach(PulseSchedule.allCases, id: \.self) { Text($0.title).tag($0.rawValue) }
                }
                .labelsHidden().fixedSize()
            }
            SettingsRow(label: "Time zone",
                        detail: prefs.timezoneIsAutomatic ? "Follows this device: \(PulseSummarySection.zoneTitle(prefs.timezone ?? device))." : "Summaries arrive around 6:00 in \(PulseSummarySection.zoneTitle(prefs.timezone ?? device)).",
                        last: true) {
                Picker("", selection: Binding(get: { prefs.timezoneIsAutomatic ? "auto" : (prefs.timezone ?? "auto") },
                                              set: { v in ws.setPulseTimeZone(v == "auto" ? nil : v) })) {
                    Text("Automatic (\(PulseSummarySection.zoneTitle(device)))").tag("auto")
                    Divider()
                    ForEach(PulseSummarySection.zones, id: \.self) { Text(PulseSummarySection.zoneTitle($0)).tag($0) }
                }
                .labelsHidden().fixedSize()
            }
        }
        .id("update-summaries")
        .task { await ui.refresh(app) }
    }

    /// Every zone the system knows, by name.
    static let zones = TimeZone.knownTimeZoneIdentifiers.sorted()

    /// "Europe/Zurich (GMT+1)".
    static func zoneTitle(_ id: String) -> String {
        guard let z = TimeZone(identifier: id) else { return id }
        let secs = z.secondsFromGMT()
        let h = abs(secs) / 3600, m = (abs(secs) % 3600) / 60
        let offset = secs == 0 ? "GMT" : "GMT\(secs < 0 ? "-" : "+")\(h)\(m > 0 ? String(format: ":%02d", m) : "")"
        return "\(id.replacingOccurrences(of: "_", with: " ")) (\(offset))"
    }
}

// MARK: Settings › Updates (admins)

struct PulseSettingsPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = PulseUI.shared
        let s = ui.settings
        let admin = app.workspace.me?.isAdmin == true
        VStack(alignment: .leading, spacing: 0) {
            Text("Update feed").font(.inter(22, .semibold)).foregroundStyle(Color.cText)
            Text("One place for every project and initiative update, and a summary in each person's inbox of the updates they follow.")
                .font(.inter(13)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                .padding(.top, 6).padding(.bottom, 28)
            SettingsSection(title: "General") {
                SettingsRow(label: "Enable the update feed", detail: "Shows the feed in the sidebar and sends scheduled summaries. Guests never get it.") {
                    Toggle("Enable the update feed", isOn: Binding(get: { s.enabled }, set: { v in Task { await ui.save(PulseSettings(enabled: v, schedule: s.schedule), app) } }))
                        .toggleStyle(.tangentSwitch).labelsHidden().controlSize(.small).disabled(!admin)
                }
                SettingsRow(label: "Default summary schedule", detail: "When summaries reach people's inboxes, around 6:00 in their time zone. Anyone can choose their own.", last: true) {
                    Picker("", selection: Binding(get: { s.schedule }, set: { v in Task { await ui.save(PulseSettings(enabled: s.enabled, schedule: v), app) } })) {
                        ForEach(PulseSchedule.allCases, id: \.self) { Text($0.title).tag($0) }
                    }
                    .labelsHidden().fixedSize().disabled(!admin)
                }
            }
            if let e = ui.lastError { Text(e).font(.inter(12)).foregroundStyle(Color.red).padding(.top, 8) }
        }
        .task { await ui.refresh(app) }
    }
}
