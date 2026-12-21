#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Readouts for the desktop look pass round 3.
/// Points are window points from the top left, as `selfshot` captures measure them. Pointer
/// events are in-app NSEvents handed to the window's own views: the real cursor never moves and
/// the app is never activated.
///
///     r3 composer                   the composer's description: how far it runs past the card
///                                   and whether the "more below" fade shows
///     r3 spell <editor> focus|blur  focuses (or leaves) a Markdown editor in its own window and
///                                   reads whether spell check runs there (e.g. document-body)
///     r3 hover <x> <y> <lx> <ly> <sx> <sy>
///                                   hovers (x, y), then leaves to (lx, ly); samples the colour at
///                                   (sx, sy) at rest, hovered, and 0, 60, 120 and 400 ms after
///                                   leaving: a page row's hover fill and its 150 ms fade
///     r3 settings-list              the settings section list: the selected entry's frame and the
///                                   list's visible frame, and whether the entry is fully in view
extension Automation {
    func lookRound3Verb(_ command: String, _ arg: String) async -> String? {
        guard command == "r3" else { return nil }
        let words = arg.split(separator: " ").map(String.init)
        guard let verb = words.first else { return "error usage: r3 composer|spell|hover|settings-list" }
        switch verb {
        case "composer":
            guard app.newIssue != nil else { return "error no composer" }
            guard let tv = MarkdownEditorController.named("new-description")?.view, let sv = tv.enclosingScrollView else { return "error no description editor" }
            let visible = sv.contentView.bounds.height
            let below = tv.frame.height - sv.contentView.bounds.maxY
            return String(format: "editor=%.0f visible=%.0f below=%.0f fade=%@", tv.frame.height, visible, below, tv.frame.height > 321 && below > 2 ? "shown" : "none")
        case "spell":
            guard words.count == 3, let tv = MarkdownEditorController.named(words[1])?.view as? NSTextView, let window = tv.window else {
                return "error usage: r3 spell <editor> focus|blur (an editor on screen)"
            }
            let before = tv.isContinuousSpellCheckingEnabled
            if words[2] == "focus" {
                window.makeFirstResponder(tv)
                tv.setSelectedRange(NSRange(location: 0, length: 0))
            } else {
                window.makeFirstResponder(nil)
            }
            try? await Task.sleep(for: .milliseconds(600))
            return "before=\(before) after=\(tv.isContinuousSpellCheckingEnabled) firstResponder=\(window.firstResponder === tv) active=\(NSApp.isActive)"
        case "hover":
            let n = words.dropFirst().compactMap { Double($0) }
            guard n.count == 6, let window = Self.mainWindow, let root = window.contentView?.superview ?? window.contentView else {
                return "error usage: r3 hover <x> <y> <leave x> <leave y> <sample x> <sample y>"
            }
            let h = window.contentView?.bounds.height ?? 0
            func point(_ x: Double, _ y: Double) -> NSPoint { NSPoint(x: x, y: h - y) }
            func move(_ p: NSPoint) -> String {
                let hit = Self.pointerHit(p, in: window)
                var owner = hit
                while let v = owner, !v.trackingAreas.contains(where: { ($0.options.contains(.mouseMoved) || $0.options.contains(.mouseEnteredAndExited)) && ($0.options.contains(.inVisibleRect) ? v.visibleRect : $0.rect).contains(v.convert(p, from: nil)) }) {
                    owner = v.superview
                }
                guard let owner, let e = NSEvent.mouseEvent(with: .mouseMoved, location: p, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                                                            windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 0, pressure: 0) else { return "none" }
                owner.mouseMoved(with: e)
                // SwiftUI rows take their hover from the window's tracking, which an in-app event
                // can't reach; page rows also follow the debug pointer (`PageRow`).
                DebugPointer.shared.point = CGPoint(x: p.x, y: h - p.y)
                return Self.className(owner)
            }
            func sample() -> String {
                let s = point(n[4], n[5])
                let r = NSRect(x: s.x, y: s.y, width: 1, height: 1)
                guard let rep = root.bitmapImageRepForCachingDisplay(in: root.bounds) else { return "?" }
                root.cacheDisplay(in: root.bounds, to: rep)
                let scale = CGFloat(rep.pixelsWide) / root.bounds.width
                guard let c = rep.colorAt(x: Int(r.minX * scale), y: Int((root.bounds.height - r.minY) * scale) - 1)?.usingColorSpace(.sRGB) else { return "?" }
                return String(format: "#%02X%02X%02X", Int(c.redComponent * 255), Int(c.greenComponent * 255), Int(c.blueComponent * 255))
            }
            InAppPointer.driving = true
            defer { InAppPointer.driving = false }
            let rest = sample()
            let owner = move(point(n[0], n[1]))
            try? await Task.sleep(for: .milliseconds(300))
            let hovered = sample()
            _ = move(point(n[2], n[3]))
            var after: [String] = []
            var last = 0
            for t in [0, 60, 120, 400] {
                if t > last { try? await Task.sleep(for: .milliseconds(t - last)) }
                last = t
                after.append("\(t)ms=\(sample())")
            }
            return "owner=\(owner) rest=\(rest) hover=\(hovered) " + after.joined(separator: " ")
        case "settings-list":
            guard case .settings(let page) = app.destination else { return "error open Settings first" }
            guard let window = Self.mainWindow, let root = window.contentView else { return "error no window" }
            // The section list is the scroll view at the window's left edge.
            var lists: [NSScrollView] = []
            func walk(_ v: NSView) {
                if let sv = v as? NSScrollView, sv.convert(sv.bounds, to: nil).minX < 40, sv.frame.width < 300 { lists.append(sv) }
                v.subviews.forEach(walk)
            }
            walk(root)
            guard let sv = lists.max(by: { $0.frame.height < $1.frame.height }) else { return "error no section list" }
            let visible = sv.convert(sv.bounds, to: nil)
            let offset = sv.contentView.bounds.origin.y
            return String(format: "page=%@ list=y%.0f-%.0f scrolled=%.0f", "\(page)", root.bounds.height - visible.maxY, root.bounds.height - visible.minY, offset)
        default:
            return "error usage: r3 composer|spell|hover|settings-list"
        }
    }

    static var mainWindow: NSWindow? {
        NSApp.windows.filter { $0.isVisible && $0.contentView != nil && $0.level == .normal }.max { $0.frame.width * $0.frame.height < $1.frame.width * $1.frame.height }
    }
}
#endif
