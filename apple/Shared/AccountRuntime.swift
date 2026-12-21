import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// My preferences as the drawing code needs them: plain values read on any thread while
/// drawing (colours, fonts, editors). `sync` copies them from my `user_settings` row.
enum AccountRuntime {
    nonisolated(unsafe) static var theme = ThemeChoice.resolve(UserSettings.defaults(userId: ""))
    nonisolated(unsafe) static var fontScale: CGFloat = 1
    nonisolated(unsafe) static var underlineLinks = false
    nonisolated(unsafe) static var pointerCursor = false
    nonisolated(unsafe) static var spellCheck = true
    nonisolated(unsafe) static var convertEmoticons = true
    nonisolated(unsafe) static var submitOnEnter = false
    nonisolated(unsafe) static var weekStart: Int?

    /// The colour each built-in token pair stands for, so a theme can replace it
    /// (`PlatformColor.dynamic` in Theme.swift asks `pick`).
    private static let roles: [UInt64: ThemeRole] = {
        var m: [UInt64: ThemeRole] = [:]
        let light = ThemePresets.light[0].palette, dark = ThemePresets.dark[0].palette
        for role in ThemeRole.allCases { m[UInt64(light[role]) << 32 | UInt64(dark[role])] = role }
        return m
    }()

    /// The colour to draw for a token defined as (`light`, `dark`) in the current appearance.
    /// Colours that are not theme tokens (status and label colours) pass through.
    static func pick(_ light: UInt32, _ dark: UInt32, isDark: Bool) -> UInt32 {
        // Keep custom themes in control of their action colors.
        if light == SharedLook.accentFill.light && dark == SharedLook.accentFill.dark {
            let palette = isDark ? theme.dark : theme.light
            let standard = isDark ? ThemePresets.dark[0].palette : ThemePresets.light[0].palette
            if palette != standard { return palette[.accent] }
            return isDark ? dark : light
        }
        guard let role = roles[UInt64(light) << 32 | UInt64(dark)] else { return isDark ? dark : light }
        return (isDark ? theme.dark : theme.light)[role]
    }

    /// Copy my settings in. Returns the key the window rebuilds its views for: the font size
    /// only (fonts are made when views are). Theme and editor settings apply in place
    /// (`AccountPreferencesModifier`), so lists keep their scroll positions.
    @MainActor @discardableResult
    static func sync(_ s: UserSettings) -> String {
        theme = ThemeChoice.resolve(s)
        fontScale = CGFloat(s.fontSize.scale)
        underlineLinks = s.underlineLinks
        pointerCursor = s.pointerCursor
        spellCheck = s.spellCheck
        convertEmoticons = s.emojiConvert
        submitOnEnter = s.submitKey == .enter
        weekStart = s.weekStart
        #if os(macOS)
        PointerCursor.shared.enabled = s.pointerCursor
        #endif
        return s.rebuildKey
    }

    /// Open editors re-apply link underlining and spell check when this is posted.
    static let editorSettingsChanged = Notification.Name("TangentEditorSettingsChanged")

    /// After a theme change: SwiftUI colours re-read through `ThemeRevision`; AppKit and UIKit
    /// views (lists, editors) redraw with the dynamic colours, which resolve the new theme.
    @MainActor
    static func applyTheme() {
        ThemeRevision.shared.value += 1
        #if os(macOS)
        func walk(_ v: NSView) { v.needsDisplay = true; v.subviews.forEach(walk) }
        NSApp?.windows.compactMap(\.contentView).forEach(walk)
        redrawLists()
        #else
        func walk(_ v: UIView) { v.setNeedsDisplay(); v.subviews.forEach(walk) }
        for scene in UIApplication.shared.connectedScenes {
            (scene as? UIWindowScene)?.windows.forEach(walk)
        }
        #endif
    }

    /// The appearance my theme pins, or nil to follow the system (or `fallback`).
    static var scheme: ColorScheme? { theme.forcedDark.map { $0 ? .dark : .light } }

    static var calendar: Calendar { WeekStart.calendar(weekStart) }

    #if os(macOS)
    @MainActor
    static func redrawLists() {
        func walk(_ v: NSView) {
            if let t = v as? NSTableView { t.enumerateAvailableRowViews { row, _ in row.needsDisplay = true; row.subviews.forEach { $0.needsDisplay = true } } }
            v.subviews.forEach(walk)
        }
        NSApp?.windows.compactMap(\.contentView).forEach(walk)
    }
    #endif

    /// Comment boxes, whose Return key my "post comments with" choice governs.
    static func isCommentEditor(name: String?, placeholder: String) -> Bool {
        let n = name ?? ""
        if ["comment", "discussion", "comment-edit"].contains(n) || n.hasPrefix("reply") { return true }
        let p = placeholder.lowercased()
        return p.contains("comment") || p.contains("reply") || p.contains("thread")
    }

    /// How links look in descriptions and comments (PREF-07).
    static var linkAttributes: [NSAttributedString.Key: Any] {
        var a: [NSAttributedString.Key: Any] = [.foregroundColor: Tokens.accent]
        #if os(macOS)
        a[.cursor] = NSCursor.pointingHand
        #endif
        if underlineLinks { a[.underlineStyle] = NSUnderlineStyle.single.rawValue }
        return a
    }

    /// After a change, turn a smiley into its emoji when the change typed a space or
    /// punctuation right after it (PREF-04); deletes, undo and redo never convert. Runs once
    /// the text view has moved its caret past what was typed.
    @MainActor
    static func convertEmoticons(in tv: MarkdownNativeTextView) {
        let typed = tv.lastTyped
        tv.lastTyped = nil
        guard convertEmoticons, typed != nil else { return }
        Task { @MainActor [weak tv] in
            guard let tv, let e = Emoticons.convert(tv.markdown, caret: tv.selection.location, typed: typed) else { return }
            tv.applyEdit(e)
        }
    }
}

/// Applies my preferences to a window: theme, font size, week start (every date picker's
/// calendar) and, once per sign-in, my default home (PREF-01).
struct AccountPreferencesModifier: ViewModifier {
    @Environment(AppModel.self) private var app
    var fallbackScheme: ColorScheme?

    func body(content: Content) -> some View {
        let settings = app.workspace.mySettings
        let key = AccountRuntime.sync(settings)
        content
            .id(key)  // font size only; theme and editor settings apply in place below
            .onChange(of: settings.themeKey) { AccountRuntime.applyTheme() }
            .onChange(of: settings.editorKey) { NotificationCenter.default.post(name: AccountRuntime.editorSettingsChanged, object: nil) }
            .environment(\.calendar, AccountRuntime.calendar)
            .preferredColorScheme(AccountRuntime.scheme ?? fallbackScheme)
            .task(id: "\(app.needsConnection)|\(app.workspace.meId ?? "")") { await app.landOnMyHome() }
            #if os(macOS)
            // Lists draw pictures themselves: redraw their rows once a profile picture loads.
            .onReceive(NotificationCenter.default.publisher(for: MediaCache.didLoad)) { n in
                guard let url = n.object as? String, app.workspace.users.values.contains(where: { $0.avatarUrl == url }) else { return }
                AccountRuntime.redrawLists()
            }
            #endif
    }
}

extension View {
    func accountPreferences(fallbackScheme: ColorScheme? = nil) -> some View { modifier(AccountPreferencesModifier(fallbackScheme: fallbackScheme)) }
}

extension AppModel {
    /// Open my default home once after launch or sign-in, when I chose one (it may name a team
    /// this replica has not received yet, so wait for it briefly).
    func landOnMyHome() async {
        guard AccountUI.shared.landing.shouldLand(signedIn: !needsConnection && workspace.meId != nil) else { return }
        var tries = 0
        while workspace.mySettingsRow == nil, tries < 8 {
            try? await Task.sleep(for: .milliseconds(250))
            tries += 1
        }
        guard let home = workspace.mySettings.defaultHome else { return }
        if AgentHome.opensAgent(defaultHome: home) { AgentChatModel.shared.openHome(self); return }  // AI-14
        var d = destination(home: home)
        tries = 0
        while d == nil, tries < 40 {
            try? await Task.sleep(for: .milliseconds(250))
            tries += 1
            d = destination(home: home)
        }
        if let d { go(d) }
    }
}

/// Account page state that outlives its views.
@MainActor
@Observable
final class AccountUI {
    static let shared = AccountUI()
    /// Whether this sign-in has opened my default home yet (reset on sign-out).
    var landing = HomeLanding()
    var email: AccountAPI.EmailState?
    var emailStatus: String?
    var identities: [AccountAPI.Identity] = []
    var providers: [AccountAPI.Provider] = []
    var identitiesStatus: String?
    var avatarStatus: String?

    /// Signing out: nothing of this account carries over to the next sign-in.
    func reset() {
        landing.signedOut()
        email = nil; emailStatus = nil; identities = []; providers = []; identitiesStatus = nil; avatarStatus = nil
    }

    func refresh(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        email = try? await AccountAPI.email(c)
        if let list = try? await AccountAPI.identities(c) {
            identities = list.identities
            providers = list.providers ?? []
        }
    }

    func startEmailChange(_ app: AppModel, to address: String) async {
        guard let c = app.sync.config else { return }
        do {
            email = try await AccountAPI.startEmailChange(c, to: address)
            emailStatus = "We sent a code to both addresses."
        } catch { emailStatus = (error as? Membership.Failure)?.message ?? "Couldn't start the change." }
    }

    func confirmEmailChange(_ app: AppModel, code: String) async {
        guard let c = app.sync.config else { return }
        do {
            let s = try await AccountAPI.confirmEmailChange(c, code: code)
            email = s
            emailStatus = s.changed == true ? "Your email is now \(s.email ?? "")." : "Confirmed. Now enter the code sent to the other address."
        } catch { emailStatus = (error as? Membership.Failure)?.message ?? "Couldn't confirm." }
    }

    func cancelEmailChange(_ app: AppModel) async {
        guard let c = app.sync.config else { return }
        email = try? await AccountAPI.cancelEmailChange(c)
        emailStatus = "Email change cancelled."
    }

    func unlink(_ app: AppModel, _ id: String) async {
        guard let c = app.sync.config else { return }
        do {
            identities = try await AccountAPI.unlink(c, id: id)
            identitiesStatus = "Disconnected."
        } catch { identitiesStatus = (error as? Membership.Failure)?.message ?? "Couldn't disconnect." }
    }

    /// Upload a picture and make it mine (the same path the Upload button takes).
    func uploadAvatar(_ app: AppModel, data: Data, filename: String) async {
        let type = filename.lowercased().hasSuffix(".png") ? "image/png" : filename.lowercased().hasSuffix(".gif") ? "image/gif" : "image/jpeg"
        do {
            let file = try await app.sync.upload(data, filename: filename, contentType: type)
            app.workspace.updateProfile(["avatar_url": .string(file.url)])
            avatarStatus = nil
        } catch { avatarStatus = "Couldn't upload the picture." }
    }
}

#if os(macOS)
/// The pointing-hand cursor over buttons, links and rows when I turn it on (PREF-07). SwiftUI
/// controls have no views of their own, so this asks the accessibility tree what is under the
/// pointer, which is what makes a control clickable to every other tool too.
@MainActor
final class PointerCursor {
    static let shared = PointerCursor()
    var enabled = false { didSet { if enabled != oldValue { enabled ? install() : remove() } } }
    private var monitor: Any?
    private var showing = false
    /// The mouse-moved monitor is running (automation's `pointer-at` reports it).
    var isMonitoring: Bool { monitor != nil }

    static let clickable: Set<NSAccessibility.Role> = [.button, .link, .popUpButton, .menuButton, .checkBox, .radioButton, .disclosureTriangle, .row, .cell, .tabGroup]

    /// The accessibility role under a window point, and whether the hand shows there.
    func check(_ window: NSWindow, at point: NSPoint) -> (role: String, hand: Bool) {
        // Accessibility hit tests take screen coordinates and return the deepest element (a
        // button's label, say), so walk up a few parents to the control.
        // AppKit lists (issue rows) and controls are views of their own.
        var view = window.contentView?.superview?.hitTest(point) ?? window.contentView?.hitTest(point)
        while let v = view {
            if let t = v as? NSTableView { return t.row(at: t.convert(point, from: nil)) >= 0 ? ("AXRow", true) : ("AXTable", false) }
            if let b = v as? NSButton, b.isEnabled { return ("AXButton", true) }
            if v === window.contentView { break }
            view = v.superview
        }
        let screen = window.convertPoint(toScreen: point)
        var node: AnyObject? = window.contentView?.accessibilityHitTest(screen) as AnyObject?
        var first: String?
        for _ in 0..<5 {
            guard let n = node else { break }
            let role: NSAccessibility.Role? = n.accessibilityRole?() ?? nil
            if first == nil { first = role?.rawValue }
            if let role, Self.clickable.contains(role) { return (role.rawValue, true) }
            node = (n.accessibilityParent?() ?? nil) as AnyObject?
        }
        return (first ?? "none", false)
    }

    private var observers: [NSObjectProtocol] = []

    /// Turning the setting on can happen in `TangentMacApp.init`, before `NSApp` exists
    /// (PREF-07): installing then waits until the app has finished launching.
    private func install() {
        guard monitor == nil, observers.isEmpty else { return }
        let center = NotificationCenter.default
        // Windows made later (and the first ones, when they appear) need mouse-moved events too.
        observers.append(center.addObserver(forName: NSWindow.didBecomeKeyNotification, object: nil, queue: .main) { [weak self] n in
            let id = (n.object as? NSWindow).map(ObjectIdentifier.init)
            MainActor.assumeIsolated {
                guard let self, self.enabled, let id else { return }
                NSApp?.windows.first { ObjectIdentifier($0) == id }?.acceptsMouseMovedEvents = true
            }
        })
        guard NSApp != nil else {
            observers.append(center.addObserver(forName: NSApplication.didFinishLaunchingNotification, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { if let self, self.enabled { self.startMonitor() } }
            })
            return
        }
        startMonitor()
    }

    private func startMonitor() {
        guard monitor == nil, let app = NSApp else { return }
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.mouseMoved]) { [weak self] event in
            MainActor.assumeIsolated {
                guard let self, self.enabled, let window = event.window else { return }
                let hand = self.check(window, at: event.locationInWindow).hand
                if hand { NSCursor.pointingHand.set(); self.showing = true } else if self.showing { NSCursor.arrow.set(); self.showing = false }
            }
            return event
        }
        for w in app.windows { w.acceptsMouseMovedEvents = true }
    }

    private func remove() {
        if let monitor { NSEvent.removeMonitor(monitor) }
        monitor = nil
        observers.forEach(NotificationCenter.default.removeObserver)
        observers = []
        if showing { NSCursor.arrow.set(); showing = false }
    }
}
#endif
