import SwiftUI
import TangentKit

/// Settings › Code & reviews › Code theme (wave 24 `diff-viewer`, REV-25 / REV-26): separate
/// syntax themes for light and dark mode, text size and line spacing for diffs, the theme's own
/// background and diagonal-line markers (each only for themes that support it), and a live
/// sample in both appearances. My `user_settings` row, so it follows me to every device.
struct CodeThemeSection: View {
    @Environment(AppModel.self) private var app
    let settings: UserSettings

    var body: some View {
        let p = CodeThemePrefs(settings)
        let bgApplies = p.light.hasBackground || p.dark.hasBackground
        let linesApply = p.light.supportsDiagonalLines || p.dark.supportsDiagonalLines
        SettingsSection(title: "Code theme", detail: "Syntax highlighting and type for diffs and code.") {
            SettingsRow(label: "Light mode theme") { picker(settings.codeLightTheme, key: "code_light_theme", CodeTheme.allCases.map { ($0.title, $0.rawValue) }) }
            SettingsRow(label: "Dark mode theme") { picker(settings.codeDarkTheme, key: "code_dark_theme", CodeTheme.allCases.map { ($0.title, $0.rawValue) }) }
            SettingsRow(label: "Text size") { picker(settings.codeFontSize, key: "code_font_size", CodeFontSize.allCases.map { ("\($0.title) (\(Int($0.points)) pt)", $0.rawValue) }) }
            SettingsRow(label: "Line spacing") { picker(settings.codeLineSpacing, key: "code_line_spacing", CodeLineSpacing.allCases.map { ($0.title, $0.rawValue) }) }
            if bgApplies {
                SettingsRow(label: "Use theme background", detail: "Shows the theme's own background colours behind code.") { toggle("Use theme background", settings.codeThemeBackground, key: "code_theme_background") }
            }
            if linesApply {
                SettingsRow(label: "Show diagonal lines", detail: "Adds a pattern to added and removed lines, so they read apart without colour.") { toggle("Show diagonal lines", settings.codeDiagonalLines, key: "code_diagonal_lines") }
            }
            HStack(spacing: 12) {
                CodeThemeSample(settings: settings, dark: false)
                CodeThemeSample(settings: settings, dark: true)
            }
            .padding(14)
        }
    }

    private func picker(_ value: String, key: String, _ options: [(String, String)]) -> some View {
        Picker("", selection: Binding(get: { value }, set: { app.workspace.updateSettings([key: .string($0)]) })) {
            ForEach(options, id: \.1) { Text($0.0).tag($0.1) }
        }
        .labelsHidden().fixedSize()
    }

    private func toggle(_ label: String, _ value: Bool, key: String) -> some View {
        Toggle(label, isOn: Binding(get: { value }, set: { app.workspace.updateSettings([key: .bool($0)]) }))
            .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
    }
}

/// A few diff lines drawn with the theme for one appearance.
private struct CodeThemeSample: View {
    let settings: UserSettings
    let dark: Bool

    static let file: DiffFile = UnifiedDiff.parse("""
    diff --git a/sync.rs b/sync.rs
    --- a/sync.rs
    +++ b/sync.rs
    @@ -1,4 +1,4 @@
     // Resume after the laptop wakes
     fn on_wake(&mut self) {
    -    self.socket.open(retry_delay);
    +    self.socket.open(backoff_delay);
     }
    """).first ?? DiffFile(path: "sync.rs")

    var body: some View {
        let style = CodeStyle(settings, dark: dark)
        let c = style.colors
        let segs = TokenDiff.segments(Self.file, structural: true)
        VStack(alignment: .leading, spacing: 0) {
            Text("\(dark ? "Dark" : "Light") · \(style.theme.title)").font(.inter(11, .medium)).foregroundStyle(dark ? Color.white.opacity(0.6) : Color.black.opacity(0.5))
                .padding(.horizontal, 10).padding(.vertical, 6)
            ForEach(Self.file.hunks.first?.lines ?? []) { l in
                HStack(spacing: 0) {
                    Rectangle().fill(l.kind == .added ? c.added.color : l.kind == .removed ? c.removed.color : .clear).frame(width: 3)
                    Text(l.newLine.map(String.init) ?? l.oldLine.map(String.init) ?? "").font(.system(size: max(10, style.size - 1), design: .monospaced))
                        .foregroundStyle(c.gutterText.color).frame(width: 26, alignment: .trailing).padding(.trailing, 8)
                    style.text(segs[l.id] ?? [], kind: l.kind).font(style.font)
                    Spacer(minLength: 0)
                }
                .frame(height: style.lineHeight)
                .background(style.lineTint(l.kind))
                .background {
                    if style.hatched, l.kind != .context { DiffHatch(color: (l.kind == .added ? c.added : c.removed).color.opacity(0.28), rising: l.kind == .added) }
                }
            }
        }
        .padding(.bottom, 6)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 8).fill(style.prefs.usesBackground(dark: dark) ? c.background.color : Color(PlatformColor(hex: dark ? 0x111113 : 0xF9F9FA))))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
        .environment(\.colorScheme, dark ? .dark : .light)
        .accessibilityIdentifier("code-theme-sample-\(dark ? "dark" : "light")")
    }
}
