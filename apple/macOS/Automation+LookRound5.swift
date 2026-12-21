#if DEBUG
import AppKit
import Foundation
import SwiftUI
import TangentKit

/// Readouts for the desktop look pass round 5.
/// Points are window points from the top left, as `selfshot` captures measure them. Nothing here
/// moves the pointer, activates the app or touches the clipboard.
///
///     r5 switches             every switch in the window, read through the window's own
///                             accessibility tree: role, label, value, enabled and frame
///     r5 text <words>         the static texts in the accessibility tree that contain <words>,
///                             with their frames (proves a notice is on screen)
///     r5 nsswitch             the system switch's frame for each control size, and every
///                             NSSwitch the window holds with its frame
///     r5 channel              Settings › Notifications: the open channel page, the server
///                             status the app holds, and how often the page's body ran and
///                             whether its last run had the status (the round 4 regression)
///     r5 wheel <x> <y> <dy>   a trackpad scroll of dy points (phased scroll events handed to
///                             the view under that window point; never posted to the system)
///     r5 settings-list        the section list's scroll and whether an entry is cut at its top
///                             (under the pinned back link) or its bottom
///     r5 settings-scroll <y>  scrolls the section list to y and lets it settle
extension Automation {
    func lookRound5Verb(_ command: String, _ arg: String) async -> String? {
        guard command == "r5" else { return nil }
        let words = arg.split(separator: " ").map(String.init)
        guard let verb = words.first else { return "error usage: r5 switches|text|tree|nsswitch|channel|wheel|settings-list|settings-scroll" }
        guard let window = Self.mainWindow else { return "error no window" }
        func top(_ screen: NSRect) -> NSRect {
            let r = window.convertFromScreen(screen)
            return NSRect(x: r.minX, y: window.frame.height - r.maxY, width: r.width, height: r.height)
        }
        func fmt(_ r: NSRect) -> String { String(format: "x%.1f y%.1f %.1fx%.1f", r.minX, r.minY, r.width, r.height) }
        switch verb {
        case "switches", "text", "tree":
            let needle = words.dropFirst().joined(separator: " ")
            // SwiftUI builds its accessibility elements once something reads them as an
            // assistive app would: flag the app as read that way, then give it a moment.
            for flag in ["AXEnhancedUserInterface", "AXManualAccessibility"] {
                NSApp.accessibilitySetValue(true, forAttribute: NSAccessibility.Attribute(rawValue: flag))
            }
            _ = window.contentView?.accessibilityAttributeValue(.children)
            try? await Task.sleep(for: .milliseconds(600))
            var out: [String] = []
            var seen = 0
            var visited = Set<ObjectIdentifier>()
            // Through Objective-C getters: NSView, NSAccessibilityElement and SwiftUI's own
            // elements all answer these, and Swift sees them under clashing names (as
            // Automation+Labels.swift's help-texts does).
            func get(_ o: NSObject, _ key: String) -> Any? { o.responds(to: NSSelectorFromString(key)) ? o.value(forKey: key) : nil }
            func frame(_ o: NSObject) -> NSRect { (get(o, "accessibilityFrame") as? NSValue)?.rectValue ?? .zero }
            func walk(_ any: Any, _ depth: Int) {
                guard depth < 80, seen < 20000, let e = any as? NSObject, visited.insert(ObjectIdentifier(e)).inserted else { return }
                seen += 1
                let role = NSAccessibility.Role(rawValue: get(e, "accessibilityRole") as? String ?? "?")
                let subrole = (get(e, "accessibilitySubrole") as? String).map { NSAccessibility.Subrole(rawValue: $0) }
                let label = get(e, "accessibilityLabel") as? String ?? ""
                let title = get(e, "accessibilityTitle") as? String ?? ""
                let value = get(e, "accessibilityValue")
                func attr(_ o: NSObject, _ k: NSAccessibility.Attribute) -> Any? { k == .enabled ? get(o, "isAccessibilityEnabled") : nil }
                func children(_ o: NSObject) -> [Any] { get(o, "accessibilityChildren") as? [Any] ?? [] }
                if verb == "tree" {
                    out.append(String(repeating: " ", count: depth) + "\(type(of: e)) \(role.rawValue) \"\(label.prefix(30))\" \"\(title.prefix(30))\"")
                } else if verb == "switches" {
                    if role == .checkBox || subrole == .switch || subrole == .toggle || label == "Switch" {
                        let on = (value as? NSNumber).map { $0.boolValue ? "on" : "off" } ?? (value.map { "\($0)" } ?? "nil")
                        let enabled = attr(e, .enabled) as? Bool ?? true
                        out.append("[\(role.rawValue)/\(subrole?.rawValue ?? "-")] label=\"\(label)\" title=\"\(title)\" value=\(on) enabled=\(enabled) \(fmt(top(frame(e))))")
                    }
                } else {
                    let text = [label, title, (value as? String) ?? ""].first { $0.contains(needle) }
                    if let text, role == .staticText || role == .group || role.rawValue == "?" {
                        out.append("[\(role.rawValue)] \"\(text.prefix(90))\" \(fmt(top(frame(e))))")
                    }
                }
                // Views the tree skips (containers SwiftUI hosts in) still lead to their subviews.
                var next = children(e)
                if let v = e as? NSView { next += v.subviews.filter { s in !next.contains { ($0 as AnyObject) === s } } }
                for c in next { walk(c, depth + 1) }
            }
            if let root = window.contentView?.superview ?? window.contentView { walk(root, 0) }
            if verb == "text", needle.isEmpty { return "error usage: r5 text <words>" }
            return out.isEmpty ? "none (\(seen) elements)" : "\(out.count) of \(seen) elements\n" + out.joined(separator: "\n")
        case "nsswitch":
            var parts: [String] = []
            // SwiftUI's own switch, hosted off screen, for each control size: its layout size
            // and the NSSwitch it draws with.
            for (name, size) in [("large", ControlSize.large), ("regular", .regular), ("small", .small), ("mini", .mini)] {
                let host = NSHostingView(rootView: Toggle("Measured switch", isOn: .constant(false)).labelsHidden().toggleStyle(.switch).controlSize(size))
                host.frame = NSRect(origin: .zero, size: host.fittingSize)
                host.layoutSubtreeIfNeeded()
                var inner = "none"
                func find(_ v: NSView) { if let s = v as? NSSwitch { inner = String(format: "%.1fx%.1f@%.1f,%.1f", s.frame.width, s.frame.height, s.frame.minX, s.frame.minY) }; v.subviews.forEach(find) }
                find(host)
                parts.append(String(format: "%@=%.1fx%.1f(switch %@)", name, host.fittingSize.width, host.fittingSize.height, inner))
            }
            var found: [String] = []
            var all = 0
            func views(_ v: NSView) {
                if v is NSSwitch { all += 1 }
                if let s = v as? NSSwitch, !s.isHidden {
                    let r = s.convert(s.bounds, to: nil)
                    found.append(String(format: "x%.1f y%.1f %.1fx%.1f size=%d enabled=%@", r.minX, window.frame.height - r.maxY, r.width, r.height,
                                        Int(s.controlSize.rawValue), s.isEnabled ? "true" : "false"))
                }
                v.subviews.forEach(views)
            }
            if let root = window.contentView?.superview ?? window.contentView { views(root) }
            return parts.joined(separator: " ") + " | NSSwitch views in the window: \(all), shown: " + (found.isEmpty ? "none" : found.joined(separator: "; "))
        case "settings-list":
            guard case .settings(let page) = app.destination else { return "error open Settings first" }
            guard let f = SettingsListFrames.latest else { return "error no section list" }
            let v = f.visible
            let cutTop = f.rows.filter { $0.value.minY < v.minY - 0.5 && $0.value.maxY > v.minY + 0.5 }.map(\.key).sorted()
            let cutBottom = f.rows.filter { $0.value.minY < v.maxY - 0.5 && $0.value.maxY > v.maxY + 0.5 }.map(\.key).sorted()
            let row = f.rows[SettingsSectionList.rowId(page)]
            return String(format: "page=%@ scrolled=%.1f visible=y%.1f-%.1f content=%.1f entry=%@ cut_top=%@ cut_bottom=%@",
                          "\(page)", v.minY, v.minY, v.maxY, f.contentHeight,
                          row.map { String(format: "y%.0f-%.0f", $0.minY, $0.maxY) } ?? "none",
                          cutTop.isEmpty ? "none" : cutTop.joined(separator: ","), cutBottom.isEmpty ? "none" : cutBottom.joined(separator: ","))
        case "channel":
            let ui = NotificationSettingsUI.shared
            return "page=\(ui.channel?.rawValue ?? "list") status=\(ui.status.map { "push:\($0.push)" } ?? "nil") error=\(ui.statusError ?? "none") renders=\(ChannelPageProbe.renders) last_render_saw_status=\(ChannelPageProbe.lastSawStatus)"
        case "settings-scroll":
            guard words.count == 2, let y = Double(words[1]) else { return "error usage: r5 settings-scroll <y>" }
            guard let scroll = SettingsListFrames.latest?.scrollTo else { return "error no section list" }
            scroll(CGFloat(y))
            try? await Task.sleep(for: .milliseconds(600))
            return "ok"
        case "wheel":
            // A trackpad scroll, as phased scroll events handed to the view under a window
            // point (never posted to the system): began, changes, ended.
            guard words.count == 4, let x = Double(words[1]), let y = Double(words[2]), let dy = Double(words[3]) else { return "error usage: r5 wheel <x> <y> <dy>" }
            guard let frame = window.contentView?.superview ?? window.contentView else { return "error no view" }
            let p = NSPoint(x: x, y: window.frame.height - y)
            guard let hit = frame.hitTest(frame.convert(p, from: nil)) else { return "error nothing at \(x),\(y)" }
            let screen = window.convertPoint(toScreen: p)
            let mainHeight = NSScreen.screens.first?.frame.height ?? 0
            let steps = 8
            for i in 0...(steps + 1) {
                let phase: Int64 = i == 0 ? 1 : i == steps + 1 ? 4 : 2
                let delta = (i == 0 || i == steps + 1) ? 0 : -dy / Double(steps)
                guard let cg = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 1, wheel1: Int32(delta.rounded()), wheel2: 0, wheel3: 0) else { return "error no event" }
                cg.location = CGPoint(x: screen.x, y: mainHeight - screen.y)
                cg.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
                cg.setIntegerValueField(.scrollWheelEventScrollPhase, value: phase)
                cg.setIntegerValueField(.scrollWheelEventPointDeltaAxis1, value: Int64(delta.rounded()))
                cg.setDoubleValueField(.scrollWheelEventFixedPtDeltaAxis1, value: delta)
                if let e = NSEvent(cgEvent: cg) { hit.scrollWheel(with: e) }
                try? await Task.sleep(for: .milliseconds(16))
            }
            try? await Task.sleep(for: .milliseconds(900))
            return "ok \(type(of: hit))"
        default:
            return "error usage: r5 switches|text|tree|nsswitch|channel|wheel|settings-list|settings-scroll"
        }
    }
}
#endif
