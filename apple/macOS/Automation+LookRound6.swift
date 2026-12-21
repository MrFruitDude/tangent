#if DEBUG
import AppKit
import Foundation
import SwiftUI
import TangentKit

/// Readouts for the desktop look pass round 6.
/// Points are window points from the top left, as `selfshot` captures measure them. Nothing here
/// moves the pointer, activates the app or touches the clipboard.
///
///     r6 ax-switches        every switch VoiceOver reaches: the window's accessibility tree
///                           walked through accessibility children only (as an assistive app
///                           walks it; round 5's `r5 switches` also followed plain subviews),
///                           with role, label, value, enabled and frame, then a count of switch
///                           elements, of unlabelled or doubled ("X, X") labels, and of labels
///                           also read as a text element of their own (echoed: read twice)
///     r6 ax-roles           the same walk, counted by role (to see what else a page shows)
///     r6 hit <x> <y>        the element VoiceOver finds under a window point
///     r6 press <label>      presses the switch with that label through accessibility (as
///                           VoiceOver does, never a click) and reads its value before and after
extension Automation {
    func lookRound6Verb(_ command: String, _ arg: String) async -> String? {
        guard command == "r6" else { return nil }
        guard let window = Self.mainWindow else { return "error no window" }
        func top(_ screen: NSRect) -> NSRect {
            let r = window.convertFromScreen(screen)
            return NSRect(x: r.minX, y: window.frame.height - r.maxY, width: r.width, height: r.height)
        }
        func fmt(_ r: NSRect) -> String { String(format: "x%.1f y%.1f %.1fx%.1f", r.minX, r.minY, r.width, r.height) }
        switch arg.split(separator: " ").first.map(String.init) ?? "" {
        case "ax-switches", "ax-roles":
            for flag in ["AXEnhancedUserInterface", "AXManualAccessibility"] {
                NSApp.accessibilitySetValue(true, forAttribute: NSAccessibility.Attribute(rawValue: flag))
            }
            _ = window.accessibilityChildren()
            try? await Task.sleep(for: .milliseconds(600))
            func get(_ o: NSObject, _ key: String) -> Any? { o.responds(to: NSSelectorFromString(key)) ? o.value(forKey: key) : nil }
            var out: [String] = []
            var roles: [String: Int] = [:]
            var seen = 0, switches = 0, unlabelled = 0, doubled = 0
            var texts: Set<String> = [], labels: [String] = []
            var visited = Set<ObjectIdentifier>()
            func walk(_ any: Any, _ depth: Int) {
                guard depth < 80, seen < 20000, let e = any as? NSObject, visited.insert(ObjectIdentifier(e)).inserted else { return }
                seen += 1
                let role = get(e, "accessibilityRole") as? String ?? "?"
                let subrole = get(e, "accessibilitySubrole") as? String
                roles[role + (subrole.map { "/" + $0 } ?? ""), default: 0] += 1
                if role == NSAccessibility.Role.staticText.rawValue {
                    for k in ["accessibilityLabel", "accessibilityValue"] { if let t = get(e, k) as? String, !t.isEmpty { texts.insert(t) } }
                }
                if subrole == NSAccessibility.Subrole.switch.rawValue || subrole == NSAccessibility.Subrole.toggle.rawValue {
                    switches += 1
                    let label = get(e, "accessibilityLabel") as? String ?? ""
                    let value = get(e, "accessibilityValue")
                    let on = (value as? NSNumber).map { $0.boolValue ? "on" : "off" } ?? (value.map { "\($0)" } ?? "nil")
                    let enabled = get(e, "isAccessibilityEnabled") as? Bool ?? true
                    if label.isEmpty { unlabelled += 1 } else { labels.append(label) }
                    let parts = label.components(separatedBy: ", ")
                    if parts.count == 2, parts[0] == parts[1] { doubled += 1 }
                    let r = (get(e, "accessibilityFrame") as? NSValue)?.rectValue ?? .zero
                    // What VoiceOver lands on under the pointer at the switch's centre: the same
                    // element, or another (the system switch's own unlabelled one).
                    let hit = window.accessibilityHitTest(NSPoint(x: r.midX, y: r.midY)) as? NSObject
                    let hitText = hit.map { h -> String in
                        if h === e { return "self" }
                        return "\(get(h, "accessibilityRole") as? String ?? "?")/\(get(h, "accessibilitySubrole") as? String ?? "-") \"\(get(h, "accessibilityLabel") as? String ?? "")\""
                    } ?? "none"
                    out.append("[\(role)/\(subrole ?? "-")] label=\"\(label)\" value=\(on) enabled=\(enabled) \(fmt(top(r))) hit=\(hitText)")
                }
                for c in get(e, "accessibilityChildren") as? [Any] ?? [] { walk(c, depth + 1) }
            }
            walk(window, 0)
            // System switches in the window that answer as accessibility elements of their own.
            var nsSwitches: [String] = []
            func views(_ v: NSView) {
                if let s = v as? NSSwitch, !s.isHiddenOrHasHiddenAncestor {
                    let parent = (s.accessibilityParent() as? NSObject).flatMap { get($0, "accessibilityRole") as? String } ?? "none"
                    nsSwitches.append("element=\(s.isAccessibilityElement()) parent=\(parent) label=\"\(s.accessibilityLabel() ?? "")\"")
                }
                v.subviews.forEach(views)
            }
            if let root = window.contentView { views(root) }
            out.append("NSSwitch views: \(nsSwitches.count)" + (nsSwitches.isEmpty ? "" : " — " + Set(nsSwitches).sorted().joined(separator: "; ")))
            if arg.hasPrefix("ax-roles") {
                return roles.sorted { $0.key < $1.key }.map { "\($0.key)=\($0.value)" }.joined(separator: " ")
            }
            // A label VoiceOver also reads as a text element on its own: the row read twice.
            let echoed = labels.filter { texts.contains($0) }
            return "switches=\(switches) unlabelled=\(unlabelled) doubled=\(doubled) echoed=\(echoed.count)\(echoed.isEmpty ? "" : " " + echoed.joined(separator: "|")) (of \(seen) elements)\n" + out.joined(separator: "\n")
        case "press":
            // Presses a switch through its accessibility element, as VoiceOver does (never a
            // click), and reads its value before and after.
            let label = arg.split(separator: " ").dropFirst().joined(separator: " ")
            guard !label.isEmpty else { return "error usage: r6 press <label>" }
            for flag in ["AXEnhancedUserInterface", "AXManualAccessibility"] {
                NSApp.accessibilitySetValue(true, forAttribute: NSAccessibility.Attribute(rawValue: flag))
            }
            _ = window.accessibilityChildren()
            try? await Task.sleep(for: .milliseconds(400))
            func get(_ o: NSObject, _ key: String) -> Any? { o.responds(to: NSSelectorFromString(key)) ? o.value(forKey: key) : nil }
            var visited = Set<ObjectIdentifier>()
            func find(_ any: Any, _ depth: Int) -> NSObject? {
                guard depth < 80, let e = any as? NSObject, visited.insert(ObjectIdentifier(e)).inserted else { return nil }
                if get(e, "accessibilitySubrole") as? String == NSAccessibility.Subrole.toggle.rawValue, get(e, "accessibilityLabel") as? String == label { return e }
                for c in get(e, "accessibilityChildren") as? [Any] ?? [] { if let f = find(c, depth + 1) { return f } }
                return nil
            }
            guard let e = find(window, 0) else { return "error no switch '\(label)'" }
            let before = "\(get(e, "accessibilityValue") ?? "nil")"
            let pressed = e.responds(to: #selector(NSAccessibilityElement.accessibilityPerformPress)) ? e.perform(#selector(NSAccessibilityElement.accessibilityPerformPress)) != nil : false
            try? await Task.sleep(for: .milliseconds(800))
            visited.removeAll()
            let after = find(window, 0).map { "\(get($0, "accessibilityValue") ?? "nil")" } ?? "gone"
            return "pressed=\(pressed) value \(before) -> \(after)"
        case "hit":
            // What VoiceOver finds under a window point (from the top left), as it does under
            // the pointer.
            let w = arg.split(separator: " ").dropFirst().compactMap { Double($0) }
            guard w.count == 2 else { return "error usage: r6 hit <x> <y>" }
            for flag in ["AXEnhancedUserInterface", "AXManualAccessibility"] {
                NSApp.accessibilitySetValue(true, forAttribute: NSAccessibility.Attribute(rawValue: flag))
            }
            _ = window.accessibilityChildren()
            try? await Task.sleep(for: .milliseconds(400))
            let p = window.convertPoint(toScreen: NSPoint(x: w[0], y: window.frame.height - w[1]))
            guard let h = window.accessibilityHitTest(p) as? NSObject else { return "none" }
            func get(_ k: String) -> String { (h.responds(to: NSSelectorFromString(k)) ? h.value(forKey: k) : nil).map { "\($0)" } ?? "" }
            return "\(get("accessibilityRole"))/\(get("accessibilitySubrole")) label=\"\(get("accessibilityLabel"))\" value=\(get("accessibilityValue")) \(type(of: h))"
        default:
            return "error usage: r6 ax-switches|ax-roles|hit <x> <y>|press <label>"
        }
    }
}
#endif
