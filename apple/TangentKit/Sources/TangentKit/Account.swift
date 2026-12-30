import Foundation

// MARK: - Settings

/// My preferences (`user_settings`, server/src/account.rs). One private row per person; only its
/// owner receives it. A person without a row has the defaults.
public struct UserSettings: Record {
    public static let entity = "user_settings"

    public enum NameDisplay: String, CaseIterable, Sendable { case fullName = "full_name", handle }
    public enum SubmitKey: String, CaseIterable, Sendable { case enter, cmdEnter = "cmd_enter" }
    public enum FontSize: String, CaseIterable, Sendable {
        case smaller, small, `default`, large, larger
        /// How much bigger or smaller every piece of interface text gets.
        public var scale: Double {
            switch self {
            case .smaller: 0.88
            case .small: 0.94
            case .default: 1
            case .large: 1.07
            case .larger: 1.14
            }
        }
        public var title: String { rawValue.prefix(1).uppercased() + rawValue.dropFirst() }
    }

    public let id: String
    public var userId: String
    /// `inbox`, `mine`, `projects`, `views`, `team:<id>`, `project:<id>` or `view:<id>`.
    public var defaultHome: String?
    public var nameDisplay: NameDisplay
    /// 0 Sunday … 6 Saturday; nil follows the device's calendar.
    public var weekStart: Int?
    public var emojiConvert: Bool
    public var submitKey: SubmitKey
    public var fontSize: FontSize
    public var pointerCursor: Bool
    public var underlineLinks: Bool
    /// `system`, `custom` or a preset id (`ThemePresets`).
    public var theme: String
    public var lightTheme: String
    public var darkTheme: String
    public var customTheme: String?
    public var spellCheck: Bool
    public var assignOnCreate: Bool
    public var assignOnStart: Bool
    /// How I merge pull requests (REV-13): `squash` (the default), `merge`, `rebase` or `ask`.
    public var mergeMethod: String
    /// Code & reviews (DevPrefs.swift): how pull request attachments are labelled (GIT-21).
    public var gitAttachmentFormat: GitAttachmentFormat
    /// Copying an issue's branch name moves it to started (GIT-30).
    public var startOnBranchCopy: Bool
    /// Opening an issue in a coding tool, or copying it as a prompt, moves it to started (REV-30).
    public var startOnOpenInTool: Bool
    /// Where a pull request opens (REV-31).
    public var prOpenIn: PROpenIn
    /// My custom tool links (REV-28).
    public var codingTools: [CodingToolLink]
    /// Built-in coding tools I switched on, my standing prompt template and the terminal the
    /// terminal tools open in (ISS-39, `AIAgents.swift`).
    public var codingBuiltin: [String]
    public var codingPrompt: String?
    public var codingTerminal: String
    /// Code theme (REV-25, REV-26; `CodeSyntax.swift`): syntax themes for light and dark mode,
    /// text size, line spacing, the theme's own background, diagonal-line markers.
    public var codeLightTheme: String
    public var codeDarkTheme: String
    public var codeFontSize: String
    public var codeLineSpacing: String
    public var codeThemeBackground: Bool
    public var codeDiagonalLines: Bool
    /// How I read diffs: `unified` or `split` (REV-17), structural highlighting (REV-19).
    public var diffLayout: DiffLayout
    public var diffStructural: Bool

    public init?(row: Row) {
        guard let id = row["id"]?.string, let userId = row["user_id"]?.string else { return nil }
        self.id = id
        self.userId = userId
        defaultHome = row["default_home"]?.string
        nameDisplay = row["name_display"]?.string.flatMap(NameDisplay.init(rawValue:)) ?? .fullName
        weekStart = row["week_start"]?.int
        emojiConvert = row["emoji_convert"]?.bool ?? true
        submitKey = row["submit_key"]?.string.flatMap(SubmitKey.init(rawValue:)) ?? .cmdEnter
        fontSize = row["font_size"]?.string.flatMap(FontSize.init(rawValue:)) ?? .default
        pointerCursor = row["pointer_cursor"]?.bool ?? false
        underlineLinks = row["underline_links"]?.bool ?? false
        theme = row["theme"]?.string ?? "system"
        lightTheme = row["light_theme"]?.string ?? "light"
        darkTheme = row["dark_theme"]?.string ?? "dark"
        customTheme = row["custom_theme"]?.string
        spellCheck = row["spell_check"]?.bool ?? true
        assignOnCreate = row["assign_on_create"]?.bool ?? false
        assignOnStart = row["assign_on_start"]?.bool ?? false
        mergeMethod = row["merge_method"]?.string.flatMap { MergeMethod(rawValue: $0)?.rawValue } ?? MergeMethod.squash.rawValue
        gitAttachmentFormat = row["git_attachment_format"]?.string.flatMap(GitAttachmentFormat.init(rawValue:)) ?? .titleRepo
        startOnBranchCopy = row["start_on_branch_copy"]?.bool ?? true
        startOnOpenInTool = row["start_on_open_in_tool"]?.bool ?? true
        prOpenIn = row["pr_open_in"]?.string.flatMap(PROpenIn.init(rawValue:)) ?? .tangent
        codingTools = row["coding_tools"]?.array?.compactMap(CodingToolLink.init(json:)) ?? []
        codingBuiltin = row["coding_builtin"]?.array?.compactMap(\.string) ?? []
        codingPrompt = row["coding_prompt"]?.string
        codingTerminal = row["coding_terminal"]?.string ?? "default"
        codeLightTheme = row["code_light_theme"]?.string ?? "tangent"
        codeDarkTheme = row["code_dark_theme"]?.string ?? "tangent"
        codeFontSize = row["code_font_size"]?.string ?? "default"
        codeLineSpacing = row["code_line_spacing"]?.string ?? "default"
        codeThemeBackground = row["code_theme_background"]?.bool ?? false
        codeDiagonalLines = row["code_diagonal_lines"]?.bool ?? false
        diffLayout = row["diff_layout"]?.string.flatMap(DiffLayout.init(rawValue:)) ?? .unified
        diffStructural = row["diff_structural"]?.bool ?? true
    }

    /// The defaults, for someone who never changed a setting.
    public static func defaults(userId: String) -> UserSettings {
        UserSettings(row: ["id": "", "user_id": .string(userId)])!
    }
}

// MARK: - Handles

public enum Handle {
    /// The server's rule: 1-32 of `a-z 0-9 . _ -`, starting with a letter or digit, lower-cased.
    public static func clean(_ raw: String) -> String? {
        let h = raw.trimmingCharacters(in: .whitespaces).lowercased()
        guard !h.isEmpty, h.count <= 32, let first = h.unicodeScalars.first, first.isASCIIAlnum else { return nil }
        return h.unicodeScalars.allSatisfy { $0.isASCIIAlnum || ".-_".unicodeScalars.contains($0) } ? h : nil
    }
}

private extension Unicode.Scalar {
    var isASCIIAlnum: Bool { ("a"..."z").contains(self) || ("0"..."9").contains(self) }
}

// MARK: - Self-assigning

/// The two "assign to me" preferences (PREF-12, PREF-13).
public enum SelfAssign {
    /// Who a new issue goes to: whoever was chosen, else me when I assign new issues to myself.
    public static func newIssueAssignee(chosen: String?, settings: UserSettings, me: String?) -> String? {
        chosen ?? (settings.assignOnCreate ? me : nil)
    }

    /// Whether moving an issue from `from` into `to` should make me its assignee: it has none,
    /// it enters a started status from one that was not started, and the setting is on.
    public static func assignsOnMove(assignee: String?, from: StateType?, to: StateType?, settings: UserSettings, me: String?) -> Bool {
        settings.assignOnStart && me != nil && assignee == nil && to == .started && from != .started
    }
}

// MARK: - Emoticons

/// Typed smileys become emoji once a space or new line follows them (PREF-04), outside code.
public enum Emoticons {
    public static let table: [String: String] = [
        ":)": "🙂", ":-)": "🙂", ":D": "😄", ":-D": "😄", ";)": "😉", ";-)": "😉", ":(": "🙁", ":-(": "🙁",
        ":P": "😛", ":-P": "😛", ":p": "😛", ":O": "😮", ":o": "😮", ":'(": "😢", ":|": "😐", ":/": "😕",
        "<3": "❤️", "</3": "💔", "B)": "😎", "8)": "😎", ":*": "😘", "XD": "😆", "xD": "😆",
    ]

    /// What ends a smiley: a space, a new line or punctuation (not `:` or `)`, which smileys use).
    public static let triggers: Set<String> = [" ", "\n", "\t", ".", ",", "!", "?", ";"]

    /// The edit that turns the smiley just before `caret` into its emoji. `typed` is what the
    /// last edit inserted: only a trigger typed just now converts, so deleting, undoing or
    /// redoing back to `:) ` leaves the smiley alone (`nil` for those edits). `nil` when there is
    /// nothing to convert.
    public static func convert(_ text: String, caret: Int, typed: String?) -> MarkdownEdit? {
        let ns = text as NSString
        guard let typed, triggers.contains(typed), caret >= 2, caret <= ns.length,
              ns.substring(with: NSRange(location: caret - 1, length: 1)) == typed else { return nil }
        var start = caret - 1
        while start > 0 {
            let c = ns.substring(with: NSRange(location: start - 1, length: 1))
            if c == " " || c == "\n" || c == "\t" { break }
            start -= 1
        }
        let token = ns.substring(with: NSRange(location: start, length: caret - 1 - start))
        guard let emoji = table[token], !insideCode(ns, at: start) else { return nil }
        let replaced = ns.replacingCharacters(in: NSRange(location: start, length: (token as NSString).length), with: emoji)
        let delta = (emoji as NSString).length - (token as NSString).length
        return MarkdownEdit(replaced, NSRange(location: caret + delta, length: 0))
    }

    /// Inside a fenced code block or an inline code span.
    static func insideCode(_ ns: NSString, at location: Int) -> Bool {
        let before = ns.substring(to: location)
        let fences = before.components(separatedBy: "\n").filter { $0.trimmingCharacters(in: .whitespaces).hasPrefix("```") }.count
        if fences % 2 == 1 { return true }
        let line = before.components(separatedBy: "\n").last ?? ""
        return line.filter { $0 == "`" }.count % 2 == 1
    }
}

// MARK: - Applying display settings

extension UserSettings {
    /// What makes a window rebuild its views: only the font size, since fonts are made when
    /// views are (PREF-06). Everything else applies in place and keeps scroll positions.
    public var rebuildKey: String { fontSize.rawValue }
    /// Theme settings: views re-read their colours in place (PREF-08).
    public var themeKey: String { [theme, lightTheme, darkTheme, customTheme ?? ""].joined(separator: "|") }
    /// Editor settings open editors apply in place: underlined links, spell check (PREF-07, PREF-11).
    public var editorKey: String { "\(underlineLinks)|\(spellCheck)" }
}

// MARK: - Default home

/// Opening my default home once per sign-in (PREF-01): after launch, and again after signing
/// out and in (as the same person or someone else), never on later window updates.
public struct HomeLanding: Equatable, Sendable {
    public private(set) var landed = false
    public init() {}

    /// True once per sign-in: the time to open the default home.
    public mutating func shouldLand(signedIn: Bool) -> Bool {
        guard signedIn, !landed else { return false }
        landed = true
        return true
    }

    /// Signing out: the next sign-in lands on the default home again.
    public mutating func signedOut() { landed = false }
}

/// Where a window is and what it has open, for one account. Adding a workspace, switching to
/// another or signing in again starts over from `fresh(start:)`: the old workspace's issue, tabs,
/// history and selection mean nothing on another server, and the next sign-in lands on that
/// account's default home (PREF-01, TEAM-07).
public struct AccountNavigation<Place: Hashable & Sendable>: Equatable, Sendable {
    public var place: Place
    public var openIssueId: String?
    /// Every tab's place; the active one is `tabs[activeTab]`.
    public var tabs: [Place]
    public var activeTab: Int
    public var back: [Place]
    public var forward: [Place]
    public var selection: [String]
    public var focusedIssueId: String?
    public var collapsedGroups: Set<String>
    public var landing: HomeLanding

    public init(place: Place, openIssueId: String?, tabs: [Place], activeTab: Int, back: [Place], forward: [Place],
                selection: [String], focusedIssueId: String?, collapsedGroups: Set<String>, landing: HomeLanding) {
        self.place = place; self.openIssueId = openIssueId; self.tabs = tabs; self.activeTab = activeTab
        self.back = back; self.forward = forward; self.selection = selection; self.focusedIssueId = focusedIssueId
        self.collapsedGroups = collapsedGroups; self.landing = landing
    }

    /// One tab on `start`, no issue open, no history or selection, and the default home still
    /// to be opened once the account's settings arrive.
    public static func fresh(start: Place) -> AccountNavigation {
        AccountNavigation(place: start, openIssueId: nil, tabs: [start], activeTab: 0, back: [], forward: [],
                          selection: [], focusedIssueId: nil, collapsedGroups: [], landing: HomeLanding())
    }
}

// MARK: - Week start

/// Which weekday begins weeks in calendars and date pickers (PREF-03).
public enum WeekStart {
    /// `base` with its first weekday set: `weekStart` 0 is Sunday … 6 Saturday; nil keeps `base`'s.
    public static func calendar(_ weekStart: Int?, base: Calendar = .current) -> Calendar {
        var c = base
        if let w = weekStart, (0...6).contains(w) { c.firstWeekday = w + 1 }
        return c
    }

    /// Weekday numbers (1 Sunday … 7 Saturday) in the order a week shows them.
    public static func order(_ weekStart: Int?, base: Calendar = .current) -> [Int] {
        let first = calendar(weekStart, base: base).firstWeekday
        return (0..<7).map { (first - 1 + $0) % 7 + 1 }
    }

    /// Short weekday names in display order ("Mon", "Tue", …).
    public static func symbols(_ weekStart: Int?, base: Calendar = .current) -> [String] {
        let c = calendar(weekStart, base: base)
        return order(weekStart, base: base).map { c.shortWeekdaySymbols[$0 - 1] }
    }

    /// Midnight on the first day of the week that holds `date`.
    public static func startOfWeek(_ date: Date, weekStart: Int?, base: Calendar = .current) -> Date {
        let c = calendar(weekStart, base: base)
        return c.dateInterval(of: .weekOfYear, for: date)?.start ?? c.startOfDay(for: date)
    }
}

// MARK: - Themes

/// The colour roles a theme sets (`Tokens` in the apps).
public enum ThemeRole: String, CaseIterable, Sendable {
    case window, panel, panelRaised, groupHeader, hover, selected, sidebarSelected, border, separator, chevron, borderStrong, text, text2, text3, accent
    /// The 28 pt round control face (view bar, board edge buttons): its fill, border, and the
    /// face of a control set away from its default (round 4: they were fixed colours, so a
    /// custom theme kept the default grey faces). A theme that doesn't set them derives them
    /// (`ThemePalette.derived`).
    case roundFaceFill, roundFaceBorder, roundFaceOn

    /// The roles every theme sets itself; the round face roles follow from them.
    public static let base: [ThemeRole] = [.window, .panel, .panelRaised, .groupHeader, .hover, .selected, .sidebarSelected, .border, .separator, .chevron, .borderStrong, .text, .text2, .text3, .accent]
}

/// A full set of colours for one appearance.
public struct ThemePalette: Equatable, Sendable {
    public var dark: Bool
    public var colors: [ThemeRole: UInt32]
    /// Roles left out are derived from the others (`derived`).
    public init(dark: Bool, colors: [ThemeRole: UInt32]) {
        self.dark = dark
        var c = colors
        for (role, v) in Self.derived(dark: dark, colors) where c[role] == nil { c[role] = v }
        self.colors = c
    }
    public subscript(_ role: ThemeRole) -> UInt32 { colors[role] ?? 0 }

    /// The round face from a theme's own colours. Light: the raised card fill, the border, and
    /// the selected nav fill, as the built-in Light theme has them. Dark: steps from the panel
    /// toward the text, so the face shows on the panel whatever the theme's hue (the built-in
    /// Dark theme's #222226, #38383E and #34343A are about these steps from #111113).
    public static func derived(dark: Bool, _ c: [ThemeRole: UInt32]) -> [ThemeRole: UInt32] {
        guard let panel = c[.panel], let text = c[.text] else { return [:] }
        if dark {
            return [.roundFaceFill: CustomTheme.mix(panel, text, 0.08), .roundFaceBorder: CustomTheme.mix(panel, text, 0.18),
                    .roundFaceOn: CustomTheme.mix(panel, text, 0.16)]
        }
        return [.roundFaceFill: c[.panelRaised] ?? 0xFFFFFF, .roundFaceBorder: c[.border] ?? panel, .roundFaceOn: c[.sidebarSelected] ?? panel]
    }
}

/// Tangent's own preset themes. `light` and `dark` are the app's built-in colours.
public enum ThemePresets {
    public struct Preset: Sendable, Identifiable {
        public var id: String
        public var title: String
        public var palette: ThemePalette
    }

    private static func p(_ dark: Bool, _ v: [UInt32]) -> ThemePalette {
        ThemePalette(dark: dark, colors: Dictionary(uniqueKeysWithValues: zip(ThemeRole.base, v)))
    }

    /// The built-in theme with its round face set to the app's own tokens exactly.
    private static func builtIn(_ dark: Bool, _ v: [UInt32]) -> ThemePalette {
        var palette = p(dark, v)
        let pick = { (pair: SharedLook.Pair) in dark ? pair.dark : pair.light }
        palette.colors[.roundFaceFill] = pick(SharedLook.roundFaceFill)
        palette.colors[.roundFaceBorder] = pick(SharedLook.roundFaceBorder)
        palette.colors[.roundFaceOn] = pick(SharedLook.roundFaceOn)
        return palette
    }

    // window, panel, raised, groupHeader, hover, selected, sidebarSelected, border, separator, chevron, borderStrong, text, text2, text3, accent
    public static let light = [
        Preset(id: "light", title: "Light", palette: builtIn(false, [0xEFEFF0, 0xF9F9FA, 0xFFFFFF, 0xEFEFF0, 0xF3F3F4, 0xEDEDEE, 0xE0E1E2, 0xE4E4E6, 0xE2E2E2, 0xB4B8D2, 0xD4D4D7, 0x1C1C1D, 0x5A5B5D, 0x8F8F92, SharedLook.accent.light])),
        Preset(id: "paper", title: "Paper", palette: p(false, [0xF3F1EC, 0xFBFAF7, 0xFFFFFF, 0xF0EEE8, 0xF5F3EE, 0xEEEBE4, 0xE5E1D8, 0xE6E2DA, 0xE4E0D8, 0xC2B9A6, 0xD8D2C6, 0x22201C, 0x5E5A52, 0x8F897E, 0xB5651D])),
        Preset(id: "frost", title: "Frost", palette: p(false, [0xECEFF4, 0xF7F9FC, 0xFFFFFF, 0xE9EDF3, 0xF1F4F8, 0xE8EDF4, 0xDCE3EE, 0xDFE5EE, 0xDDE3EC, 0xAFC0DA, 0xCDD6E3, 0x18202B, 0x525D6C, 0x8693A4, 0x2F7DD3])),
    ]
    public static let dark = [
        Preset(id: "dark", title: "Dark", palette: builtIn(true, [0x08080A, 0x111113, 0x19191B, 0x1C1C1E, 0x18181A, 0x1F1F21, 0x1F1F21, 0x232325, 0x232325, 0x4B4E63, 0x2E2E31, 0xEDEDEE, SharedLook.text2.dark, SharedLook.text3.dark, SharedLook.accent.dark])),
        Preset(id: "midnight", title: "Midnight", palette: p(true, [0x05070D, 0x0C1020, 0x141A2E, 0x161C31, 0x131A2C, 0x1A2238, 0x1A2238, 0x1F2840, 0x1F2840, 0x3F4C73, 0x2A3552, 0xE6EAF5, 0x98A2BD, 0x5F6A87, 0x8B93FF])),
        Preset(id: "graphite", title: "Graphite", palette: p(true, [0x141414, 0x1B1B1B, 0x232323, 0x262626, 0x222222, 0x2A2A2A, 0x2C2C2C, 0x303030, 0x303030, 0x555555, 0x3A3A3A, 0xF0F0F0, 0xA8A8A8, 0x727272, 0x4CC38A])),
    ]
    public static var all: [Preset] { light + dark }
    public static func named(_ id: String) -> Preset? { all.first { $0.id == id } }
}

/// A theme someone built: a base colour, an accent and a contrast, shared as a string
/// (`tangent-theme:1:<light|dark>:<base>:<accent>:<contrast 0-100>`).
public struct CustomTheme: Equatable, Sendable {
    public var dark: Bool
    public var base: UInt32
    public var accent: UInt32
    public var contrast: Int

    public init(dark: Bool, base: UInt32, accent: UInt32, contrast: Int) {
        self.dark = dark; self.base = base; self.accent = accent; self.contrast = max(0, min(100, contrast))
    }

    /// Reads a theme string; spaces and line breaks around it (from pasting) are ignored.
    public init?(string: String) {
        let parts = string.trimmingCharacters(in: .whitespacesAndNewlines).split(separator: ":", omittingEmptySubsequences: false).map(String.init)
        guard parts.count == 6, parts[0] == "tangent-theme", parts[1] == "1", parts[2] == "light" || parts[2] == "dark",
              Self.isHex6(parts[3]), Self.isHex6(parts[4]),
              let base = UInt32(parts[3], radix: 16), let accent = UInt32(parts[4], radix: 16),
              let contrast = Int(parts[5]), (0...100).contains(contrast) else { return nil }
        self.init(dark: parts[2] == "dark", base: base, accent: accent, contrast: contrast)
    }

    public var string: String {
        "tangent-theme:1:\(dark ? "dark" : "light"):\(Self.hex(base)):\(Self.hex(accent)):\(contrast)"
    }

    public static func hex(_ v: UInt32) -> String { String(format: "%06x", v & 0xFFFFFF) }

    /// Exactly six hex digits, as the server checks (`theme_string_ok`): `UInt32(_:radix:)`
    /// alone would take a leading `+` (PREF-09).
    static func isHex6(_ s: String) -> Bool { s.utf8.count == 6 && s.allSatisfy(\.isHexDigit) }

    /// `a` moved toward `b` by `t` (0…1), per channel.
    public static func mix(_ a: UInt32, _ b: UInt32, _ t: Double) -> UInt32 {
        func ch(_ v: UInt32, _ s: UInt32) -> Double { Double((v >> s) & 0xFF) }
        func out(_ s: UInt32) -> UInt32 { UInt32((ch(a, s) + (ch(b, s) - ch(a, s)) * t).rounded()) << s }
        return out(16) | out(8) | out(0)
    }

    /// Every role's colour, derived from the base, the accent and the contrast.
    public var palette: ThemePalette {
        let c = Double(contrast) / 100
        let ink: UInt32 = dark ? 0xFFFFFF : 0x000000
        let m = { (t: Double) in Self.mix(base, ink, t) }
        let colors: [ThemeRole: UInt32] = [
            .window: Self.mix(base, dark ? 0x000000 : 0x000000, dark ? 0.35 : 0.04),
            .panel: base,
            .panelRaised: Self.mix(base, 0xFFFFFF, dark ? 0.04 : 0.6),
            .groupHeader: m(0.05),
            .hover: m(0.03),
            .selected: m(0.06),
            .sidebarSelected: m(0.09),
            .border: m(0.08 + 0.06 * c),
            .separator: m(0.08 + 0.06 * c),
            .chevron: Self.mix(base, accent, 0.5),
            .borderStrong: m(0.14 + 0.08 * c),
            .text: m(0.82 + 0.18 * c),
            .text2: m(0.52 + 0.18 * c),
            .text3: m(0.32 + 0.14 * c),
            .accent: accent,
        ]
        return ThemePalette(dark: dark, colors: colors)
    }
}

/// What the theme settings mean for the window: a fixed appearance or the system's, and the
/// palette for each appearance.
public struct ThemeChoice: Equatable, Sendable {
    /// `nil`: follow the system's light or dark mode.
    public var forcedDark: Bool?
    public var light: ThemePalette
    public var dark: ThemePalette

    public static func resolve(_ s: UserSettings) -> ThemeChoice {
        let custom = s.customTheme.flatMap(CustomTheme.init(string:))?.palette
        func pick(_ id: String, dark: Bool) -> ThemePalette {
            if id == "custom", let custom { return custom }
            let list = dark ? ThemePresets.dark : ThemePresets.light
            return (list.first { $0.id == id } ?? list[0]).palette
        }
        let light = pick(s.lightTheme, dark: false), dark = pick(s.darkTheme, dark: true)
        switch s.theme {
        case "system": return ThemeChoice(forcedDark: nil, light: light, dark: dark)
        case "custom":
            guard let custom else { return ThemeChoice(forcedDark: nil, light: light, dark: dark) }
            return ThemeChoice(forcedDark: custom.dark, light: custom, dark: custom)
        default:
            guard let preset = ThemePresets.named(s.theme) else { return ThemeChoice(forcedDark: nil, light: light, dark: dark) }
            return ThemeChoice(forcedDark: preset.palette.dark, light: preset.palette, dark: preset.palette)
        }
    }
}

// MARK: - Account API

/// The signed-in person's email change and connected accounts (`/api/account/…`).
public enum AccountAPI {
    public struct EmailState: Decodable, Equatable, Sendable {
        public struct Pending: Decodable, Equatable, Sendable {
            public var newEmail: String
            public var oldConfirmed: Bool
            public var newConfirmed: Bool
            enum CodingKeys: String, CodingKey { case newEmail = "new_email", oldConfirmed = "old_confirmed", newConfirmed = "new_confirmed" }
        }
        public var email: String?
        public var pending: Pending?
        public var changed: Bool?
    }

    public struct Identity: Decodable, Equatable, Sendable, Identifiable {
        public var id: String
        public var provider: String
        public var login: String
        public var createdAt: String
        /// `gh`, `token` or `app`: how I signed in.
        public var via: String?
        /// `connected`, or `reconnect` once GitHub refused the sign-in.
        public var status: String?
        enum CodingKeys: String, CodingKey { case id, provider, login, createdAt = "created_at", via, status }
    }

    public struct Provider: Decodable, Equatable, Sendable {
        public var provider: String
        public var name: String
        public var available: Bool
        public var purpose: String?
        /// The server takes a sign-in I already have (`connectGitHub(_:token:cli:)`).
        public var token: Bool?
    }

    public struct Identities: Decodable, Equatable, Sendable {
        public var identities: [Identity]
        public var providers: [Provider]?
        public init(identities: [Identity], providers: [Provider]?) { self.identities = identities; self.providers = providers }
    }

    static func body(_ o: [String: Any]) throws -> Data { try JSONSerialization.data(withJSONObject: o) }

    public static func email(_ c: ServerConfig, session: URLSession = .shared) async throws -> EmailState {
        try JSONDecoder().decode(EmailState.self, from: try await Membership.send(c.url, "/api/account/email", method: "GET", body: nil, token: c.token, session: session))
    }

    public static func startEmailChange(_ c: ServerConfig, to email: String, session: URLSession = .shared) async throws -> EmailState {
        try JSONDecoder().decode(EmailState.self, from: try await Membership.send(c.url, "/api/account/email", method: "POST", body: try body(["email": email]), token: c.token, session: session))
    }

    public static func confirmEmailChange(_ c: ServerConfig, code: String, session: URLSession = .shared) async throws -> EmailState {
        try JSONDecoder().decode(EmailState.self, from: try await Membership.send(c.url, "/api/account/email/confirm", method: "POST", body: try body(["code": code]), token: c.token, session: session))
    }

    public static func cancelEmailChange(_ c: ServerConfig, session: URLSession = .shared) async throws -> EmailState {
        try JSONDecoder().decode(EmailState.self, from: try await Membership.send(c.url, "/api/account/email", method: "DELETE", body: nil, token: c.token, session: session))
    }

    public static func identities(_ c: ServerConfig, session: URLSession = .shared) async throws -> Identities {
        try JSONDecoder().decode(Identities.self, from: try await Membership.send(c.url, "/api/account/identities", method: "GET", body: nil, token: c.token, session: session))
    }

    /// The GitHub page that asks to allow the connection.
    public static func connectGitHub(_ c: ServerConfig, setup: Bool = false, session: URLSession = .shared) async throws -> URL {
        struct R: Decodable { var url: String }
        let r = try JSONDecoder().decode(R.self, from: try await Membership.send(c.url, setup ? "/api/account/identities/github/setup" : "/api/account/identities/github", method: "POST", body: Data("{}".utf8), token: c.token, session: session))
        guard let url = URL(string: r.url), let scheme = url.scheme, ["https", "http"].contains(scheme),
              url.user == nil, url.password == nil, url.host != nil,
              (scheme == "https" || (c.url.scheme == "http" && c.url.host == url.host && c.url.port == url.port)),
              url.path.hasSuffix(setup ? "/account/identities/github/setup" : "/account/identities/github/start")
        else { throw Membership.Failure(status: 0, message: "The server sent a bad address") }
        return url
    }

    public static func unlink(_ c: ServerConfig, id: String, session: URLSession = .shared) async throws -> [Identity] {
        try JSONDecoder().decode(Identities.self, from: try await Membership.send(c.url, "/api/account/identities/\(id)", method: "DELETE", body: nil, token: c.token, session: session)).identities
    }
}
