import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
import UniformTypeIdentifiers
#endif

// MARK: - Preferences (PREF-01 … PREF-13)

/// My preferences, above the device-only notification switches (Settings › Preferences).
/// Everything here is my `user_settings` row, so it follows me to every device.
struct AccountPreferencesSections: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let s = ws.mySettings
        SettingsSection(title: "General") {
            SettingsRow(label: "Default home", detail: "The page Tangent opens to after you start it or sign in. With Tangent agent, new tabs start an agent chat too.") {
                Picker("", selection: binding(s.defaultHome ?? "", key: "default_home", empty: true)) {
                    Text("My issues (Tangent's default)").tag("")
                    ForEach(homeChoices, id: \.0) { Text($0.1).tag($0.0) }
                }
                .labelsHidden().fixedSize()
            }
            SettingsRow(label: "Show people by", detail: "How teammates are named across the app.") {
                Picker("", selection: binding(s.nameDisplay.rawValue, key: "name_display")) {
                    Text("Full name").tag(UserSettings.NameDisplay.fullName.rawValue)
                    Text("Handle").tag(UserSettings.NameDisplay.handle.rawValue)
                }
                .labelsHidden().fixedSize()
            }
            SettingsRow(label: "Week starts on", detail: "Used by calendars and date pickers.") {
                Picker("", selection: Binding(get: { s.weekStart ?? -1 }, set: { ws.updateSettings(["week_start": $0 < 0 ? .null : .from($0)]) })) {
                    Text("Follow this device").tag(-1)
                    ForEach(0..<7, id: \.self) { Text(Calendar(identifier: .gregorian).weekdaySymbols[$0]).tag($0) }
                }
                .labelsHidden().fixedSize()
            }
            WeekPreview()
            SettingsRow(label: "Turn smileys into emoji", detail: "Typing :) followed by a space writes 🙂. Never inside code.") {
                toggle("Turn smileys into emoji", s.emojiConvert, key: "emoji_convert")
            }
            SettingsRow(label: "Post comments with", detail: s.submitKey == .enter ? "Return posts; Shift-Return starts a new line." : "⌘-Return posts; Return starts a new line.", last: true) {
                Picker("", selection: binding(s.submitKey.rawValue, key: "submit_key")) {
                    Text("Return").tag(UserSettings.SubmitKey.enter.rawValue)
                    Text("⌘-Return").tag(UserSettings.SubmitKey.cmdEnter.rawValue)
                }
                .labelsHidden().fixedSize()
            }
        }
        SettingsSection(title: "Interface and theme") {
            SettingsRow(label: "Font size", detail: "Makes all interface text smaller or larger.") {
                Picker("", selection: binding(s.fontSize.rawValue, key: "font_size")) {
                    ForEach(UserSettings.FontSize.allCases, id: \.self) { Text($0.title).tag($0.rawValue) }
                }
                .labelsHidden().fixedSize()
            }
            #if os(macOS)
            SettingsRow(label: "Pointing-hand cursor", detail: "Show a hand over buttons, links and rows you can click.") {
                toggle("Pointing-hand cursor", s.pointerCursor, key: "pointer_cursor")
            }
            #endif
            SettingsRow(label: "Underline links", detail: "Always underline links in descriptions and comments.") {
                toggle("Underline links", s.underlineLinks, key: "underline_links")
            }
            ThemeRows(settings: s)
        }
        .id("interface")
        ThemeBuilderSection(settings: s).id("theme-builder")
        #if os(macOS)
        SettingsSection(title: "Desktop app") {
            DesktopAppSettingsRows()  // updates and opening links in the app (macOS/DesktopShell.swift)
            SettingsRow(label: "Check spelling", detail: "Underline misspelled words while you write.", last: true) {
                toggle("Check spelling", s.spellCheck, key: "spell_check")
            }
        }
        .id("desktop")
        #endif
        SettingsSection(title: "Assign to me", detail: "Save a step when you pick up work.") {
            SettingsRow(label: "New issues", detail: "Issues you create are assigned to you unless you choose someone else.") {
                toggle("New issues", s.assignOnCreate, key: "assign_on_create")
            }
            SettingsRow(label: "When I start an issue", detail: "Moving an unassigned issue into a started status assigns it to you.", last: true) {
                toggle("When I start an issue", s.assignOnStart, key: "assign_on_start")
            }
        }
        .id("assign")
        // REV-13: how I merge pull requests in the PR view; each repository's settings bound it.
        SettingsSection(title: "Pull request preferences", detail: "Methods a repository turns off on GitHub can't be used there.") {
            SettingsRow(label: "Merge method", detail: "Used when you merge from Tangent.", last: true) {
                Picker("", selection: binding(s.mergeMethod, key: "merge_method")) {
                    ForEach(MergeMethod.allCases, id: \.rawValue) { Text($0.title).tag($0.rawValue) }
                }
                .labelsHidden().fixedSize()
            }
        }
        .id("pull-requests")
    }

    /// Pages, then teams, projects and views I can open.
    private var homeChoices: [(String, String)] {
        let ws = app.workspace
        var c: [(String, String)] = [(AgentHome.value, "Tangent agent"), ("inbox", "Inbox"), ("mine", "My issues"), ("projects", "Projects"), ("views", "Views")]
        c += ws.sortedTeams.map { ("team:\($0.id)", "\($0.name) issues") }
        c += ws.sortedProjects.filter { $0.deletedAt == nil }.map { ("project:\($0.id)", "Project: \($0.name)") }
        c += ws.views.values.filter { $0.shared || $0.ownerId == ws.meId }.sorted { $0.name < $1.name }.map { ("view:\($0.id)", "View: \($0.name)") }
        return c
    }

    private func binding(_ value: String, key: String, empty: Bool = false) -> Binding<String> {
        Binding(get: { value }, set: { v in app.workspace.updateSettings([key: empty && v.isEmpty ? .null : .string(v)]) })
    }

    private func toggle(_ label: String, _ value: Bool, key: String) -> some View {
        Toggle(label, isOn: Binding(get: { value }, set: { app.workspace.updateSettings([key: .bool($0)]) }))
            .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
    }
}

/// The app's own date picker, showing this month with my week start: every date picker in
/// Tangent reads the same calendar (`AccountPreferencesModifier`).
private struct WeekPreview: View {
    @State private var day = Date()

    var body: some View {
        // A labelled row like the others, so the calendar doesn't float under "Week starts on"
        // beside an empty half of the card.
        SettingsRow(label: "Preview", detail: "This month as Tangent's calendars and date pickers lay it out.") {
            DatePicker("", selection: $day, displayedComponents: .date)
                .datePickerStyle(.graphical).labelsHidden().fixedSize()
        }
        .accessibilityIdentifier("week-preview")
    }
}

/// Theme: follow the system (with a light and a dark choice), a preset, or my own.
private struct ThemeRows: View {
    @Environment(AppModel.self) private var app
    let settings: UserSettings

    var body: some View {
        let ws = app.workspace
        SettingsRow(label: "Theme", detail: "Follow the system's light and dark mode, or keep one look.", last: settings.theme != "system") {
            Picker("", selection: Binding(get: { settings.theme }, set: { ws.updateSettings(["theme": .string($0)]) })) {
                Text("Follow the system").tag("system")
                ForEach(ThemePresets.all) { Text($0.title).tag($0.id) }
                if settings.customTheme != nil { Text("My theme").tag("custom") }
            }
            .labelsHidden().fixedSize()
        }
        if settings.theme == "system" {
            SettingsRow(label: "Light theme", detail: "When the system is in light mode.") {
                swatches(ThemePresets.light, selected: settings.lightTheme, key: "light_theme", custom: false)
            }
            SettingsRow(label: "Dark theme", detail: "When the system is in dark mode.", last: true) {
                swatches(ThemePresets.dark, selected: settings.darkTheme, key: "dark_theme", custom: true)
            }
        }
    }

    private func swatches(_ presets: [ThemePresets.Preset], selected: String, key: String, custom: Bool) -> some View {
        HStack(spacing: 8) {
            ForEach(presets) { p in
                ThemeSwatch(palette: p.palette, title: p.title, selected: selected == p.id) { app.workspace.updateSettings([key: .string(p.id)]) }
            }
            if let t = settings.customTheme.flatMap(CustomTheme.init(string:)), t.dark == custom {
                ThemeSwatch(palette: t.palette, title: "Mine", selected: selected == "custom") { app.workspace.updateSettings([key: "custom"]) }
            }
        }
    }
}

/// A small picture of a theme: its window, panel, text lines and accent.
struct ThemeSwatch: View {
    let palette: ThemePalette
    let title: String
    let selected: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            VStack(spacing: 4) {
                ZStack(alignment: .topLeading) {
                    RoundedRectangle(cornerRadius: 6).fill(c(.window))
                    RoundedRectangle(cornerRadius: 4).fill(c(.panel)).padding(.leading, 12).padding([.top, .bottom, .trailing], 4)
                    VStack(alignment: .leading, spacing: 3) {
                        Capsule().fill(c(.text)).frame(width: 18, height: 3)
                        Capsule().fill(c(.text3)).frame(width: 12, height: 3)
                        Capsule().fill(c(.accent)).frame(width: 9, height: 3)
                    }
                    .padding(.leading, 17).padding(.top, 9)
                }
                .frame(width: 44, height: 30)
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(selected ? Color.cAccent : Color.cBorder, lineWidth: selected ? 2 : 1))
                Text(title).font(.inter(10.5, selected ? .semibold : .regular)).foregroundStyle(selected ? Color.cText : Color.cText3)
            }
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(title) theme")
    }

    private func c(_ r: ThemeRole) -> Color { Color(PlatformColor(hex: palette[r])) }
}

/// Build my own theme from a base colour, an accent and a contrast, or paste one someone shared.
struct ThemeBuilderSection: View {
    @Environment(AppModel.self) private var app
    let settings: UserSettings
    @State private var draft = CustomTheme(dark: true, base: 0x14161C, accent: 0x7C86E3, contrast: 50)
    @State private var pasted = ""
    @State private var status: String?

    var body: some View {
        SettingsSection(title: "Your own theme", detail: "Pick two colours and a contrast. Share the theme string with others, or paste one to use it.") {
            SettingsRow(label: "Mode") {
                Picker("", selection: $draft.dark) { Text("Light").tag(false); Text("Dark").tag(true) }
                    .pickerStyle(.segmented).labelsHidden().frame(width: 160)
            }
            SettingsRow(label: "Base colour", detail: CustomTheme.hex(draft.base)) {
                ColorPicker("", selection: color(\.base), supportsOpacity: false).labelsHidden()
            }
            SettingsRow(label: "Accent colour", detail: CustomTheme.hex(draft.accent)) {
                ColorPicker("", selection: color(\.accent), supportsOpacity: false).labelsHidden()
            }
            SettingsRow(label: "Contrast", detail: "\(draft.contrast)") {
                Slider(value: Binding(get: { Double(draft.contrast) }, set: { draft.contrast = Int($0.rounded()) }), in: 0...100).frame(width: 180)
            }
            SettingsRow(label: "Preview") {
                ThemeSwatch(palette: draft.palette, title: "Mine", selected: settings.theme == "custom" && settings.customTheme == draft.string) {}
            }
            SettingsRow(label: "Theme string", detail: "Select it to share it.") {
                Text(draft.string).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).textSelection(.enabled)
                    .accessibilityIdentifier("theme-string")
            }
            SettingsRow(label: "Paste a theme", detail: status) {
                CommitField(placeholder: "tangent-theme:1:…", value: pasted, width: 220) { v in pasted = v; importTheme(v) }
            }
            HStack {
                Spacer()
                BarButton(title: "Use this theme", prominent: true) { use(draft) }
            }
            .padding(.horizontal, 14).padding(.vertical, 10)
        }
        .onAppear { if let t = settings.customTheme.flatMap(CustomTheme.init(string:)) { draft = t } }
    }

    func importTheme(_ s: String) {
        guard let t = CustomTheme(string: s) else { status = "That isn't a theme string. It starts with tangent-theme:1:"; return }
        draft = t
        use(t)
    }

    private func use(_ t: CustomTheme) {
        app.workspace.updateSettings(["custom_theme": .string(t.string), "theme": "custom"])
        status = "Using your theme."
    }

    private func color(_ key: WritableKeyPath<CustomTheme, UInt32>) -> Binding<Color> {
        Binding(get: { Color(PlatformColor(hex: draft[keyPath: key])) }, set: { c in
            #if os(macOS)
            guard let rgb = NSColor(c).usingColorSpace(.sRGB) else { return }
            let (r, g, b) = (rgb.redComponent, rgb.greenComponent, rgb.blueComponent)
            #else
            var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0, a: CGFloat = 0
            UIColor(c).getRed(&r, green: &g, blue: &b, alpha: &a)
            #endif
            let v = (UInt32((r * 255).rounded()) << 16) | (UInt32((g * 255).rounded()) << 8) | UInt32((b * 255).rounded())
            draft[keyPath: key] = v
        })
    }
}

// MARK: - Profile (PREF-14 … PREF-17)

/// Settings › Profile: my picture, name, handle, email and connected accounts.
struct AccountProfileSettings: View {
    @Environment(AppModel.self) private var app
    @State private var newEmail = ""
    @State private var code = ""
    @State private var changing = false
    @State private var handleStatus: String?

    var body: some View {
        let ws = app.workspace
        let me = ws.me
        let ui = AccountUI.shared
        Text("Profile").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 24)
        SettingsSection(title: "Profile picture", detail: "Without a picture, your initials show.") {
            HStack(spacing: 16) {
                Avatar(user: me, size: 56)
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 8) {
                        #if os(macOS)
                        BarButton(title: me?.avatarUrl == nil ? "Upload picture" : "Change picture") { chooseAvatar() }
                        #endif
                        if me?.avatarUrl != nil { BarButton(title: "Remove") { ws.updateProfile(["avatar_url": .null]) } }
                    }
                    Text(ui.avatarStatus ?? "PNG, JPEG or GIF.").font(.inter(12)).foregroundStyle(Color.cText3)
                }
                Spacer()
            }
            .padding(14)
        }
        SettingsSection(title: "About you", detail: "How teammates see you.") {
            SettingsRow(label: "Full name") {
                CommitField(placeholder: "Your name", value: me?.fullName ?? "") { ws.updateProfile(["name": .string($0)]) }
            }
            SettingsRow(label: "Handle", detail: handleStatus ?? "Unique in the workspace. Mentions and branch names can use it.", last: true) {
                CommitField(placeholder: "handle", value: me?.handle ?? "", transform: { $0.lowercased().replacingOccurrences(of: " ", with: "") }) { v in
                    if let problem = ws.handleProblem(v) { handleStatus = problem } else { handleStatus = nil; ws.updateProfile(["handle": .string(v)]) }
                }
            }
        }
        SettingsSection(title: "Email", detail: "You sign in with this address. Changing it needs a code from the current and from the new address.") {
            SettingsRow(label: ui.email?.email ?? me?.email ?? "No email address", detail: pendingText(ui.email?.pending), last: !changing && ui.email?.pending == nil) {
                if ui.email?.pending == nil {
                    BarButton(title: changing ? "Cancel" : "Change email") { changing.toggle() }
                } else {
                    BarButton(title: "Cancel change") { Task { await ui.cancelEmailChange(app) } }
                }
            }
            if ui.email?.pending == nil, changing {
                SettingsRow(label: "New email", last: true) {
                    HStack(spacing: 8) {
                        CommitField(placeholder: "you@example.com", value: newEmail, width: 200) { newEmail = $0 }
                        BarButton(title: "Send codes", prominent: true) { Task { await ui.startEmailChange(app, to: newEmail); changing = false } }
                    }
                }
            }
            if let p = ui.email?.pending {
                SettingsRow(label: "Confirmation code", detail: "Enter the codes sent to \(p.oldConfirmed ? "" : "your current address\(p.newConfirmed ? "" : " and ")")\(p.newConfirmed ? "" : p.newEmail), one at a time.", last: true) {
                    CommitField(placeholder: "6 digits", value: code, width: 120) { c in code = ""; Task { await ui.confirmEmailChange(app, code: c) } }
                }
            }
            if let s = ui.emailStatus {
                Text(s).font(.inter(12)).foregroundStyle(Color.cText3).padding(.horizontal, 14).padding(.vertical, 8).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        Group {
            if PersonalSettingsLayout.shows(.connectedAccounts, on: .account) { ConnectedAccountsSection().id("account-connected") }
        }
        .task { await ui.refresh(app) }
        LeaveWorkspaceSection().id("leave")  // PREF-18 (WorkspaceSwitcher.swift)
    }

    private func pendingText(_ p: AccountAPI.EmailState.Pending?) -> String? {
        guard let p else { return nil }
        let mark = { (ok: Bool) in ok ? "confirmed" : "waiting for its code" }
        return "Changing to \(p.newEmail). Current address \(mark(p.oldConfirmed)); new address \(mark(p.newConfirmed))."
    }

    #if os(macOS)
    private func chooseAvatar() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.png, .jpeg, .gif]
        panel.allowsMultipleSelection = false
        guard panel.runModal() == .OK, let url = panel.url, let data = try? Data(contentsOf: url) else { return }
        Task { await AccountUI.shared.uploadAvatar(app, data: data, filename: url.lastPathComponent) }
    }
    #endif
}

/// My accounts at other services, used to show what I do there as mine.
struct ConnectedAccountsSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ui = AccountUI.shared
        SettingsSection(title: "Connected accounts", detail: "Pull requests you open on GitHub show as yours once your GitHub account is connected.") {
            ForEach(ui.identities) { i in
                SettingsRow(label: i.provider == "github" ? "GitHub" : i.provider.capitalized, detail: "@\(i.login) · connected \(DateText.short(Dates.parse(i.createdAt) ?? Date()))",
                            last: i.id == ui.identities.last?.id && ui.identities.contains { $0.provider == "github" }) {
                    BarButton(title: "Disconnect") { Task { await ui.unlink(app, i.id) } }
                }
            }
            if !ui.identities.contains(where: { $0.provider == "github" }) {
                GitHubConnectButton()
            }
            if let s = ui.identitiesStatus {
                Text(s).font(.inter(12)).foregroundStyle(Color.cText3).padding(.horizontal, 14).padding(.vertical, 8).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }

}

/// Both settings pages use the same browser flow. The ticket is issued for this workspace only.
struct GitHubConnectButton: View {
    @Environment(AppModel.self) private var app
    @Environment(\.scenePhase) private var phase
    @State private var waiting = false
    @State private var pending = false
    @State private var problem: String?
    private var account: AccountUI { AccountUI.shared }

    var body: some View {
        let enabled = account.providers.first { $0.provider == "github" }?.available == true
        let admin = app.workspace.me?.isAdmin == true
        let detail = enabled ? "Link your account for pull requests and reviews." :
            (admin ? "Create a private GitHub App and authorize your account in the browser." : "A workspace admin needs to set up GitHub.")
        SettingsRow(label: "GitHub account", detail: problem ?? (waiting ? "Finish authorization in your browser." : detail), last: true) {
            BarButton(title: waiting ? "Start again" : "Connect GitHub", prominent: true) {
                Task { await connect() }
            }.disabled(pending || !(enabled || admin))
        }
        .task(id: app.accounts.activeId) { await refresh() }
        .onChange(of: phase) { if phase == .active { Task { await refresh() } } }
        .task(id: waiting) {
            guard waiting else { return }
            for _ in 0..<150 {
                do { try await Task.sleep(for: .seconds(4)) } catch { return }
                guard waiting else { return }
                await refresh()
            }
            waiting = false
        }
    }

    private func refresh() async {
        guard let c = app.sync.config, let list = try? await AccountAPI.identities(c),
              c == app.sync.config, !Task.isCancelled else { return }
        account.providers = list.providers ?? []
        account.identities = list.identities
        if list.identities.contains(where: { $0.provider == "github" }) {
            waiting = false
            account.identitiesStatus = nil
            await GitHubUI.shared.load(app)
        }
    }

    private func connect() async {
        guard let c = app.sync.config, !pending else { return }
        pending = true
        problem = nil
        defer { pending = false }
        do {
            let list = try await AccountAPI.identities(c)
            guard c == app.sync.config else { return }
            let setup = list.providers?.first { $0.provider == "github" }?.available == false
            let url = try await AccountAPI.connectGitHub(c, setup: setup)
            guard c == app.sync.config else { return }
            #if os(macOS)
            let opened = NSWorkspace.shared.open(url)
            #else
            let opened = await UIApplication.shared.open(url)
            #endif
            waiting = opened
            if !opened { problem = "Couldn’t open the browser." }
        } catch { problem = (error as? Membership.Failure)?.message ?? "Couldn’t connect to GitHub." }
    }
}
