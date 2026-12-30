import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
import UniformTypeIdentifiers
#endif

// MARK: - Preferences (PREF-01 … PREF-13)

/// My preferences (Settings › Preferences).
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
            SettingsRow(label: "Week starts on", detail: "Used by calendars and date pickers.", last: true) {
                Picker("", selection: Binding(get: { s.weekStart ?? -1 }, set: { ws.updateSettings(["week_start": $0 < 0 ? .null : .from($0)]) })) {
                    Text("Follow this device").tag(-1)
                    ForEach(0..<7, id: \.self) { Text(Calendar(identifier: .gregorian).weekdaySymbols[$0]).tag($0) }
                }
                .labelsHidden().fixedSize()
            }
        }
        SettingsSection(title: "Appearance") {
            SettingsRow(label: "Font size", detail: "Makes all interface text smaller or larger.") {
                Picker("", selection: binding(s.fontSize.rawValue, key: "font_size")) {
                    ForEach(UserSettings.FontSize.allCases, id: \.self) { Text($0.title).tag($0.rawValue) }
                }
                .labelsHidden().fixedSize()
            }
            ThemeRows(settings: s)
        }
        .id("interface")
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
        LeaveWorkspaceSection().id("leave")  // PREF-18 (WorkspaceSwitcher.swift)
            .task { await ui.refresh(app) }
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
