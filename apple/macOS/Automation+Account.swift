#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Account automation (PREF rows). Each verb runs the code the Preferences and Profile pages run.
///
///     account                        open Settings › Profile
///     prefs                          my settings as JSON
///     pref <key> <value>             change one setting (true/false/null/number/text), as the page does
///     profile name|handle <value>    edit my name or handle (handles are checked like the field checks them)
///     avatar <path> | avatar-remove  upload or remove my picture
///     email-state | email-change <address> | email-confirm <code> | email-cancel
///     identities | identity-unlink <provider>
///     theme-import <string>          paste a theme string; theme-export prints the builder's string
///     theme-state                    appearance, palette colours and font size now in effect
///     pointer-at <x> <y>             what is under that window point and whether the hand shows
///     spellcheck <editor>            whether that editor checks spelling
extension Automation {
    func accountVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        let ui = AccountUI.shared
        switch command {
        case "account":
            app.go(.settings(.account))
            await ui.refresh(app)
            return "ok"
        case "settings-scroll":
            // "settings-scroll interface|theme-builder|desktop|assign": what the page's links do.
            app.settingsScrollTarget = arg
            try? await Task.sleep(for: .milliseconds(300))
            return "ok"
        case "prefs":
            return json(settingsDict(ws.mySettings))
        case "pref":
            let p = arg.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2 else { return "error usage: pref <key> <value>" }
            let v: JSON = switch p[1] {
            case "true": .bool(true)
            case "false": .bool(false)
            case "null": .null
            default: Int(p[1]).map { .from($0) } ?? .string(p[1])
            }
            ws.updateSettings([p[0]: v])
            try? await Task.sleep(for: .milliseconds(400))
            return "ok " + json(settingsDict(ws.mySettings))
        case "profile":
            let p = arg.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, ["name", "handle"].contains(p[0]) else { return "error usage: profile name|handle <value>" }
            if p[0] == "handle", let problem = ws.handleProblem(p[1]) { return "refused \(problem)" }
            ws.updateProfile([p[0]: .string(p[0] == "handle" ? p[1].lowercased() : p[1])])
            try? await Task.sleep(for: .milliseconds(600))
            return "ok name=\(ws.me?.fullName ?? "") handle=\(ws.me?.handle ?? "")"
        case "avatar":
            let url = URL(fileURLWithPath: (arg as NSString).expandingTildeInPath)
            guard let data = try? Data(contentsOf: url) else { return "error cannot read \(arg)" }
            await ui.uploadAvatar(app, data: data, filename: url.lastPathComponent)
            try? await Task.sleep(for: .milliseconds(800))
            return ui.avatarStatus.map { "error \($0)" } ?? "ok avatar_url=\(ws.me?.avatarUrl ?? "none")"
        case "avatar-remove":
            ws.updateProfile(["avatar_url": .null])
            try? await Task.sleep(for: .milliseconds(600))
            return "ok avatar_url=\(ws.me?.avatarUrl ?? "none")"
        case "email-state":
            await ui.refresh(app)
            return emailText(ui)
        case "email-change":
            await ui.startEmailChange(app, to: arg)
            return emailText(ui)
        case "email-confirm":
            await ui.confirmEmailChange(app, code: arg.trimmingCharacters(in: .whitespaces))
            try? await Task.sleep(for: .milliseconds(500))
            return emailText(ui) + " | replica email=\(ws.me?.email ?? "none")"
        case "email-cancel":
            await ui.cancelEmailChange(app)
            return emailText(ui)
        case "identities":
            await ui.refresh(app)
            let list = ui.identities.map { "\($0.provider):\($0.login)" }
            return "identities=[\(list.joined(separator: ","))] github_available=\(ui.providers.first { $0.provider == "github" }?.available ?? false)"
        case "identity-unlink":
            await ui.refresh(app)
            guard let i = ui.identities.first(where: { $0.provider == arg }) else { return "error no \(arg) account connected" }
            await ui.unlink(app, i.id)
            return "ok identities=[\(ui.identities.map { "\($0.provider):\($0.login)" }.joined(separator: ","))]"
        case "theme-import":
            guard let t = CustomTheme(string: arg) else { return "refused not a theme string" }
            ws.updateSettings(["custom_theme": .string(t.string), "theme": "custom"])
            try? await Task.sleep(for: .milliseconds(500))
            return "ok " + themeState()
        case "theme-export":
            return ws.mySettings.customTheme.flatMap(CustomTheme.init(string:))?.string ?? "none"
        case "theme-state":
            return themeState()
        case "pointer-at":
            let n = arg.split(separator: " ").compactMap { Double($0) }
            guard n.count == 2, let window = NSApp.windows.filter({ $0.isVisible && $0.contentView != nil }).max(by: { $0.frame.width < $1.frame.width }) else {
                return "error usage: pointer-at <x> <y> (window points from the top left)"
            }
            // Top-left window points, as screenshots measure them.
            let p = NSPoint(x: n[0], y: (window.contentView?.bounds.height ?? 0) - n[1])
            let r = PointerCursor.shared.check(window, at: p)
            return "role=\(r.role) clickable=\(r.hand) cursor=\(PointerCursor.shared.enabled && r.hand ? "pointingHand" : "system") monitor=\(PointerCursor.shared.isMonitoring)"
        case "spellcheck":
            guard let c = MarkdownEditorController.named(arg), let tv = c.view as? NSTextView else { return "error no editor '\(arg)' on screen" }
            return "spellcheck=\(tv.isContinuousSpellCheckingEnabled) underline_links=\(tv.linkTextAttributes?[.underlineStyle] != nil)"
        default:
            return nil
        }
    }

    private func settingsDict(_ s: UserSettings) -> [String: Any] {
        [
            "default_home": s.defaultHome ?? NSNull(), "name_display": s.nameDisplay.rawValue, "week_start": s.weekStart ?? NSNull(),
            "emoji_convert": s.emojiConvert, "submit_key": s.submitKey.rawValue, "font_size": s.fontSize.rawValue,
            "pointer_cursor": s.pointerCursor, "underline_links": s.underlineLinks, "theme": s.theme, "light_theme": s.lightTheme,
            "dark_theme": s.darkTheme, "custom_theme": s.customTheme ?? NSNull(), "spell_check": s.spellCheck,
            "assign_on_create": s.assignOnCreate, "assign_on_start": s.assignOnStart, "synced": app.workspace.mySettingsRow != nil,
        ]
    }

    private func json(_ d: [String: Any]) -> String {
        (try? JSONSerialization.data(withJSONObject: d, options: [.sortedKeys])).map { String(decoding: $0, as: UTF8.self) } ?? "{}"
    }

    private func emailText(_ ui: AccountUI) -> String {
        let p = ui.email?.pending
        return "email=\(ui.email?.email ?? "none") pending=\(p.map { "\($0.newEmail) old_confirmed=\($0.oldConfirmed) new_confirmed=\($0.newConfirmed)" } ?? "none") status=\(ui.emailStatus ?? "")"
    }

    private func themeState() -> String {
        let window = NSApp.windows.filter { $0.isVisible && $0.contentView != nil }.max { $0.frame.width < $1.frame.width }
        let appearance = window?.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua])?.rawValue ?? "?"
        func hex(_ c: PlatformColor) -> String {
            var out = "?"
            let resolve = { if let rgb = c.usingColorSpace(.sRGB) { out = String(format: "%02x%02x%02x", Int(rgb.redComponent * 255 + 0.5), Int(rgb.greenComponent * 255 + 0.5), Int(rgb.blueComponent * 255 + 0.5)) } }
            if let window { window.effectiveAppearance.performAsCurrentDrawingAppearance(resolve) } else { resolve() }
            return out
        }
        let s = app.workspace.mySettings
        return "theme=\(s.theme) appearance=\(appearance) panel=\(hex(Tokens.panel)) text=\(hex(Tokens.text)) accent=\(hex(Tokens.accent)) font_size=\(s.fontSize.rawValue) scale=\(AccountRuntime.fontScale) inter13=\(String(format: "%.2f", Typeface.platform(13).pointSize))"
    }
}
#endif
