import SwiftUI
import TangentKit

/// Pages of the Settings destination.
enum SettingsPage: Hashable {
    case teams
    /// The update feed's switch and default summary schedule (PulseViews.swift).
    case pulse
    case team(String)
    case members
    case integrations
    case preferences
    case account
    case auditLog
    case labels
    case api
    case templates
    case emoji
    case ai
    case usage
    /// Settings › Agent and Agent personalization (AgentChat.swift).
    case agent
    case agentPersonal
    case imports
    /// Name, logo, URL, fiscal year, joining, announcements, deletion (WorkspaceSettingsViews.swift).
    case workspace
    /// Where notifications alert me: desktop, mobile, email, Slack (NotificationSettings.swift).
    case notifications
    /// The workspace's automations switch and limits (AutomationSettings.swift).
    case automations
    /// Installed agents, their teams and agent guidance (AgentAppsSettings.swift).
    case agents
    /// Project statuses and project labels (ProjectTaxonomyViews.swift).
    case projects
    /// Release pipelines, their stages, Recently deleted pipelines and the pipeline limit (ReleaseViews.swift).
    case releases
    /// My passkeys, sessions and logging out everywhere (AccountSecurity.swift).
    case security
    /// The workspace's security for admins: IP restrictions (AccountSecurity.swift).
    case workspaceSecurity
    /// Settings › Identity (admins): SAML, domains, login methods, SCIM, MCP sign-in (IdentitySettings.swift).
    case identity
    /// The Asks switch and level, who manages it, and intake channels (AsksSettings.swift).
    case asks
    /// My Code & reviews preferences: coding tools, attachment format, starting work, where
    /// pull requests open (CodeReviewsSettings.swift).
    case codeReviews
    /// Settings › MCP connectors (admins): the switch, allowlist and connector directory (AgentConnectorsViews.swift).
    case mcpConnectors
}

/// How a settings page opens another one: the macOS window switches destination; iOS pushes a screen.
private struct OpenSettingsKey: EnvironmentKey { static let defaultValue: (@MainActor (SettingsPage) -> Void)? = nil }
extension EnvironmentValues {
    var openSettings: (@MainActor (SettingsPage) -> Void)? {
        get { self[OpenSettingsKey.self] }
        set { self[OpenSettingsKey.self] = newValue }
    }
}

// MARK: Shared pieces

/// A settings section: a title, an optional line of explanation, then its rows.
struct SettingsSection<Content: View>: View {
    let title: String
    var detail: String? = nil
    @ViewBuilder var content: Content
    /// A disabled section (`.disabled`) is the one disabled style, not an opacity: its title in
    /// ink 2, its rows' labels in ink 3 (`SettingsRow`) and its controls in their own disabled look.
    @Environment(\.isEnabled) private var enabled

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(title).font(.inter(15, .semibold)).foregroundStyle(enabled ? Color.cText : Color.cText2)
            if let detail {
                Text(detail).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, 4)
                    .fixedSize(horizontal: false, vertical: true)
            }
            // Leading: a block narrower than the card (Workspace › Joining's invite link before a
            // link exists) sat centred in it, its text indented away from the rows above.
            VStack(alignment: .leading, spacing: 0) { content }
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
                .padding(.top, 12)
        }
        .padding(.bottom, 32)
    }
}

/// Settings row metrics, so every row of every settings card spaces the same way.
enum SettingsMetrics {
    /// The least height of a row: a label alone (one line). 48 pt, the taste canvas's settings
    /// card row (`min-height: 48px`, `SharedLook.settingsRowMinHeight`); every settings card's
    /// single-line rows use it, cycle, release and review settings included.
    static let rowMinHeight = CGFloat(SharedLook.settingsRowMinHeight)
    /// Space above and below a row's text, however many lines its detail wraps to. Rows whose
    /// detail wraps used to keep only 4 pt and touched the row above and below them.
    static let rowVerticalPadding: CGFloat = 10
    static let rowHorizontalPadding: CGFloat = 14

    /// A row divider one device pixel thick: `Tokens.hairline` (0.5 pt) rounds away to nothing on
    /// a 1x display, which left the rows of a settings card without dividers there.
    static func divider(scale: CGFloat) -> CGFloat { CGFloat(SharedLook.hairline(scale: Double(scale))) }
}

/// One labelled row inside a section.
struct SettingsRow<Control: View>: View {
    let label: String
    var detail: String? = nil
    var last = false
    @ViewBuilder var control: Control
    /// Disabled, or with its switch disabled, the label steps down to ink 2 and its detail
    /// stays ink 3 (`SharedLook.disabledRowLabel`), so the two still read apart; never an
    /// opacity. Round 3 put both in ink 3.
    @Environment(\.isEnabled) private var enabled
    /// A switch in the row whose own label is hidden took the row's text as its accessibility
    /// label and hint (`RowText`): the text then stays out of VoiceOver's way, so the row is
    /// one element that is read once (round 6).
    @State private var textTaken = false
    /// The row's switch is disabled on its own (`RowSwitchDisabled`): the label steps down to
    /// ink 2 as a disabled row's does (round 7; Notifications › Mobile's rule).
    @State private var switchDisabled = false

    var body: some View {
        HStack(alignment: .center, spacing: 16) {
            VStack(alignment: .leading, spacing: 2) {
                Text(label).font(.inter(13, .medium)).foregroundStyle(enabled && !switchDisabled ? Color.cText : Color.cText2)
                if let detail { Text(detail).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true) }
            }
            .accessibilityHidden(textTaken)
            Spacer(minLength: 12)
            control
                .environment(\.rowText, RowText(label: label, detail: detail))
                .onPreferenceChange(RowTextTaken.self) { textTaken = $0 }
                .onPreferenceChange(RowSwitchDisabled.self) { switchDisabled = $0 }
        }
        .padding(.horizontal, SettingsMetrics.rowHorizontalPadding)
        .padding(.vertical, SettingsMetrics.rowVerticalPadding)
        .frame(minHeight: SettingsMetrics.rowMinHeight)
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }
}

/// The text of the settings row a control sits in (`SettingsRow`), or of a row built by hand
/// (`.rowText(_:detail:)`). A switch whose own label is hidden reads it as its label.
struct RowText: Equatable {
    let label: String
    var detail: String? = nil
}

extension EnvironmentValues {
    @Entry var rowText: RowText? = nil
}

/// Raised by a switch that took its row's text as its accessibility label, so the row hides
/// that text from VoiceOver and the label isn't read twice.
struct RowTextTaken: PreferenceKey {
    static let defaultValue = false
    static func reduce(value: inout Bool, nextValue: () -> Bool) { value = value || nextValue() }
}

extension View {
    /// For a row built by hand (not a `SettingsRow`): its switch, whose label is hidden, reads
    /// `label` and `detail` to VoiceOver. Hide the row's own text with
    /// `.accessibilityHidden(true)` beside it so it is read once.
    func rowText(_ label: String, detail: String? = nil) -> some View {
        environment(\.rowText, RowText(label: label, detail: detail))
    }
}

/// Every switch in the app (`.toggleStyle(.tangentSwitch)`). On the Mac it is drawn, in every
/// state (round 7): the system switch's frame, knob and track (`SwitchMetrics`,
/// `SharedLook.switch…`), the system accent for "on" in an active window and grey in an
/// inactive one, the system's keyboard focus ring, and the disabled look of rounds 4 to 6. The
/// system switch (NSSwitch) answered VoiceOver as a second, unlabelled element, and as the only
/// one, unlabelled, when the toggle's label was visible (round 6). It takes no pointer hover,
/// as the system switch takes none (it has no tracking areas: `r7 tracking`). iOS keeps the
/// system switch.
///
/// To VoiceOver every switch is one element: a switch whose label is its own label, or, when
/// that is hidden, its row's text (`RowText`) as label and hint; its value on or off; disabled
/// when it is. It presses through accessibility, a click or a drag of the knob, and Space when
/// it has keyboard focus (Tab reaches it with keyboard navigation on, in reading order).
/// Disabled, it tells its row (`RowSwitchDisabled`), whose label then steps down to ink 2.
struct TangentSwitchStyle: ToggleStyle {
    func makeBody(configuration: Configuration) -> some View {
        TangentSwitch(configuration: configuration)
    }
}

extension ToggleStyle where Self == TangentSwitchStyle {
    static var tangentSwitch: TangentSwitchStyle { TangentSwitchStyle() }
}

/// Raised by a switch that is disabled, so its row's label steps down to ink 2 as a disabled
/// row's does (round 7: rows that disable only their switch kept the label in ink 1).
struct RowSwitchDisabled: PreferenceKey {
    static let defaultValue = false
    static func reduce(value: inout Bool, nextValue: () -> Bool) { value = value || nextValue() }
}

private struct TangentSwitch: View {
    let configuration: ToggleStyleConfiguration
    @Environment(\.isEnabled) private var enabled
    @Environment(\.labelsVisibility) private var labels
    @Environment(\.rowText) private var row
    #if os(macOS)
    @Environment(\.controlSize) private var controlSize
    @FocusState private var focused: Bool
    #endif

    /// The row's text, when this switch's own label is hidden and it sits in a row.
    private var taken: RowText? { labels == .hidden ? row : nil }

    var body: some View {
        face
            .accessibilityRepresentation {
                Group {
                    if let taken, let detail = taken.detail {
                        Toggle(taken.label, isOn: configuration.$isOn).accessibilityHint(detail)
                    } else if let taken {
                        Toggle(taken.label, isOn: configuration.$isOn)
                    } else {
                        Toggle(configuration)
                    }
                }
                .toggleStyle(.switch)
                .labelsHidden()
            }
            .preference(key: RowTextTaken.self, value: taken != nil)
            .preference(key: RowSwitchDisabled.self, value: !enabled)
    }

    @ViewBuilder private var face: some View {
        #if os(macOS)
        let size = SwitchMetrics.Size(controlSize)
        HStack(spacing: 8) {
            // A visible label keeps the ink its caller gives it (the composer's "Create more" is
            // ink 2); disabled, it steps down to ink 2.
            if labels != .hidden {
                if enabled { configuration.label } else { configuration.label.foregroundStyle(Color.cText2) }
            }
            SwitchFace(on: configuration.isOn, size: size, enabled: enabled, focused: focused)
                .contentShape(Capsule())
                .gesture(DragGesture(minimumDistance: 0).onEnded { v in
                    guard enabled else { return }
                    set(SwitchMetrics.dragEnd(size, on: configuration.isOn, translation: Double(v.translation.width)))
                })
                // Tab reaches the switch when keyboard navigation is on (System Settings ›
                // Keyboard), as it reaches the system's, and only then; Space flips it.
                .focusable(enabled && KeyboardNavigation.shared.on)
                .focused($focused)
                .focusEffectDisabled()
                .onKeyPress(.space) {
                    guard enabled else { return .ignored }
                    set(!configuration.isOn)
                    return .handled
                }
                #if DEBUG
                .onChange(of: focused) { _, f in
                    let name = taken?.label ?? "switch"
                    if f { SwitchDebug.shared.focused = name + (configuration.isOn ? " on" : " off") }
                    else if SwitchDebug.shared.focused?.hasPrefix(name + " o") == true { SwitchDebug.shared.focused = nil }
                }
                .onChange(of: configuration.isOn) { _, on in
                    if focused { SwitchDebug.shared.focused = (taken?.label ?? "switch") + (on ? " on" : " off") }
                }
                .onChange(of: SwitchDebug.shared.focusRequest) { _, r in
                    if let r, r == taken?.label { focused = true; SwitchDebug.shared.focusRequest = nil }
                }
                #endif
        }
        #else
        Toggle(configuration).toggleStyle(.switch)
        #endif
    }

    private func set(_ on: Bool) {
        guard on != configuration.isOn else { return }
        withAnimation(.easeInOut(duration: 0.18)) { configuration.isOn = on }
    }
}

#if os(macOS)
extension SwitchMetrics.Size {
    init(_ size: ControlSize) {
        switch size {
        case .mini: self = .mini
        case .small: self = .small
        case .large, .extraLarge: self = .large
        default: self = .regular
        }
    }
}

/// Whether keyboard navigation is on (System Settings › Keyboard › Keyboard navigation), so
/// Tab reaches switches as it reaches the system's. Read again whenever the app comes forward:
/// the setting is changed in System Settings, outside the app.
@MainActor @Observable
final class KeyboardNavigation {
    static let shared = KeyboardNavigation()
    private(set) var on = NSApp?.isFullKeyboardAccessEnabled ?? false
    private var token: NSObjectProtocol?
    private init() {
        token = NotificationCenter.default.addObserver(forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main) { _ in
            MainActor.assumeIsolated { KeyboardNavigation.shared.refresh() }
        }
    }
    func refresh() { on = NSApp?.isFullKeyboardAccessEnabled ?? false }
}

#if DEBUG
/// The automation's view of the drawn switches (`r7`): which one has keyboard focus, and
/// whether they draw the active window's look while the app isn't active (`r7 force-active`).
@MainActor @Observable
final class SwitchDebug {
    static let shared = SwitchDebug()
    var focused: String?
    var forceActive = false
    /// A switch, by its row's label, to take keyboard focus (`r7 focus`), as Tab would give it.
    var focusRequest: String?
}
#endif

/// The switch as the system draws it (`SwitchMetrics`, `SharedLook.switch…`): a capsule track,
/// grey when off, the accent when on (grey in a window that isn't active), and a capsule knob,
/// white in light and light grey in dark, with a 1 pt ring of shade and a soft shadow below.
/// Disabled, it keeps rounds 4 to 6's flat look: a flat track (the band grey edged in light,
/// ink at 11 % in dark; the accent faded when on, ink 3 in an inactive window) and a knob with
/// no shadow, grey in dark (`SharedLook.disabledSwitchKnob`), so it can't pass for an enabled one.
struct SwitchFace: View {
    let on: Bool
    let size: SwitchMetrics.Size
    var enabled = true
    var focused = false
    @Environment(\.colorScheme) private var scheme
    @Environment(\.appearsActive) private var appearsActive

    private var active: Bool {
        #if DEBUG
        if SwitchDebug.shared.forceActive { return true }
        #endif
        return appearsActive
    }

    var body: some View {
        let t = SwitchMetrics.track(size), k = SwitchMetrics.knob(size)
        let inset = SwitchMetrics.knobInset(size), ring = SwitchMetrics.knobRing
        let x = SwitchMetrics.knobX(size, on: on)
        ZStack(alignment: .topLeading) {
            Capsule().fill(track)
                .overlay(Capsule().strokeBorder(Color.cBorder.opacity(!enabled && scheme == .light && !on ? 1 : 0), lineWidth: 1))
            if enabled {
                // The ring and the shadow below the knob, then the knob.
                Capsule().fill(Color.black.opacity(scheme == .dark ? SharedLook.switchKnobRing.dark : SharedLook.switchKnobRing.light))
                    .frame(width: k.width + 2 * ring, height: k.height + 2 * ring)
                    .offset(x: x - ring, y: inset - ring)
                Capsule().fill(Color.black.opacity(scheme == .dark ? SharedLook.switchKnobShadow.dark : SharedLook.switchKnobShadow.light))
                    .frame(width: k.width, height: k.height)
                    .offset(x: x, y: inset + 2)
                Capsule().fill(knob)
                    .frame(width: k.width, height: k.height)
                    .offset(x: x, y: inset)
            } else {
                // Rounds 4 to 6: the light knob keeps an edge in place of the ring; the dark
                // knob is dim, with neither.
                if scheme == .light {
                    Capsule().fill(Color.cBorderStrong)
                        .frame(width: k.width + 2 * ring, height: k.height + 2 * ring)
                        .offset(x: x - ring, y: inset - ring)
                }
                Capsule().fill(scheme == .dark ? Color.cText3.opacity(SharedLook.disabledSwitchKnob.dark) : Color.cPanelRaised)
                    .frame(width: k.width, height: k.height)
                    .offset(x: x, y: inset)
            }
        }
        .frame(width: t.width, height: t.height, alignment: .topLeading)
        .overlay {
            // The system's keyboard focus ring, just outside the track, in a key window.
            if focused && enabled && active {
                Capsule().strokeBorder(Color(nsColor: .keyboardFocusIndicatorColor), lineWidth: SharedLook.switchFocusRing)
                    .padding(-SharedLook.switchFocusRing)
                    .allowsHitTesting(false)
            }
        }
    }

    private var ink: Color { scheme == .dark ? .white : .black }

    private var track: Color {
        if enabled {
            guard on else { return ink.opacity(SharedLook.switchOffTrack) }
            return active ? Color(nsColor: .controlAccentColor) : ink.opacity(SharedLook.switchOnTrackInactive)
        }
        // Off in dark: the enabled off track's #303031 on the card; the band grey all but
        // vanished there (round 6).
        guard on else { return scheme == .dark ? Color.cText.opacity(SharedLook.disabledSwitchOffTrackDark) : Color.cGroupHeader }
        return active ? Color(nsColor: .controlAccentColor).opacity(SharedLook.disabledSwitchOnTrack)
            : Color.cText3.opacity(SharedLook.disabledSwitchOnTrackInactive)
    }

    private var knob: Color {
        guard scheme == .dark else { return .white }
        let v = Double(on ? SharedLook.switchKnobDark.on : SharedLook.switchKnobDark.off) / 255
        return Color(.sRGB, red: v, green: v, blue: v)
    }
}
#endif

/// The line under a settings row, inset like the row's text.
struct SettingsDivider: View {
    @Environment(\.displayScale) private var displayScale
    var body: some View {
        Rectangle().fill(Color.cSeparator).frame(height: SettingsMetrics.divider(scale: displayScale))
            .padding(.leading, SettingsMetrics.rowHorizontalPadding)
    }
}

/// A text field that keeps its own draft and commits on Return or when it loses focus.
struct CommitField: View {
    let placeholder: String
    let value: String
    var width: CGFloat = 220
    /// Saving an empty field clears the value (otherwise empty puts the old value back).
    var allowEmpty = false
    var transform: (String) -> String = { $0 }
    let commit: (String) -> Void
    @State private var draft = ""
    @FocusState private var focused: Bool

    var body: some View {
        // The placeholder in the faint ink: with the field's own ink it read as a value already set.
        TextField("", text: $draft, prompt: Text(placeholder).foregroundStyle(Color.cText3))
            .textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText)
            .padding(.horizontal, 9).frame(width: width, height: 28)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(focused ? Color.cAccent : Color.cBorder, lineWidth: 1))
            .focused($focused)
            .onAppear { draft = value }
            .onChange(of: value) { _, v in if !focused { draft = v } }
            .onChange(of: draft) { _, v in let t = transform(v); if t != v { draft = t } }
            .onChange(of: focused) { _, f in if !f { save() } }
            .onSubmit(save)
    }

    private func save() {
        let t = draft.trimmingCharacters(in: .whitespaces)
        if t != value, !t.isEmpty || allowEmpty { commit(t) } else { draft = value }
    }
}

/// A coloured square with the team's initial (the sidebar's team icon, without macOS-only parts).
struct TeamBadge: View {
    let team: Team
    var size: CGFloat = 18
    var body: some View {
        RoundedRectangle(cornerRadius: size * 0.28).fill(Color(hexString: team.color))
            .overlay(Text(String(team.name.prefix(1))).font(.inter(size * 0.55, .semibold)).foregroundStyle(.white))
            .frame(width: size, height: size)
    }
}

enum TeamKey {
    /// Uppercase letters and digits, starting with a letter, at most 7 long.
    static func clean(_ s: String) -> String {
        String(s.uppercased().filter { $0.isASCII && ($0.isLetter || $0.isNumber) }.prefix(7))
    }

    static func isValid(_ s: String) -> Bool { !s.isEmpty && s.first?.isLetter == true && clean(s) == s }

    /// A key suggested from a team name: initials, or the first letters of a single word.
    static func suggest(_ name: String) -> String {
        let words = name.split(whereSeparator: { !$0.isLetter && !$0.isNumber })
        let raw = words.count > 1 ? words.compactMap(\.first).map(String.init).joined() : String(words.first?.prefix(3) ?? "")
        return clean(raw)
    }
}

// MARK: Page

struct SettingsPageView: View {
    @Environment(AppModel.self) private var app
    let page: SettingsPage
    /// iOS: no section list; each page is its own screen.
    var compact = false

    var body: some View {
        if compact {
            ScrollViewReader { proxy in
                ScrollView { content.padding(.horizontal, 16).padding(.vertical, 20) }
                    .onChange(of: app.settingsScrollTarget, initial: true) { _, t in
                        guard let t else { return }
                        withAnimation(nil) { proxy.scrollTo(t, anchor: .top) }
                        app.settingsScrollTarget = nil
                    }
            }
        } else {
            regular.environment(\.openSettings) { app.go(.settings($0)) }
        }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: 0) {
            switch SettingsPage.shown(page, me: app.workspace.me) {  // guests: Account pages only (MemberAdmin.swift)
            case .teams: TeamsSettings()
            case .team(let id): TeamSettings(teamId: id)
            case .members: MembersSettings()
            case .integrations: IntegrationsSettings()
            case .preferences: PreferencesSettings()
            case .account: AccountProfileSettings()  // AccountSettings.swift
            case .auditLog: AuditLogSettings()
            case .labels: LabelsSettings()
            case .api: APISettings()
            case .templates: TemplatesSettings()
            case .emoji: EmojiSettings()
            case .ai: AISettingsPage()  // AISettings.swift
            case .usage: UsageSettingsPage()  // UsageSettings.swift
            case .agent: AgentSettingsPage()  // AgentChat.swift
            case .agentPersonal: AgentPersonalizationPage()
            case .imports: ImportSettings()  // ImportViews.swift
            case .workspace: WorkspaceSettings()
            case .notifications: NotificationSettings()  // NotificationSettings.swift
            case .automations: AutomationSettingsPage()  // AutomationSettings.swift
            case .agents: InstalledAgentsSettingsPage()  // AgentAppsSettings.swift
            case .projects: ProjectSettingsPage()  // ProjectTaxonomyViews.swift
            case .releases: ReleaseSettingsPage()  // ReleaseViews.swift
            case .security: AccountSecuritySettings()  // AccountSecurity.swift
            case .workspaceSecurity: WorkspaceSecuritySettings()
            case .identity: IdentitySettingsPage()  // IdentitySettings.swift
            case .asks: AsksSettingsPage()  // AsksSettings.swift
            case .pulse: PulseSettingsPage()  // PulseViews.swift
            case .codeReviews: CodeReviewsSettingsPage()  // CodeReviewsSettings.swift
            case .mcpConnectors: MCPConnectorsAdminPage()  // AgentConnectorsViews.swift
            }
        }
    }

    /// The page alone: on the Mac the settings section list takes the app sidebar's place
    /// (`SettingsSectionList`, shown by macOS/Chrome.swift's `AppSidebar`), as in the reference.
    private var regular: some View {
        ScrollViewReader { proxy in
            ScrollView {
                content
                .frame(maxWidth: 680, alignment: .leading)
                .padding(.horizontal, 40).padding(.vertical, 32)
                .frame(maxWidth: .infinity)
            }
            // Each page opens at its top; one scroll view for every page kept
            // the previous page's offset, so a short page could open scrolled past its title.
            .id(page)
            .onChange(of: app.settingsScrollTarget, initial: true) { _, t in
                guard let t else { return }
                withAnimation(nil) { proxy.scrollTo(t, anchor: .top) }
                app.settingsScrollTarget = nil
            }
        }
    }
}

/// The Settings section list: Workspace, Account and Your teams. On the Mac it replaces the app
/// sidebar while Settings is open (round 2); `back` leads out of Settings to the app.
struct SettingsSectionList: View {
    @Environment(AppModel.self) private var app
    let page: SettingsPage
    var back: (() -> Void)? = nil
    @State private var scroll = ScrollPosition(idType: String.self)
    /// The list's visible part, in the list's own coordinates, and how far it is scrolled.
    @State private var visible = CGRect.zero
    @State private var frames = SettingsListFrames()
    /// The last entry's bottom, for the hairline at the bottom edge.
    @State private var lastBottom: CGFloat = 0

    var body: some View {
        let ws = app.workspace
        // The section list scrolls: taller than the window, it would push the whole window's
        // content (tab strip and sidebar) up and clip it. The open section is scrolled into view
        // (Security & access and the teams sit below a 970 pt window's fold), and the list ends
        // with room below its last entry, so nothing stays cut at the bottom (round 3).
        VStack(alignment: .leading, spacing: 0) {
        // The way out stays put above the list, however far the list is scrolled.
        if let back {
            SettingsNavRow(selected: false, action: back, content: HStack(spacing: 8) {
                Glyph(name: "chevron-left", size: 14)
                Text("Back to workspace").font(.inter(13, .medium))
            })
            .help("Leave Settings and go back to where you were")
            .pointTarget("settings|back")
            // The list's top edge (and its hairline once scrolled) sits on the page bar's
            // hairline, y 86 (round 7: it was 2 pt lower); the list's own top room keeps its
            // entries where they were.
            .padding(.horizontal, 13).padding(.top, 10).padding(.bottom, Self.backBottom)
        }
        ScrollView(.vertical) {
            VStack(alignment: .leading, spacing: 1) {
                if MemberRules.seesWorkspaceWide(ws.me) {  // guests: Account only (MEM-13)
                header("Workspace")
                if ws.me?.isAdmin == true || ws.info?.deletionDueAt != nil { navItem("General", glyph: "settings", page: .workspace) }
                navItem("Members", glyph: "ribbon.people", page: .members)
                navItem("Teams", glyph: "users", page: .teams)
                // Workspace-wide security (IP restrictions), for admins; my own sessions and
                // passkeys are under Account.
                if ws.me?.isAdmin == true { navItem("Security", glyph: "shield", page: .workspaceSecurity); navItem("Identity", glyph: "building-2", page: .identity) }
                navItem("Labels", glyph: "tag", page: .labels)
                navItem("Projects", glyph: "box", page: .projects)
                if MemberRules.seesWorkspaceWide(ws.me) { navItem("Releases", glyph: "git-branch", page: .releases) }
                navItem("Templates", glyph: "copy", page: .templates)
                if MemberRules.seesWorkspaceWide(ws.me) { navItem("Asks", glyph: "message-square", page: .asks) }
                if ws.me?.isAdmin == true { navItem("Update feed", glyph: "activity", page: .pulse) }
                navItem("Emoji", glyph: "star", page: .emoji)
                if MemberRules.seesWorkspaceWide(ws.me) { navItem("Integrations", glyph: "link", page: .integrations) }
                if MemberRules.seesWorkspaceWide(ws.me) { navItem("API", glyph: "box", page: .api) }
                if ws.me?.isGuest == false { navItem("AI", glyph: "hexagon", page: .ai) }
                if MemberRules.holdsBilling(ws.me) { navItem("Usage", glyph: "chart-no-axes-column", page: .usage) }  // billing: owners (MEM-07)
                navItem("Agent", glyph: "message-square", page: .agent); navItem("Agent personalization", glyph: "sliders-horizontal", page: .agentPersonal)
                if ws.me?.isAdmin == true { navItem("MCP connectors", glyph: "link", page: .mcpConnectors) }
                if MemberRules.seesWorkspaceWide(ws.me) { navItem("Agents", glyph: "ribbon.agents", page: .agents) }
                if MemberRules.seesWorkspaceWide(ws.me) { navItem("Automations", glyph: "zap", page: .automations) }
                if ws.me?.isAdmin == true { navItem("Import / Export", glyph: "download", page: .imports) }
                if ws.me?.isOwner == true { navItem("Audit log", glyph: "list", page: .auditLog) }
                }
                // My own settings: the Account group.
                header("Account", top: 14)
                navItem("Preferences", glyph: "sliders-horizontal", page: .preferences)
                navItem("Profile", glyph: "user-round", page: .account)
                navItem("Notifications", glyph: "bell", page: .notifications)
                navItem("Code & reviews", glyph: "git-branch", page: .codeReviews)
                navItem("Security & access", glyph: "shield", page: .security)
                if MemberRules.seesWorkspaceWide(ws.me) { header("Your teams", top: 14) }
                // Retired teams stay (their settings offer Restore); teams in Recently deleted are restored from Teams, not configured.
                ForEach(MemberRules.seesWorkspaceWide(ws.me) ? ws.allTeamsSorted.filter { $0.deletedAt == nil } : []) { t in
                    navRow(selected: page == .team(t.id), action: { app.go(.settings(.team(t.id))) }) {
                        TeamBadge(team: t, size: 16)
                        Text(t.name).font(.inter(13, .medium))
                    }
                    .id(Self.rowId(.team(t.id)))
                    .modifier(SettingsListFrame(id: Self.rowId(.team(t.id)), frames: frames))
                }
            }
            .padding(.horizontal, 13).padding(.top, back == nil ? 10 : 6 + (4 - Self.backBottom)).padding(.bottom, Self.room)
            .coordinateSpace(.named(Self.space))
        }
        .scrollIndicators(.never)
        .scrollPosition($scroll)
        // The list scrolls freely and stops where the scroll stops, as any Mac list does; an
        // entry part way under the pin or the bottom edge is normal. Round 5 snapped every
        // scroll to an entry's top, which sprang a slow scroll of under half an entry back.
        .onScrollGeometryChange(for: CGRect.self) { $0.visibleRect } action: { _, r in
            visible = r
            frames.visible = r
            if abs(frames.bottom - lastBottom) > 0.5 { lastBottom = frames.bottom }
        }
        #if DEBUG
        .onScrollGeometryChange(for: CGFloat.self) { $0.contentSize.height } action: { _, h in
            frames.contentHeight = h
            frames.scrollTo = { y in withAnimation(nil) { scroll.scrollTo(y: y) } }
        }
        #endif
        // Under the pinned back link the list is cut cleanly, with a hairline while it is
        // scrolled, as page bars do (round 3 faded it, which left a sliver and a seam). The
        // bottom edge does the same while an entry continues below it (round 6).
        .overlay(alignment: .top) {
            if back != nil, edges.top {
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).allowsHitTesting(false)
            }
        }
        .overlay(alignment: .bottom) {
            if back != nil, edges.bottom {
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).allowsHitTesting(false)
            }
        }
        .clipped()
        .frame(maxHeight: .infinity, alignment: .top)
        .onChange(of: page, initial: true) { _, p in
            // After layout, so a list just shown (Settings opened on a lower page) can scroll.
            DispatchQueue.main.async { reveal(p) }
        }
        }
    }

    /// The room kept between the open entry and the list's top or bottom edge.
    static let room: CGFloat = 24
    /// Below "Back to workspace", above the list's top edge: 2 pt, so that edge lines up with
    /// the page bar's hairline (`SharedLook.settingsListTopGap`).
    static let backBottom = CGFloat(SharedLook.settingsListTopGap)
    static let space = "settings-section-list"

    /// Which edges draw a hairline: the top once scrolled, the bottom while an entry
    /// continues below.
    private var edges: (top: Bool, bottom: Bool) {
        SettingsListScroll.edges(visibleTop: Double(visible.minY), visibleHeight: Double(visible.height), lastBottom: Double(lastBottom))
    }

    /// Scrolls the open entry into view with `room` above or below it. An entry the list
    /// already shows whole stays put, so picking one never moves the list (round 5 nudged it
    /// 6 pt for Notifications, onto the Workspace heading, and left it there).
    private func reveal(_ p: SettingsPage) {
        let id = Self.rowId(p)
        frames.selected = id
        lastBottom = frames.bottom
        guard let row = frames.rows[id], visible.height > 0 else { return }
        guard let y = SettingsListScroll.offset(row: Double(row.minY), height: Double(row.height), visibleTop: Double(visible.minY),
                                                visibleHeight: Double(visible.height), room: Double(Self.room)) else { return }
        withAnimation(nil) { scroll.scrollTo(y: CGFloat(y)) }
    }

    static func rowId(_ page: SettingsPage) -> String { "settings-nav-\(page)" }

    private func header(_ title: String, top: CGFloat = 0) -> some View {
        Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText3).padding(.horizontal, 7).frame(height: 26)
            .padding(.top, top)
            .modifier(SettingsListFrame(id: "settings-header-\(title)", frames: frames))
    }

    private func navItem(_ title: String, glyph: String, page target: SettingsPage) -> some View {
        navRow(selected: page == target, action: { app.go(.settings(target)) }) {
            Glyph(name: glyph, size: 14)
            Text(title).font(.inter(13, .medium))
        }
        .id(Self.rowId(target))
        .modifier(SettingsListFrame(id: Self.rowId(target), frames: frames))
    }

    private func navRow<C: View>(selected: Bool, action: @escaping () -> Void, @ViewBuilder content: () -> C) -> some View {
        SettingsNavRow(selected: selected, action: action, content: content())
    }
}

/// Where each entry of the section list sits, in the list's coordinates (read, never drawn).
final class SettingsListFrames {
    var rows: [String: CGRect] = [:]
    var visible = CGRect.zero
    var selected: String?
    /// The last entry's bottom.
    var bottom: CGFloat { rows.values.map(\.maxY).max() ?? 0 }
    #if DEBUG
    /// The list's content height, and a way to scroll it, for the automation's `r5 settings-list`.
    var contentHeight: CGFloat = 0
    var scrollTo: ((CGFloat) -> Void)?
    /// The last list on screen, for the automation's `r4 settings-list`.
    nonisolated(unsafe) static weak var latest: SettingsListFrames?
    init() { Self.latest = self }
    #endif
}

private struct SettingsListFrame: ViewModifier {
    let id: String
    let frames: SettingsListFrames
    func body(content: Content) -> some View {
        content.onGeometryChange(for: CGRect.self) { $0.frame(in: .named(SettingsSectionList.space)) } action: { frames.rows[id] = $0 }
    }
}

/// One entry of the Settings section list: selected, hovered (the main sidebar's hover tint,
/// macOS/Chrome.swift, shown at once and faded out over 150 ms as in the reference) or at rest.
struct SettingsNavRow<C: View>: View {
    let selected: Bool
    let action: () -> Void
    let content: C
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) { content }
                .foregroundStyle(selected ? Color.cText : Color.cText2)
                .padding(.horizontal, 7).frame(maxWidth: .infinity, minHeight: 28, alignment: .leading)
                .background(selected ? Color.cSidebarSelected : hover ? Color.cSidebarSelected.opacity(0.55) : Color.clear, in: RoundedRectangle(cornerRadius: 6))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { h in withAnimation(h ? nil : .easeOut(duration: 0.15)) { hover = h } }
    }
}

// MARK: Teams

struct TeamsSettings: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openSettings) private var openSettings
    @State private var creating = false

    var body: some View {
        let ws = app.workspace
        HStack {
            Text("Teams").font(.inter(22, .semibold)).foregroundStyle(Color.cText)
            Spacer()
            if MemberRules.exportsWorkspace(ws.me) { BarButton(title: "Export CSV", glyph: "download") { Task { await ExportUI.shared.exportTable(.teams, app) } } }
            if MemberRules.may("create_teams", me: ws.me, permissions: app.memberAdmin.permissions) {
                BarButton(title: "New team", glyph: "plus") { creating = true }
            }
        }
        .padding(.bottom, 24)
        .task { await app.memberAdmin.refresh(app) }
        // Whether New team asks where the team lives (NewTeamWhere.swift).
        .task(id: app.sync.config?.url) { await LaunchUI.shared.refresh(server: app.sync.config?.url) }
        TeamDirectory(open: open)
        .sheet(isPresented: $creating) { NewTeamFlow(done: { creating = false }, open: open) }
        .onChange(of: app.settingsCommand) { _, c in if c == .newTeam { creating = true; app.settingsCommand = nil } }
        .onAppear { if app.settingsCommand == .newTeam { creating = true; app.settingsCommand = nil } }
    }

    private func open(_ p: SettingsPage) { if let openSettings { openSettings(p) } else { app.go(.settings(p)) } }
}

struct NewTeamSheet: View {
    @Environment(AppModel.self) private var app
    let done: () -> Void
    let open: (SettingsPage) -> Void
    @State private var name = ""
    @State private var key = ""
    @State private var keyEdited = false
    @State private var copyFrom: String?
    /// Sub-teams (SubTeamViews.swift): the parent picked here, and whether to use its workflow.
    @State private var parent: String?
    @State private var inheritWorkflow = true

    var body: some View {
        let ws = app.workspace
        let taken = ws.team(forKey: key) != nil
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("New team").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                Spacer()
                Button(action: done) { Image(systemName: "xmark").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText3) }
                    .buttonStyle(.plain).keyboardShortcut(.cancelAction)
            }
            TextField("Team name", text: $name)
                .textFieldStyle(.plain).font(.inter(19, .semibold)).foregroundStyle(Color.cText)
                .padding(.top, 16)
                .onChange(of: name) { _, n in if !keyEdited { key = TeamKey.suggest(n) } }
                .onSubmit(create)
            HStack(spacing: 8) {
                Text("Key").font(.inter(12.5)).foregroundStyle(Color.cText3)
                TextField("KEY", text: $key)
                    .textFieldStyle(.plain).font(.inter(13, .medium)).frame(width: 80)
                    .onChange(of: key) { old, k in
                        let c = TeamKey.clean(k)
                        if c != k { key = c } else if old != k { keyEdited = true }
                    }
                Text(taken ? "Already used by another team" : "Issues will be \(key.isEmpty ? "KEY" : key)-1, \(key.isEmpty ? "KEY" : key)-2…")
                    .font(.inter(12)).foregroundStyle(taken ? Color.red : Color.cText3)
            }
            .padding(.top, 12)
            HStack(spacing: 8) {
                Text("Copy settings from").font(.inter(12.5)).foregroundStyle(Color.cText3)
                let chosen = copyFrom.flatMap { ws.teams[$0]?.name } ?? "Default workflow"
                if parent != nil && inheritWorkflow {
                    // Inheriting the parent's workflow: the chip in the one disabled style (ink 3,
                    // no menu), not the menu at 40 % opacity.
                    Chip { Text(chosen).foregroundStyle(Color.cText3) }.help("A sub-team that inherits its parent's workflow copies nothing")
                } else {
                    Menu {
                        Button("Don't copy (default workflow)") { copyFrom = nil }
                        Divider()
                        ForEach(ws.sortedTeams) { t in Button(t.name) { copyFrom = t.id } }
                    } label: {
                        Chip { Text(chosen) }
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                }
            }
            .padding(.top, 12)
            HStack(spacing: 8) {
                Text("Parent team").font(.inter(12.5)).foregroundStyle(Color.cText3)
                Menu {
                    Button("None (top-level team)") { parent = nil }
                    Divider()
                    ForEach(SubTeams.parentCandidates(ws, for: nil).filter { TeamRules.manages(ws, team: $0.id) }) { t in
                        Button(ws.teamPath(t.id)) { parent = t.id; copyFrom = nil }
                    }
                } label: {
                    Chip {
                        if let p = parent.flatMap({ ws.teams[$0] }) { TeamBadge(team: p, size: 14) }
                        Text(parent.flatMap { ws.teams[$0]?.name } ?? "None")
                    }
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                if parent != nil {
                    Toggle("Use its workflow", isOn: $inheritWorkflow).subTeamCheckbox().font(.inter(12.5))
                }
            }
            .padding(.top, 12)
            if let p = parent.flatMap({ ws.teams[$0] }) {
                Text("A sub-team of \(p.name): its members join \(p.name), it follows \(p.name)'s cycle schedule and uses its labels and templates\(p.isPrivate ? ", and it is private like \(p.name)" : "").")
                    .font(.inter(12)).foregroundStyle(Color.cText3).padding(.top, 6).fixedSize(horizontal: false, vertical: true)
            }
            if let src = copyFrom.flatMap({ ws.teams[$0] }) {
                Text("Copies \(src.name)'s statuses, cycle settings, time zone and pull-request rules. Not its issues.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).padding(.top, 6)
            }
            HStack {
                Spacer()
                BarButton(title: "Create team", prominent: true, action: create)
                    .disabled(!canCreate(taken: taken))
            }
            .padding(.top, 20)
        }
        .padding(20).frame(width: 520)
        .background(Color.cPanelRaised)
    }

    private func canCreate(taken: Bool) -> Bool {
        !name.trimmingCharacters(in: .whitespaces).isEmpty && TeamKey.isValid(key) && !taken
    }

    private func create() {
        guard canCreate(taken: app.workspace.team(forKey: key) != nil) else { return }
        let n = name.trimmingCharacters(in: .whitespaces)
        let id: String
        if let parent {
            id = app.workspace.createSubTeam(key: key, name: n, parent: parent, inheritWorkflow: inheritWorkflow, color: app.workspace.teams[parent]?.color ?? "#6E79D6")
        } else {
            id = copyFrom.map { app.workspace.createTeam(key: key, name: n, copying: $0) } ?? app.workspace.createTeam(key: key, name: n)
        }
        done()
        open(.team(id))
    }
}

// MARK: One team

struct TeamSettings: View {
    @Environment(AppModel.self) private var app
    let teamId: String
    @State private var deleting: WorkflowState?
    /// The status being dragged by its grip and how far (WorkflowDragHandle.swift, PROP-02).
    @State private var drag: (id: String, dy: CGFloat)?

    var body: some View {
        let ws = app.workspace
        if let team = ws.teams[teamId] {
            HStack(spacing: 10) {
                TeamBadge(team: team, size: 26)
                Text(team.name).font(.inter(22, .semibold)).foregroundStyle(Color.cText)
            }
            .padding(.bottom, 24)
            TeamStatusBanner(team: team)
            let locked = !TeamRules.mayConfigure(ws, team: team)
            general(team).disabled(locked)
            TeamAccessSection(team: team)
            SubTeamSection(team: team).id("hierarchy")  // SubTeamViews.swift (TEAM-18 to 23)
            TeamMembersSection(team: team).id("members")
            TeamPolicySection(team: team)
            TeamLabelsSection(teamId: teamId).id("labels")  // LabelViews.swift (PROP-08)
            Group {
                // A sub-team using its parent's workflow edits statuses there (SubTeamViews.swift).
                workflow(team).disabled(team.parentTeamId != nil && team.inheritWorkflow).id("workflow")
                TeamProjectSettingsSection(teamId: teamId)  // ProjectTaxonomyViews.swift
                EstimateSettingsSection(teamId: teamId).disabled(team.parentTeamId != nil && team.inheritEstimates).id("estimates")
                SubIssueSyncSection(teamId: teamId).id("sub-issues")
                TriageSettingsSection(teamId: teamId).id("triage")
                TriageSuggestionsTeamSection(teamId: teamId).id("triage-suggestions")  // TriageSuggestionViews.swift (AI-45, 46, 48)
                ThreadSummariesTeamSection(teamId: teamId).id("thread-summaries")  // ISS-30 (AIAgentsViews.swift)
                if ws.triageEnabled(teamId) {
                    TriageDutySection(teamId: teamId).id("triage-duty")
                    TriageRulesSection(teamId: teamId).id("triage-rules")  // RulesViews.swift
                }
                SLASettingsSection(teamId: teamId).id("slas")
                CycleSettingsSection(teamId: teamId)  // timing follows the parent's schedule (CycleViews.swift)
                IssueAutomationSection(teamId: teamId).id("auto-close")
                TeamIntakeEmailSection(teamId: teamId).id("intake-email")  // NotificationSettings.swift
                RecurringIssuesSection(teamId: teamId).id("recurring")
                pullRequests(team)
                ReleaseAutomationSection(teamId: teamId).id("release-automation")  // ReleaseAutomationViews.swift (RLS-10)
                PRBranchRulesSection(teamId: teamId)  // per-target-branch overrides (CodeHostViews.swift)
                SlackTeamSection(teamId: teamId)  // SlackViews.swift
            }
            .disabled(locked)
            AgentTeamSkillsSection(teamId: teamId).id("agent-skills")  // AgentChatTabs.swift
            AgentConnectorsSection(teamId: teamId).id("agent-connectors")  // AgentConnectorsViews.swift (AI-56)
            TeamLifecycleSection(team: team)
        }
    }

    // General: name, key, time zone, history.
    @ViewBuilder private func general(_ team: Team) -> some View {
        let ws = app.workspace
        SettingsSection(title: "General") {
            SettingsRow(label: "Name") {
                CommitField(placeholder: "Team name", value: team.name) { ws.updateTeam(teamId, ["name": .string($0)]) }
            }
            SettingsRow(label: "Identifier", detail: "Used in issue IDs such as \(team.key)-12. Old IDs keep working after a change\(team.previousKeys.isEmpty ? "" : " (\(team.previousKeys.joined(separator: ", ")))").") {
                CommitField(placeholder: "KEY", value: team.key, width: 110, transform: TeamKey.clean) { k in
                    guard TeamKey.isValid(k), ws.team(forKey: k).map({ $0.id == teamId }) ?? true else { return }
                    ws.updateTeam(teamId, ["key": .string(k)])
                }
            }
            SettingsRow(label: "Time zone", detail: "Shown with the team's dates.") {
                Picker("", selection: Binding(get: { team.timezone }, set: { ws.updateTeam(teamId, ["timezone": .string($0)]) })) {
                    ForEach(TimeZone.knownTimeZoneIdentifiers.sorted(), id: \.self) { Text($0.replacingOccurrences(of: "_", with: " ")).tag($0) }
                    if !TimeZone.knownTimeZoneIdentifiers.contains(team.timezone) { Text(team.timezone).tag(team.timezone) }
                }
                .labelsHidden().frame(width: 220)
            }
            SettingsRow(label: "Verbose issue history", detail: "Also record title, description, estimate and label changes in each issue's history, not only status, assignee, priority and project.", last: ws.me?.isAdmin != true) {
                Toggle("Verbose issue history", isOn: Binding(get: { team.verboseHistory }, set: { ws.updateTeam(teamId, ["verbose_history": .bool($0)]) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            // SEC-14: the directory group that links to this team when pushed (admins),
            // in the team's General settings. The rest of SCIM is on Settings › Identity.
            if ws.me?.isAdmin == true { TeamScimMappingRow(team: team).id("team-scim-mapping") }
        }
    }

    // Workflow: the team's statuses, by category.
    @ViewBuilder private func workflow(_ team: Team) -> some View {
        let ws = app.workspace
        let states = ws.workflowStates(teamId)
        SettingsSection(title: "Workflow", detail: "Statuses issues move through, grouped by category. Lists and boards follow this order; drag a status to reorder it.") {
            DefaultStatusRow(teamId: teamId)
            let types = StateType.allCases.filter { t in t != .triage || states.contains { $0.type == .triage } }
            ForEach(Array(types.enumerated()), id: \.element) { ti, type in
                let inType = states.filter { $0.type == type }
                HStack {
                    Text(type.categoryTitle).font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                    Spacer()
                    Button { ws.createState(team: teamId, name: "New status", type: type) } label: {
                        Image(systemName: "plus").font(.system(size: 11, weight: .medium)).foregroundStyle(Color.cText3)
                            .frame(width: 22, height: 22).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help("Add a \(type.categoryTitle.lowercased()) status")
                }
                .padding(.horizontal, 14).frame(height: 30)
                .background(Color.cGroupHeader)
                ForEach(Array(inType.enumerated()), id: \.element.id) { i, st in
                    stateRow(st, first: i == 0, lastInType: i == inType.count - 1, last: ti == types.count - 1 && i == inType.count - 1)
                        .offset(y: dragOffset(i, inType)).zIndex(drag?.id == st.id ? 1 : 0)
                }
            }
        }
        .confirmationDialog(deleting.map { "Delete “\($0.name)”?" } ?? "", isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }), presenting: deleting) { st in
            let others = ws.workflowStates(teamId).filter { $0.id != st.id }
            ForEach(others) { o in
                Button("Move issues to \(o.name) and delete") { ws.deleteState(st.id, moveTo: o.id); deleting = nil }
            }
        } message: { st in
            Text("\(ws.issueCount(state: st.id)) issues use this status. Choose where they go.")
        }
    }

    private func stateRow(_ st: WorkflowState, first: Bool, lastInType: Bool, last: Bool) -> some View {
        let ws = app.workspace
        let count = ws.issueCount(state: st.id)
        return HStack(spacing: 10) {
            Menu {
                ForEach(Self.palette, id: \.self) { hex in
                    Button { ws.updateState(st.id, color: hex) } label: { Label(hex, systemImage: hex == st.color ? "checkmark.circle.fill" : "circle.fill") }
                }
            } label: { StatusIcon(state: st, size: 14) }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().help("Colour")
            if st.locked {
                LockedStateName(state: st)
            } else {
                CommitField(placeholder: "Status name", value: st.name, width: 200) { ws.updateState(st.id, name: $0) }
            }
            StateDescriptionField(state: st).frame(maxWidth: .infinity)
            Text(count == 1 ? "1 issue" : "\(count) issues").font(.inter(12)).foregroundStyle(Color.cText3).fixedSize()
            iconButton("chevron-up", help: "Move up", disabled: first) { ws.moveState(st.id, by: -1) }
            iconButton("chevron-down", help: "Move down", disabled: lastInType) { ws.moveState(st.id, by: 1) }
            iconButton("trash-2", help: st.locked ? "The Duplicate status is reserved" : ws.canDeleteState(st.id) ? "Delete status" : "Each category keeps at least one status", disabled: !ws.canDeleteState(st.id)) {
                if count == 0, let other = ws.workflowStates(teamId).first(where: { $0.id != st.id }) { ws.deleteState(st.id, moveTo: other.id) } else { deleting = st }
            }
        }
        // The grip sits inside the card, in a 28 pt leading gutter (it used to straddle the
        // card's edge); the status rows read as nested under their category band.
        .padding(.leading, Self.gripGutter).padding(.trailing, 14).frame(minHeight: SettingsMetrics.rowMinHeight)
        .background { if drag?.id == st.id { Rectangle().fill(Color.cPanelRaised).shadow(color: .black.opacity(0.12), radius: 6, y: 2) } }
        .overlay(alignment: .leading) {
            // Grip: drag the row up or down its category; it lands on the row it covers.
            WorkflowDragHandle(stateId: st.id) { dy in
                drag = (st.id, dy)
            } onEnd: { dy in
                let same = ws.workflowStates(teamId).filter { $0.type == st.type }
                if let from = same.firstIndex(where: { $0.id == st.id }) {
                    // Rows are the settings row height (48 pt since round 2), not 44.
                    let to = WorkflowDrag.targetIndex(from: from, translation: dy, rowHeight: SettingsMetrics.rowMinHeight, count: same.count)
                    if to != from { ws.dropState(st.id, onto: same[to].id) }
                }
                drag = nil
            }
            .padding(.leading, 7)
        }
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }

    /// The status rows' leading gutter that holds the grip.
    static let gripGutter: CGFloat = 28

    /// Where a status row sits while another row of its category is dragged.
    private func dragOffset(_ i: Int, _ inType: [WorkflowState]) -> CGFloat {
        guard let drag, let from = inType.firstIndex(where: { $0.id == drag.id }) else { return 0 }
        return WorkflowDrag.offset(of: i, dragging: from, translation: drag.dy, rowHeight: SettingsMetrics.rowMinHeight, count: inType.count)
    }

    /// A Lucide glyph (round 4: these were SF Symbols, the last in a settings card).
    private func iconButton(_ glyph: String, help: String, disabled: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Glyph(name: glyph, size: 13)
                .frame(width: 24, height: 24)
        }
        .buttonStyle(GlyphButtonStyle()).disabled(disabled).help(help)
    }

    static let palette = ["#8A8F98", "#C9CBD1", "#F0BF00", "#E2793B", "#FC7840", "#4CB782", "#2F9E6E", "#6E79D6", "#8E6CEF", "#D6577B", "#E5484D"]

    // Pull requests: what each PR stage does to linked issues.
    @ViewBuilder private func pullRequests(_ team: Team) -> some View {
        let ws = app.workspace
        let states = ws.workflowStates(teamId)
        let firstDone = states.first { $0.type == .completed }
        SettingsSection(title: "Pull request automation", detail: "When a linked pull request reaches a stage, move its issues to a status. An issue with several pull requests moves with the least advanced one. Merged only moves issues the PR closes (\"Fixes \(team.key)-12\"); \"Part of\" and \"Relates to\" links never complete an issue, and finished issues never move back. Ready to merge needs a review-requested rule and passing checks.") {
            let stages = Team.prStages
            ForEach(Array(stages.enumerated()), id: \.element) { i, stage in
                let rule = team.githubPRStates[stage]
                let current: String = {
                    switch rule {
                    case .none: stage == "merged" ? "Default · \(firstDone?.name ?? "first completed")" : "No action"
                    case .some(.none): "No action"
                    case .some(.some(let id)): ws.states[id]?.name ?? "Missing status"
                    }
                }()
                SettingsRow(label: Self.stageTitle(stage), last: i == stages.count - 1) {
                    Menu {
                        if stage == "merged" { Button("Default (\(firstDone?.name ?? "first completed"))") { ws.setPRRule(team: teamId, stage: stage, stateId: nil, useDefault: true) } }
                        Button("No action") { ws.setPRRule(team: teamId, stage: stage, stateId: nil) }
                        Divider()
                        ForEach(states) { st in Button(st.name) { ws.setPRRule(team: teamId, stage: stage, stateId: st.id) } }
                    } label: {
                        Chip {
                            if case .some(.some(let id)) = rule, let st = ws.states[id] { StatusIcon(state: st, size: 12) }
                            Text(current)
                        }
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                }
            }
        }
    }

    static func stageTitle(_ stage: String) -> String {
        switch stage {
        case "draft": "Draft opened"
        case "open": "Opened"
        case "review_requested": "Review requested"
        case "ready_to_merge": "Approved, ready to merge"
        default: "Merged"
        }
    }
}

// MARK: Preferences

/// Settings that belong to this device, not the workspace.
struct PreferencesSettings: View {
    @Environment(\.openSettings) private var openSettings
    #if os(macOS)
    @State private var badge = DockBadge.enabled
    #endif

    var body: some View {
        Text("Preferences").font(.inter(22, .semibold)).foregroundStyle(Color.cText).padding(.bottom, 24)
        AccountPreferencesSections()  // mine, on every device (AccountSettings.swift)
        // My GitHub account lives under Account › Connected accounts only (PersonalSettingsLayout).
        if PersonalSettingsLayout.shows(.connectedAccounts, on: .preferences) { ConnectedAccountsSection() }
        SettingsSection(title: "Notifications", detail: "Stored on this device only.") {
            #if os(macOS)
            SettingsRow(label: "Desktop notifications", detail: "Which notifications alert you on the desktop, phone, email and Slack is set under Settings › Notifications.") {
                Button("Open") { openSettings?(.notifications) }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            }
            SettingsRow(label: "Unread badge on the Dock icon", detail: "Show how many inbox items are unread on Tangent's icon. Inbox display options choose whether it counts all of them or only priority ones.", last: true) {
                Toggle("Unread badge on the Dock icon", isOn: $badge).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                    .onChange(of: badge) { _, v in DockBadge.enabled = v }
            }
            #else
            SettingsRow(label: "Push notifications", detail: "Choose what alerts this phone, and when, under Settings › Notifications.", last: true) {
                Button("Open") { openSettings?(.notifications) }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            }
            #endif
        }
        WorkspaceHomeSection()  // default home and welcome message (KeyboardNav.swift)
    }
}

// MARK: Integrations

struct IntegrationsSettings: View {
    @Environment(AppModel.self) private var app
    @State private var tokens: [InboundToken] = []
    @State private var loadError: String?
    @State private var newTeam: String?
    @State private var newLabel = ""
    @State private var created: InboundToken?
    @State private var newPriority: Priority?
    @State private var newLabels: [String] = []

    var body: some View {
        let ws = app.workspace
        let server = app.sync.serverURL?.absoluteString.trimmingCharacters(in: CharacterSet(charactersIn: "/")) ?? "https://your-server"
        IntegrationDirectorySection()

        // GitHub: apps per host, organizations, code access, linkbacks, autolinks (GitHubAppViews.swift)
        GitHubAppSection(server: server)
        GitLabSettingsSection()  // GitLab merge requests (CodeHostConnectionViews.swift, GIT-39..43)
        OriginSettingsSection()  // Origin pull requests (CodeHostConnectionViews.swift, GIT-44)
        CodeHostSettingsSection()  // linking options for every code host (CodeHostViews.swift)
        FigmaSettingsSection()  // the Figma account previews use (FigmaSettingsViews.swift, INT-70)
        DoopSettingsSection()  // Doop servers and the Doop agent (DoopSettingsViews.swift, DIR-375)
        SlackSettingsSection().id("integrations-slack")  // SlackViews.swift
        TeamsSettingsSection().id("integrations-teams")  // Microsoft Teams (ChatConnectorViews.swift, INT-23..27)
        DiscordSettingsSection().id("integrations-discord")  // Discord (ChatConnectorViews.swift, INT-73..76)
        if ws.me?.isGuest == false { TMetricSettings() }
        ClockifySettingsSection()  // hours from Clockify on issues (ClockifyViews.swift, DIR-109)
        GongSettingsSection()  // customer calls to triage issues (GongViews.swift, INT-81/82)
        GoogleSheetsSettingsSection()  // hourly spreadsheet export (DataExportViews.swift, INT-67..69)
        AirbyteSettingsSection()  // the Airbyte source's key (DataExportViews.swift, INT-80)
        SupportSettingsSections()  // Zendesk, Intercom and Front (SupportViews.swift, INT-46..INT-59)
        MonitoringSettingsSections()  // Sentry and monitoring connectors (MonitoringViews.swift, INT-41..45)
        JiraSettingsSection().id("integrations-jira")  // Jira sync (JiraViews.swift, INT-28..INT-40)

        // Inbound
        SettingsSection(title: "Inbound", detail: "A private address that turns a JSON POST, a form or survey webhook (Tally, Jotform, Fillout, Formspree, Formcrafts, Survicate), a feedback board webhook (Canny, Featurebase), a meeting note-taker's webhook (Fireflies, Read AI, Circleback) or an email into an issue. Presets make a per-template address. Anyone with the address can file issues in its team.") {
            ForEach(tokens) { t in
                SettingsRow(label: t.label ?? "Inbound", detail: inboundDetail(t)) {
                    HStack(spacing: 10) {
                        if let email = t.emailDisplay { copyable(email, width: 250) }
                        Button("Revoke", role: .destructive) { revoke(t) }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.red)
                    }
                }
            }
            if let created, let url = created.url {
                SettingsRow(label: "New address for \(created.label ?? "inbound")", detail: "Shown once. Copy it now; revoke it if it leaks.") { copyable(url) }
            }
            SettingsRow(label: "New address", last: true) {
                HStack(spacing: 6) {
                    TextField("Label, e.g. Sentry", text: $newLabel).textFieldStyle(.plain).font(.inter(13))
                        .padding(.horizontal, 9).frame(width: 140, height: 28)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                    Menu {
                        ForEach(ws.sortedTeams) { t in Button(t.name) { newTeam = t.id; newLabels = [] } }
                    } label: { Chip { Text(newTeam.flatMap { ws.teams[$0]?.key } ?? "Team") } }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                    Menu {
                        Section("Priority") {
                            ForEach(Priority.menuOrder, id: \.rawValue) { p in
                                Button { newPriority = p == .none ? nil : p } label: { Text(p.title) + Text(newPriority == p ? "  ✓" : "") }
                            }
                        }
                        Section("Labels") {
                            ForEach(presetLabels(ws), id: \.self) { name in
                                Button { toggleLabel(name) } label: { Text(name) + Text(newLabels.contains(name) ? "  ✓" : "") }
                            }
                        }
                    } label: { Chip { Text(newPresets.isEmpty ? "Presets" : newPresets.summary).lineLimit(1) } }
                        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                        .help("Issues through this address get these")
                    BarButton(title: "Create", prominent: true) { create() }
                        .fixedSize()
                        .disabled(newTeam == nil)
                }
            }
        }
        .id("integrations-inbound")
        if let loadError { Text(loadError).font(.inter(12)).foregroundStyle(Color.cText3).padding(.top, -20).padding(.bottom, 24) }

        // MCP
        SettingsSection(title: "MCP server", detail: "Agents such as Claude Code or Codex can read and change issues through Tangent's MCP endpoint, as you. Use a personal token, never a shared one.") {
            SettingsRow(label: "Endpoint") { copyable("\(server)/mcp") }
            SettingsRow(label: "Claude Code", last: false) {
                copyable("claude mcp add --transport http tangent \(server)/mcp --header \"Authorization: Bearer <your token>\"", width: 330)
            }
            SettingsRow(label: "Codex", detail: "See docs/integrations/mcp.md for the config file form.", last: true) {
                copyable("codex mcp add tangent --url \(server)/mcp --bearer-token-env-var TANGENT_TOKEN", width: 330)
            }
        }
        .id("integrations-mcp")
        .task { await load() }
    }

    private func copyable(_ text: String, width: CGFloat = 300) -> some View {
        HStack(spacing: 6) {
            Text(text).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2).lineLimit(1).truncationMode(.middle)
                .textSelection(.enabled)
            Button { app.copy(text) } label: { Glyph(name: "copy", size: 13).foregroundStyle(Color.cText3) }.buttonStyle(.plain).help("Copy")
        }
        .padding(.horizontal, 9).frame(width: width, height: 28, alignment: .leading)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private var newPresets: InboundPresets {
        InboundPresets(labels: newLabels.isEmpty ? nil : newLabels, priority: newPriority)
    }

    private func presetLabels(_ ws: Workspace) -> [String] {
        ws.labels.values.filter { $0.teamId == nil || $0.teamId == newTeam }.map(\.name).sorted()
    }

    private func toggleLabel(_ name: String) {
        if let i = newLabels.firstIndex(of: name) { newLabels.remove(at: i) } else { newLabels.append(name) }
    }

    private func inboundDetail(_ t: InboundToken) -> String {
        var parts = [t.teamKey ?? app.workspace.teams[t.teamId]?.key ?? ""]
        if let p = t.template, !p.isEmpty { parts.append(p.summary) }
        parts.append(t.lastUsedAt.map { "last used \(DateText.relative(ISO8601DateFormatter.flexible($0) ?? Date()))" } ?? "never used")
        return parts.joined(separator: " · ")
    }

    private func load() async {
        do { tokens = try await app.sync.inboundTokens(); loadError = nil }
        catch { loadError = "Couldn't load inbound addresses: \(error.localizedDescription)" }
    }

    private func create() {
        guard let team = newTeam else { return }
        let label = newLabel.trimmingCharacters(in: .whitespaces)
        Task {
            do {
                created = try await app.sync.createInboundToken(team: team, label: label.isEmpty ? "Inbound" : label, presets: newPresets)
                newLabel = ""; newLabels = []; newPriority = nil
                await load()
            } catch { loadError = "Couldn't create the address: \(error.localizedDescription)" }
        }
    }

    private func revoke(_ t: InboundToken) {
        Task {
            do { try await app.sync.revokeInboundToken(t.id); if created?.id == t.id { created = nil }; await load() }
            catch { loadError = "Couldn't revoke: \(error.localizedDescription)" }
        }
    }
}

extension ISO8601DateFormatter {
    /// Parses server timestamps with or without fractional seconds.
    static func flexible(_ s: String) -> Date? {
        let f = ISO8601DateFormatter()
        f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let d = f.date(from: s) { return d }
        f.formatOptions = [.withInternetDateTime]
        return f.date(from: s)
    }
}
