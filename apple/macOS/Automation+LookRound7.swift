#if DEBUG
import AppKit
import Foundation
import ObjectiveC
import SwiftUI
import TangentKit

/// Readouts for the desktop look pass round 7:
/// one drawn switch, its accessibility everywhere, disabled row ink. Points are window points
/// from the top left, as `selfshot` captures measure them. Nothing here moves the real pointer,
/// activates the app, takes focus from another app or touches the clipboard: key presses are
/// `NSEvent`s handed to Tangent's own window, the pointer is the in-app `DebugPointer`.
///
///     r7 ax [all]          every switch in the main window's accessibility tree (popovers and
///                          sheets too with `all`): role, label, value, enabled, hint, frame;
///                          then counts: unlabelled, doubled ("X, X"), echoed (a text element on
///                          the switch's own row that reads the switch's label again: read
///                          twice), stacked (two switch elements at one place) and the system
///                          switches (NSSwitch) still in the window
///     r7 gallery on|off    a card of switches over the page: each size (mini, small, regular),
///                          off and on, enabled and disabled, with a visible label, as the
///                          system draws it (NSSwitch) and as `.tangentSwitch` draws it, side by
///                          side at fixed places (`r7 gallery-cells` lists them)
///     r7 gallery-cells     the gallery's cells: name and window rect, for pixel comparison
///     r7 hover <x> <y>|off the in-app pointer over a window point (`DebugPointer`, and a
///                          mouse-moved event to the view tracking it there), or away
///     r7 tracking          tracking areas on the system switches in the window (does the
///                          system switch react to the pointer at all)
///     r7 keyboard on|off   full keyboard access for this app only (its argument domain), as
///                          the system setting gives it: Tab then reaches switches
///     r7 tab <n> [back] [host] [select]
///                          presses Tab (⇧Tab) n times in the window (`host`: from the window's
///                          content, as after a click in it; `select`: the window's own
///                          next-key-view step instead of the key); after each, the element
///                          with keyboard focus (role and label) and the first responder
///     r7 focus <label>     gives keyboard focus to the switch whose row reads <label>
///     r7 space             presses Space in the window; the focused switch's value before
///                          and after
///     r7 force-active on|off  Tangent's drawn switches take the active window's look (the
///                          accent "on" track, the focus ring) without activating the app
///     r7 lines [x…]        colour changes down the window's top 140 pt at each x (236: the
///                          section list, 800: the page bar): where each hairline sits
extension Automation {
    static func r7hex(_ c: NSColor) -> String {
        guard let s = c.usingColorSpace(.sRGB) else { return "?" }
        return String(format: "#%02X%02X%02X", Int((s.redComponent * 255).rounded()), Int((s.greenComponent * 255).rounded()), Int((s.blueComponent * 255).rounded()))
    }

    func lookRound7Verb(_ command: String, _ arg: String) async -> String? {
        guard command == "r7" else { return nil }
        guard let window = Self.mainWindow else { return "error no window" }
        let words = arg.split(separator: " ").map(String.init)
        func top(_ screen: NSRect) -> NSRect {
            let r = window.convertFromScreen(screen)
            return NSRect(x: r.minX, y: window.frame.height - r.maxY, width: r.width, height: r.height)
        }
        func fmt(_ r: NSRect) -> String { String(format: "x%.1f y%.1f %.1fx%.1f", r.minX, r.minY, r.width, r.height) }
        func get(_ o: NSObject, _ key: String) -> Any? { o.responds(to: NSSelectorFromString(key)) ? o.value(forKey: key) : nil }
        func axOn() async {
            for flag in ["AXEnhancedUserInterface", "AXManualAccessibility"] {
                NSApp.accessibilitySetValue(true, forAttribute: NSAccessibility.Attribute(rawValue: flag))
            }
            _ = window.accessibilityChildren()
            try? await Task.sleep(for: .milliseconds(500))
        }
        func isSwitch(_ e: NSObject) -> Bool {
            let s = get(e, "accessibilitySubrole") as? String
            return s == NSAccessibility.Subrole.switch.rawValue || s == NSAccessibility.Subrole.toggle.rawValue
        }
        func describe(_ e: NSObject) -> String {
            let role = get(e, "accessibilityRole") as? String ?? "?"
            let sub = get(e, "accessibilitySubrole") as? String ?? "-"
            let label = get(e, "accessibilityLabel") as? String ?? ""
            return "\(role)/\(sub) \"\(label)\""
        }
        func value(_ e: NSObject) -> String {
            let v = get(e, "accessibilityValue")
            return (v as? NSNumber).map { $0.boolValue ? "on" : "off" } ?? (v.map { "\($0)" } ?? "nil")
        }
        /// Every element under `roots`, through accessibility children only.
        func elements(_ roots: [Any]) -> [NSObject] {
            var out: [NSObject] = []
            var visited = Set<ObjectIdentifier>()
            func walk(_ any: Any, _ depth: Int) {
                guard depth < 80, out.count < 20000, let e = any as? NSObject, visited.insert(ObjectIdentifier(e)).inserted else { return }
                out.append(e)
                for c in get(e, "accessibilityChildren") as? [Any] ?? [] { walk(c, depth + 1) }
            }
            roots.forEach { walk($0, 0) }
            return out
        }
        func focused(_ all: [NSObject]) -> NSObject? {
            all.first { (get($0, "isAccessibilityFocused") as? Bool) == true && isSwitch($0) }
                ?? all.first { (get($0, "isAccessibilityFocused") as? Bool) == true && (get($0, "accessibilityRole") as? String) != "AXWindow" }
        }
        func keyPress(_ chars: String, _ code: UInt16, shift: Bool = false) {
            for type in [NSEvent.EventType.keyDown, .keyUp] {
                guard let e = NSEvent.keyEvent(with: type, location: .zero, modifierFlags: shift ? [.shift] : [], timestamp: ProcessInfo.processInfo.systemUptime,
                                               windowNumber: window.windowNumber, context: nil, characters: chars, charactersIgnoringModifiers: chars,
                                               isARepeat: false, keyCode: code) else { continue }
                window.sendEvent(e)
            }
        }

        switch words.first ?? "" {
        case "ax":
            await axOn()
            var roots: [Any] = [window]
            if words.dropFirst().first == "all" {
                roots += NSApp.windows.filter { $0 !== window && $0.isVisible && $0.contentView != nil }
            }
            let all = elements(roots)
            var texts: [(String, NSRect)] = []
            for e in all where (get(e, "accessibilityRole") as? String) == NSAccessibility.Role.staticText.rawValue {
                let r = (get(e, "accessibilityFrame") as? NSValue)?.rectValue ?? .zero
                for k in ["accessibilityLabel", "accessibilityValue"] { if let t = get(e, k) as? String, !t.isEmpty { texts.append((t, r)) } }
            }
            var out: [String] = []
            var switches = 0, unlabelled = 0, doubled = 0, echoed: [String] = [], frames: [NSRect] = [], stacked = 0
            for e in all where isSwitch(e) {
                switches += 1
                let label = get(e, "accessibilityLabel") as? String ?? ""
                let hint = get(e, "accessibilityHelp") as? String ?? ""
                let enabled = get(e, "isAccessibilityEnabled") as? Bool ?? true
                let r = (get(e, "accessibilityFrame") as? NSValue)?.rectValue ?? .zero
                if label.isEmpty { unlabelled += 1 }
                let parts = label.components(separatedBy: ", ")
                if parts.count >= 2, parts[0] == parts[1] { doubled += 1 }
                // A text element on the switch's own row (overlapping it vertically) that reads
                // the switch's label again: the row is read twice.
                if !label.isEmpty, texts.contains(where: { $0.0 == label && $0.1.maxY > r.minY - 14 && $0.1.minY < r.maxY + 14 }) { echoed.append(label) }
                if frames.contains(where: { $0.intersection(r).width > r.width / 2 && $0.intersection(r).height > r.height / 2 }) { stacked += 1 }
                frames.append(r)
                out.append("[\(describe(e))] value=\(value(e)) enabled=\(enabled)\(hint.isEmpty ? "" : " hint=\"\(hint)\"") \(fmt(top(r)))")
            }
            var nsSwitches = 0
            func views(_ v: NSView) { if v is NSSwitch, !v.isHiddenOrHasHiddenAncestor { nsSwitches += 1 }; v.subviews.forEach(views) }
            if let root = window.contentView?.superview ?? window.contentView { views(root) }
            return "switches=\(switches) unlabelled=\(unlabelled) doubled=\(doubled) echoed=\(echoed.count)\(echoed.isEmpty ? "" : " [" + echoed.joined(separator: "|") + "]") stacked=\(stacked) nsswitch=\(nsSwitches) (of \(all.count) elements)\n" + out.joined(separator: "\n")
        case "gallery":
            R7Gallery.shown = words.dropFirst().first != "off"
            try? await Task.sleep(for: .milliseconds(600))
            return R7Gallery.shown ? "ok \(Int(R7Gallery.size.width))x\(Int(R7Gallery.size.height)) at x\(Int(R7Gallery.origin.x)) y\(Int(R7Gallery.origin.y))" : "ok off"
        case "force-active":
            // Tangent's drawn switches take the active window's look (the accent "on" track and
            // the focus ring) without the app being activated. The system's own switch keeps
            // its inactive look: it follows the window server's key state, which only
            // activating the app changes.
            SwitchDebug.shared.forceActive = words.dropFirst().first != "off"
            try? await Task.sleep(for: .milliseconds(400))
            return "ok forceActive=\(SwitchDebug.shared.forceActive) accent=\(Self.r7hex(.controlAccentColor)) focus=\(Self.r7hex(.keyboardFocusIndicatorColor))"
        case "gallery-cells":
            return R7Gallery.cells.map { "\($0.name) \(fmt(NSRect(x: R7Gallery.origin.x + $0.rect.minX, y: R7Gallery.origin.y + $0.rect.minY, width: $0.rect.width, height: $0.rect.height)))" }.joined(separator: "\n")
        case "hover":
            let h = window.contentView?.bounds.height ?? 0
            if words.dropFirst().first == "off" {
                DebugPointer.shared.point = nil
                return "ok off"
            }
            let n = words.dropFirst().compactMap { Double($0) }
            guard n.count == 2 else { return "error usage: r7 hover <x> <y>|off" }
            let p = NSPoint(x: n[0], y: h - n[1])
            var owner = Self.pointerHit(p, in: window)
            while let v = owner, !v.trackingAreas.contains(where: { ($0.options.contains(.mouseMoved) || $0.options.contains(.mouseEnteredAndExited)) && ($0.options.contains(.inVisibleRect) ? v.visibleRect : $0.rect).contains(v.convert(p, from: nil)) }) {
                owner = v.superview
            }
            if let owner, let e = NSEvent.mouseEvent(with: .mouseMoved, location: p, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                                                     windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 0, pressure: 0) {
                owner.mouseMoved(with: e)
            }
            DebugPointer.shared.point = CGPoint(x: n[0], y: n[1])
            try? await Task.sleep(for: .milliseconds(300))
            return "ok owner=\(Self.className(owner))"
        case "tracking":
            var out: [String] = []
            func views(_ v: NSView) {
                if let s = v as? NSSwitch, !s.isHiddenOrHasHiddenAncestor {
                    let r = top(window.convertToScreen(s.convert(s.bounds, to: nil)))
                    out.append("NSSwitch \(fmt(r)) trackingAreas=\(s.trackingAreas.count) focusRing=\(s.focusRingType.rawValue) acceptsFirstResponder=\(s.acceptsFirstResponder) canBecomeKeyView=\(s.canBecomeKeyView)")
                }
                v.subviews.forEach(views)
            }
            if let root = window.contentView?.superview ?? window.contentView { views(root) }
            return out.isEmpty ? "no NSSwitch in the window" : out.joined(separator: "\n")
        case "keyboard":
            // The system setting (Keyboard navigation) for this app only: the argument domain
            // outranks the global one and lives as long as the process.
            let on = words.dropFirst().first != "off"
            var domain = UserDefaults.standard.volatileDomain(forName: UserDefaults.argumentDomain)
            domain["AppleKeyboardUIMode"] = on ? 2 : 0
            UserDefaults.standard.setVolatileDomain(domain, forName: UserDefaults.argumentDomain)
            // AppKit reads the setting from the global domain only; this process answers for
            // itself instead (nothing outside Tangent changes).
            R7Keyboard.on = on
            R7Keyboard.install()
            KeyboardNavigation.shared.refresh()
            NotificationCenter.default.post(name: NSNotification.Name("NSFullKeyboardAccessDidChangeNotification"), object: nil)
            window.recalculateKeyViewLoop()
            try? await Task.sleep(for: .milliseconds(300))
            return "ok fullKeyboardAccess=\(NSApp.isFullKeyboardAccessEnabled)"
        case "tab":
            let n = words.count > 1 ? Int(words[1]) ?? 1 : 1
            let back = words.contains("back")
            await axOn()
            var out: [String] = []
            if words.contains("host"), let host = window.contentView {
                SwitchDebug.shared.focused = nil
                // Start where a click in the window would leave keyboard focus: in its content.
                _ = window.makeFirstResponder(host)
            }
            for i in 1...max(1, n) {
                if words.contains("select") {
                    if back { window.selectPreviousKeyView(nil) } else { window.selectNextKeyView(nil) }
                } else {
                    keyPress("\t", 48, shift: back)
                }
                try? await Task.sleep(for: .milliseconds(250))
                let f = focused(elements([window]))
                let fr = window.firstResponder.map { String(describing: type(of: $0)) } ?? "none"
                out.append("\(i): switch=\(SwitchDebug.shared.focused ?? "none") ax=\(f.map { describe($0) + " value=" + value($0) } ?? "none") responder=\(fr.prefix(40))")
            }
            return out.joined(separator: "\n")
        case "focus":
            let label = words.dropFirst().joined(separator: " ")
            SwitchDebug.shared.focusRequest = label
            try? await Task.sleep(for: .milliseconds(400))
            return "focused switch \(SwitchDebug.shared.focused ?? "none")"
        case "space":
            let before = SwitchDebug.shared.focused ?? "none"
            keyPress(" ", 49)
            try? await Task.sleep(for: .milliseconds(600))
            return "focused switch \(before) -> \(SwitchDebug.shared.focused ?? "none")"
        case "lines":
            // Hairlines are one device pixel of the separator colour; read them from a capture
            // of the window at x 150 (the list) and x 800 (the page bar).
            guard let root = window.contentView?.superview ?? window.contentView,
                  let rep = root.bitmapImageRepForCachingDisplay(in: root.bounds) else { return "error no window" }
            root.cacheDisplay(in: root.bounds, to: rep)
            let scale = CGFloat(rep.pixelsWide) / root.bounds.width
            func column(_ x: CGFloat) -> String {
                var rows: [String] = []
                var last: (r: Int, g: Int, b: Int)?
                for py in 0..<Int(140 * scale) {
                    guard let c = rep.colorAt(x: Int(x * scale), y: py)?.usingColorSpace(.sRGB) else { continue }
                    let now = (Int(c.redComponent * 255), Int(c.greenComponent * 255), Int(c.blueComponent * 255))
                    if let l = last, l != now { rows.append(String(format: "y%.1f #%02X%02X%02X", CGFloat(py) / scale, now.0, now.1, now.2)) }
                    last = now
                }
                return rows.joined(separator: " ")
            }
            let xs = words.dropFirst().compactMap { Double($0) }
            return (xs.isEmpty ? [236, 800] : xs).map { "x\(Int($0)): " + column(CGFloat($0)) }.joined(separator: "\n")
        default:
            return "error usage: r7 ax [all]|gallery on|off|gallery-cells|hover <x> <y>|off|tracking|keyboard on|off|tab <n> [back]|space|lines"
        }
    }
}

@MainActor @Observable final class R7GalleryState {
    static let shared = R7GalleryState()
    var shown = false
}

/// Where the gallery hangs: over the main window's content (TangentMacApp.swift).
struct R7GalleryHost: View {
    var body: some View {
        if R7GalleryState.shared.shown {
            R7Gallery().padding(.leading, R7Gallery.origin.x).padding(.top, R7Gallery.origin.y)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading).ignoresSafeArea()
        }
    }
}

/// Full keyboard access for this process only (`r7 keyboard on`): `NSApplication`'s answer
/// is replaced in DEBUG builds, as the system setting would give it.
@MainActor enum R7Keyboard {
    static var on = false
    private static var installed = false
    static func install() {
        guard !installed else { return }
        installed = true
        let sel = NSSelectorFromString("isFullKeyboardAccessEnabled")
        guard let m = class_getInstanceMethod(NSApplication.self, sel) else { return }
        let original = method_getImplementation(m)
        typealias Fn = @convention(c) (AnyObject, Selector) -> Bool
        let call = unsafeBitCast(original, to: Fn.self)
        let block: @convention(block) (AnyObject) -> Bool = { obj in
            MainActor.assumeIsolated { R7Keyboard.on } || call(obj, sel)
        }
        method_setImplementation(m, imp_implementationWithBlock(block))
    }
}

/// The switch gallery (`r7 gallery`): every size and state, the system's switch beside
/// Tangent's, at fixed places on a settings card.
struct R7Gallery: View {
    /// Shown over the window's content (`R7GalleryHost`), its top left at `origin`.
    @MainActor static var shown: Bool {
        get { R7GalleryState.shared.shown }
        set { R7GalleryState.shared.shown = newValue }
    }
    static let origin = CGPoint(x: 300, y: 100)
    static let cellSize = CGSize(width: 96, height: 34)
    static let sizes: [(String, ControlSize)] = [("mini", .mini), ("small", .small), ("regular", .regular)]
    static let states: [(String, Bool, Bool)] = [("off", false, true), ("on", true, true), ("off-disabled", false, false), ("on-disabled", true, false)]
    /// Rows: each size × state; columns: system, tangent. Then a labelled row.
    static var size: CGSize { CGSize(width: 24 + 110 + 2 * cellSize.width + 24, height: 24 + 20 + CGFloat(sizes.count * states.count + 1) * cellSize.height + 24) }
    static var cells: [(name: String, rect: CGRect)] {
        var out: [(String, CGRect)] = []
        var row = 0
        for (s, _) in sizes {
            for (st, _, _) in states {
                for (c, col) in ["system", "tangent"].enumerated() {
                    out.append(("\(s)-\(st)-\(col)", CGRect(x: 24 + 110 + CGFloat(c) * cellSize.width, y: 24 + 20 + CGFloat(row) * cellSize.height, width: cellSize.width, height: cellSize.height)))
                }
                row += 1
            }
        }
        for (c, col) in ["system", "tangent"].enumerated() {
            out.append(("small-labelled-\(col)", CGRect(x: 24 + 110 + CGFloat(c) * cellSize.width, y: 24 + 20 + CGFloat(row) * cellSize.height, width: cellSize.width, height: cellSize.height)))
        }
        return out
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 0) {
                Text("").frame(width: 110, alignment: .leading)
                Text("System").frame(width: Self.cellSize.width, alignment: .leading)
                Text("Tangent").frame(width: Self.cellSize.width, alignment: .leading)
            }
            .font(.inter(11, .medium)).foregroundStyle(Color.cText3).frame(height: 20)
            ForEach(Self.sizes, id: \.0) { s in
                ForEach(Self.states, id: \.0) { st in
                    HStack(spacing: 0) {
                        Text("\(s.0) \(st.0)").font(.inter(11)).foregroundStyle(Color.cText3).frame(width: 110, alignment: .leading)
                        cell { Toggle("System \(s.0) \(st.0)", isOn: .constant(st.1)).labelsHidden().toggleStyle(.switch) }
                            .controlSize(s.1).disabled(!st.2)
                        cell { Toggle("Tangent \(s.0) \(st.0)", isOn: .constant(st.1)).labelsHidden().toggleStyle(.tangentSwitch) }
                            .controlSize(s.1).disabled(!st.2)
                    }
                    .frame(height: Self.cellSize.height)
                }
            }
            HStack(spacing: 0) {
                Text("small labelled").font(.inter(11)).foregroundStyle(Color.cText3).frame(width: 110, alignment: .leading)
                cell { Toggle("Label", isOn: .constant(true)).toggleStyle(.switch).font(.inter(13)) }.controlSize(.small)
                cell { Toggle("Label", isOn: .constant(true)).toggleStyle(.tangentSwitch).font(.inter(13)) }.controlSize(.small)
            }
            .frame(height: Self.cellSize.height)
        }
        .padding(24)
        .frame(width: Self.size.width, height: Self.size.height, alignment: .topLeading)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func cell<C: View>(@ViewBuilder _ c: () -> C) -> some View {
        HStack(spacing: 0) { c(); Spacer(minLength: 0) }
            .padding(.leading, 8)
            .frame(width: Self.cellSize.width, height: Self.cellSize.height, alignment: .leading)
    }
}
#endif
