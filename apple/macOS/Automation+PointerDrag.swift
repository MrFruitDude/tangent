#if DEBUG
import AppKit
import Foundation
import ObjectiveC
import TangentKit

/// Pointer drags and modifier clicks made inside Tangent's own window (VIEW-56, VIEW-58,
/// PROJ-42). Nothing reaches the window server, the real cursor, other apps, the focus or the
/// clipboard.
///
/// A press, its moves and its release are real `NSEvent`s posted to the app's event queue
/// (`NSApp.postEvent`) for Tangent's window, so AppKit routes them to the view under the spot
/// as it routes a pointer's: an AppKit list starts its drag in `mouseDragged`, a SwiftUI
/// `.draggable` starts its own. When that view asks AppKit to begin a drag session, the
/// in-app drag takes over the window server's part instead (`InAppDrag`): it puts the dragged
/// items on a private pasteboard (never the general one) and, at every step of the pointer,
/// asks the view registered for drops under the spot what it would do (`draggingEntered`,
/// `draggingUpdated`), then drops (`performDragOperation`) where the pointer lets go. Those are
/// the calls AppKit makes on a real drag; the views answer with their own drop code.
///
///     pdrag group-list <group>|<onto group>        drag a list group header above another group's header
///     pdrag group-board <column>|<onto column>     drag a board column header onto another column
///     pdrag milestone <ID>|<milestone name>        drag an issue's list row onto a milestone in the
///                                                  project's sidebar (the Milestones rail)
///     pclick issue-action <app>|<key>             click an installed app’s issue action
///     pclick field <field>                          click a property in the open filter menu (opens its values)
///     pclick automation <question>|<answer>   select a starter answer or use starter|create
///     pclick filter <field>|<option title>[|opt|cmd]   click a value in the open filter menu, with ⌥ or ⌘ held
extension Automation {
    func pointerDragVerb(_ command: String, _ arg: String) async -> String? {
        switch command {
        case "drag-preview":
            let parts = arg.split(separator: " ", maxSplits: 1).map(String.init)
            guard parts.count == 2, let c = IssueTableView.Coordinator.latest, let table = c.table,
                  let row = c.rows.firstIndex(where: { if case .issue(let m) = $0 { return m.identifier == parts[0] }; return false })
            else { return "error issue not in list" }
            table.scrollRowToVisible(row)
            try? await Task.sleep(for: .milliseconds(150))
            guard let data = table.dragPreview(for: row)?.tiffRepresentation,
                  let png = NSBitmapImageRep(data: data)?.representation(using: .png, properties: [:])
            else { return "error no preview" }
            do { try png.write(to: URL(fileURLWithPath: parts[1])); return "ok" }
            catch { return "error could not save preview" }
        case "pdrag": return await pointerDrag(arg)
        case "bdrag": return await boardCardDrag(arg)
        case "pclick": return await pointerClick(arg)
        default: return nil
        }
    }

    /// `bdrag <ID>|<column>[|<fraction down>][|cmd][|hold=<png>]`: drags a card with real pointer
    /// events in Tangent's own window; `hold` photographs the window before letting go.
    private func boardCardDrag(_ arg: String) async -> String {
        let p = arg.split(separator: "|").map(String.init)
        guard p.count >= 2, let drag = BoardDrag.latest, let window = NSApp.windows.first(where: { $0.isVisible && $0.contentView != nil && $0.canBecomeMain }) else { return "error usage: bdrag <ID>|<column>" }
        let ws = app.workspace
        guard let issue = ws.issues.values.first(where: { ws.identifier($0).lowercased() == p[0].lowercased() }), let card = drag.cards[issue.id] else { return "error card not on screen" }
        guard let section = app.sections.first(where: { $0.title.lowercased() == p[1].lowercased() }), let zone = drag.zones.first(where: { $0.key.section == section.id }) else { return "error no column" }
        let height = window.contentView!.bounds.height
        func flip(_ q: CGPoint) -> NSPoint { NSPoint(x: q.x, y: height - q.y) }
        let from = CGPoint(x: card.frame.minX + 120, y: card.frame.minY + 14)
        let down = p.dropFirst(2).compactMap(Double.init).first ?? 0.3
        let to = CGPoint(x: zone.value.minX + 130, y: zone.value.minY + 60 + (zone.value.height - 60) * down)
        InAppPointer.driving = true
        defer { InAppPointer.driving = false }
        InAppDrag.post(.leftMouseDown, flip(from), window)
        for i in 1...16 {
            try? await Task.sleep(for: .milliseconds(25))
            let t = Double(i) / 16
            InAppDrag.post(.leftMouseDragged, flip(CGPoint(x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t)), window)
        }
        try? await Task.sleep(for: .milliseconds(300))
        if p.contains("cmd") { drag.holdCommand(app) }
        let seen = "active=\(drag.active) target=\(drag.target.map { "\($0.zone.section) before=\($0.before.flatMap { ws.issues[$0] }.map(ws.identifier) ?? "end") places=\($0.places)" } ?? "-")"
        var shot = ""
        if let path = p.first(where: { $0.hasPrefix("hold=") }) {
            try? await Task.sleep(for: .milliseconds(200))
            shot = " shot=" + (await boardVerb("selfshot", String(path.dropFirst(5))) ?? "-")
        }
        InAppDrag.post(.leftMouseUp, flip(to), window)
        try? await Task.sleep(for: .milliseconds(300))
        let after = app.workspace.issues[issue.id]
        return "ok \(seen)\(shot) now=\(after.flatMap { ws.states[$0.stateId]?.name } ?? "-") priority=\(after.map { "\($0.priority)" } ?? "-") active=\(drag.active)"
    }

    private func pointerDrag(_ arg: String) async -> String {
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard words.count == 2 else { return "error usage: pdrag group-list|group-board|milestone <from>|<to>" }
        let p = words[1].split(separator: "|").map { $0.trimmingCharacters(in: .whitespaces) }
        guard p.count == 2 else { return "error usage: pdrag \(words[0]) <from>|<to>" }
        let ws = app.workspace
        switch words[0] {
        case "group-list", "milestone":
            guard let c = IssueTableView.Coordinator.latest, let table = c.table, let window = table.window else { return "error no issue list on screen" }
            let fromRow: Int?
            if words[0] == "group-list" {
                fromRow = c.rows.firstIndex { if case .group(let m, _) = $0 { m.name.lowercased() == p[0].lowercased() } else { false } }
            } else {
                fromRow = c.rows.firstIndex { if case .issue(let m) = $0 { m.identifier.lowercased() == p[0].lowercased() } else { false } }
            }
            guard let fromRow else { return "error not in the list: \(p[0])" }
            table.scrollRowToVisible(fromRow)
            try? await Task.sleep(for: .milliseconds(150))
            let r = table.rect(ofRow: fromRow)
            // Press on the header's title area (left part), or the row's middle.
            let from = table.convert(NSPoint(x: words[0] == "group-list" ? r.minX + 60 : r.minX + 120, y: r.midY), to: nil)
            let to: NSPoint
            if words[0] == "group-list" {
                guard let toRow = c.rows.firstIndex(where: { if case .group(let m, _) = $0 { m.name.lowercased() == p[1].lowercased() } else { false } }) else { return "error not in the list: \(p[1])" }
                // The top quarter of the target header: the drop lands above it.
                let tr = table.rect(ofRow: toRow)
                to = table.convert(NSPoint(x: tr.minX + 60, y: tr.minY + tr.height * 0.25), to: nil)
            } else {
                guard let marker = PointTargetView.Marker.live.object(forKey: "milestone|\(p[1])" as NSString), marker.window === window else {
                    return "error no milestone '\(p[1])' in the sidebar (open the project's Issues tab with milestones)"
                }
                to = marker.convert(NSPoint(x: marker.bounds.midX, y: marker.bounds.midY), to: nil)
            }
            let result = await InAppDrag.run(from: from, to: to, in: window)
            if words[0] == "group-list" {
                return result + " groups=" + app.sections.map(\.title).joined(separator: ",")
            }
            let i = ws.issues.values.first { ws.identifier($0).lowercased() == p[0].lowercased() }
            return result + " milestone=" + (i?.milestoneId.flatMap { ws.milestones[$0]?.name } ?? "-")
        case "group-board":
            guard let a = PointTargetView.Marker.live.object(forKey: "board-header|\(p[0])" as NSString), let window = a.window,
                  let b = PointTargetView.Marker.live.object(forKey: "board-header|\(p[1])" as NSString), b.window === window else {
                return "error both columns must be on the board: \(p[0]), \(p[1])"
            }
            let from = a.convert(NSPoint(x: a.bounds.minX + 40, y: a.bounds.midY), to: nil)
            // Onto the target column, a little below its header (any part of the column takes it).
            let head = b.convert(NSPoint(x: b.bounds.midX, y: b.bounds.midY), to: nil)
            let to = NSPoint(x: head.x, y: head.y - 80)
            let result = await InAppDrag.run(from: from, to: to, in: window)
            return result + " groups=" + app.sections.map(\.title).joined(separator: ",")
        default:
            return "error usage: pdrag group-list|group-board|milestone <from>|<to>"
        }
    }

    private func pointerClick(_ arg: String) async -> String {
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard words.count == 2, ["filter", "field", "issue-action", "review", "environment", "automation"].contains(words[0]) else { return "error usage: pclick filter <field>|<option>[|opt|cmd] or pclick field <field>" }
        var p = words[1].split(separator: "|").map { $0.trimmingCharacters(in: .whitespaces) }
        if words[0] == "field" { p = [p.first ?? ""] }
        guard words[0] == "field" || p.count >= 2 else { return "error usage: pclick filter <field>|<option>[|opt|cmd]" }
        var flags: NSEvent.ModifierFlags = []
        if words[0] == "filter", p.count > 2 {
            switch p[2].lowercased() {
            case "opt", "option", "alt": flags = .option
            case "cmd", "command": flags = .command
            default: return "error modifier opt or cmd"
            }
        }
        let key = words[0] == "field" ? "filter-field|\(p[0])" : "\(words[0])|\(p[0])|\(p[1])"
        guard let marker = PointTargetView.Marker.live.object(forKey: key as NSString), marker.key == key, let window = marker.window else {
            if ["review", "environment", "automation"].contains(words[0]) { return "error \(words[0]) action unavailable" }
            if words[0] == "issue-action" { return "error issue action unavailable" }
            return words[0] == "field" ? "error open the filter menu first (panel filter)" : "error open the filter menu on \(p[0]) first (pclick field \(p[0]))"
        }
        let spot = marker.convert(NSPoint(x: marker.bounds.midX, y: marker.bounds.midY), to: nil)
        let hit = Self.pointerHit(spot, in: window)
        InAppPointer.driving = true
        defer { InAppPointer.driving = false }
        InAppDrag.post(.leftMouseDown, spot, window, flags)
        try? await Task.sleep(for: .milliseconds(60))
        InAppDrag.post(.leftMouseUp, spot, window, flags)
        try? await Task.sleep(for: .milliseconds(400))
        let filters = app.viewFilter.conditions.map { let d = app.describe($0); return "\(d.field) \(d.op) \(d.value)" }
        return "window=\(String(describing: type(of: window))) hit=\(Self.className(hit)) flags=\(flags.contains(.option) ? "opt" : flags.contains(.command) ? "cmd" : "none") active=\(NSApp.isActive) filters=\(filters.joined(separator: "; "))"
    }
}

// MARK: In-app drag

/// The window server's part of a drag, done inside the app for the DEBUG in-app pointer.
@MainActor
final class InAppDrag {
    static var current: InAppDrag?
    private static var installed = false
    private static var sequence = 1000

    let info: InAppDraggingInfo
    weak var sourceView: NSView?
    let source: NSDraggingSource
    let session: NSDraggingSession
    var itemTypes: [String] = []
    private(set) weak var target: NSView?
    private(set) var operation: NSDragOperation = []

    private init(window: NSWindow, source: NSDraggingSource, view: NSView, session: NSDraggingSession, pasteboard: NSPasteboard) {
        InAppDrag.sequence += 1
        self.source = source
        self.sourceView = view
        self.session = session
        info = InAppDraggingInfo(window: window, pasteboard: pasteboard, source: source, sequence: InAppDrag.sequence)
        info.sourceMask = source.draggingSession(session, sourceOperationMaskFor: .withinApplication)
    }

    /// Routes `NSView.beginDraggingSession` to the in-app drag while the in-app pointer drives
    /// (DEBUG only; otherwise AppKit's own drag runs, untouched).
    static func install() {
        guard !installed,
              let original = class_getInstanceMethod(NSView.self, #selector(NSView.beginDraggingSession(with:event:source:))),
              let mine = class_getInstanceMethod(NSView.self, #selector(NSView.tangent_beginDraggingSession(with:event:source:))) else { return }
        method_exchangeImplementations(original, mine)
        installed = true
    }

    static func begin(_ items: [NSDraggingItem], view: NSView, event: NSEvent, source: NSDraggingSource) -> NSDraggingSession {
        let session = (NSDraggingSession.self as NSObject.Type).init() as! NSDraggingSession
        guard let window = view.window else { return session }
        // A private pasteboard for this drag: never the general pasteboard (the clipboard).
        let pasteboard = NSPasteboard(name: NSPasteboard.Name("app.tangent.inapp-drag.\(UUID().uuidString)"))
        pasteboard.clearContents()
        let writers = items.compactMap { $0.item as? NSPasteboardWriting }
        pasteboard.writeObjects(writers)
        let drag = InAppDrag(window: window, source: source, view: view, session: session, pasteboard: pasteboard)
        drag.itemTypes = items.map { String(describing: type(of: $0.item)) }
        drag.info.location = event.locationInWindow
        current = drag
        source.draggingSession?(session, willBeginAt: window.convertPoint(toScreen: event.locationInWindow))
        return session
    }

    /// The frontmost, deepest view under `point` registered for a type on the pasteboard, as
    /// AppKit picks a drag's destination: from the views registered for dragged types, not by
    /// hit-testing (SwiftUI's drop targets are registered views that never take a click).
    private func destination(at point: NSPoint) -> NSView? {
        let types = Set(info.pasteboard.types ?? [])
        var found: NSView?
        func walk(_ v: NSView) {
            guard !v.isHidden, v.alphaValue > 0 else { return }
            let registered = Set(v.registeredDraggedTypes)
            if !registered.isEmpty, !registered.isDisjoint(with: types) || registered.contains(.init("public.data")) || registered.contains(.init("public.item")),
               v.bounds.intersection(v.visibleRect).contains(v.convert(point, from: nil)) {
                found = v
            }
            v.subviews.forEach(walk)
        }
        if let root = info.window.contentView?.superview ?? info.window.contentView { walk(root) }
        return found
    }

    private static func hit(_ point: NSPoint, in window: NSWindow) -> NSView? {
        (window.contentView?.superview ?? window.contentView)?.hitTest(point)
    }

    /// The pointer moved to `point` (window coordinates) with the item held.
    func move(to point: NSPoint) {
        info.location = point
        source.draggingSession?(session, movedTo: info.window.convertPoint(toScreen: point))
        let dest = destination(at: point)
        if dest !== target {
            if let target { (target as NSDraggingDestination).draggingExited?(info) }
            target = dest
            operation = dest.map { ($0 as NSDraggingDestination).draggingEntered?(info) ?? [] } ?? []
        } else if let dest {
            operation = (dest as NSDraggingDestination).draggingUpdated?(info) ?? operation
        }
    }

    /// The pointer let go: drop on the destination when it accepts, as AppKit does.
    func drop() -> (dropped: Bool, target: String) {
        // SwiftUI reads the dropped items after the drop returns: the pasteboard stays a while.
        defer {
            InAppDrag.current = nil
            let pasteboard = info.pasteboard
            DispatchQueue.main.asyncAfter(deadline: .now() + 5) { pasteboard.releaseGlobally() }
        }
        let name = target.map { String(describing: type(of: $0)) } ?? "none"
        guard let target, !operation.isEmpty else {
            if let target { (target as NSDraggingDestination).draggingExited?(info) }
            source.draggingSession?(session, endedAt: info.window.convertPoint(toScreen: info.location), operation: [])
            return (false, name)
        }
        let d = target as NSDraggingDestination
        let ok = (d.prepareForDragOperation?(info) ?? true) && (d.performDragOperation?(info) ?? false)
        d.concludeDragOperation?(info)
        source.draggingSession?(session, endedAt: info.window.convertPoint(toScreen: info.location), operation: ok ? operation : [])
        return (ok, name)
    }

    /// Press at `from`, move in steps to `to`, let go: real events for the press and moves, the
    /// in-app drag for the window server's part once the view under the press starts a drag.
    static func run(from: NSPoint, to: NSPoint, in window: NSWindow) async -> String {
        install()
        InAppPointer.driving = true
        defer { InAppPointer.driving = false }
        let pressed = className(hit(from, in: window))
        post(.leftMouseDown, from, window)
        try? await Task.sleep(for: .milliseconds(80))
        // A few small moves past the drag threshold: the view starts its drag.
        for i in 1...10 {
            post(.leftMouseDragged, NSPoint(x: from.x + Double(i) * 2, y: from.y - Double(i) * 2), window)
            try? await Task.sleep(for: .milliseconds(60))
            if current != nil { break }
        }
        try? await Task.sleep(for: .milliseconds(150))
        guard let drag = current else {
            post(.leftMouseUp, from, window)
            return "error no drag started (pressed \(pressed))"
        }
        let source = className(drag.sourceView)
        let steps = 12
        for i in 1...steps {
            let t = Double(i) / Double(steps)
            drag.move(to: NSPoint(x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t))
            try? await Task.sleep(for: .milliseconds(40))
        }
        let accepted = drag.operation
        var chain: [String] = []
        var v = hit(to, in: window)
        while let view = v, chain.count < 12 { chain.append("\(className(view))[\(view.registeredDraggedTypes.count)]"); v = view.superview }
        var cands: [String] = []
        func walkAll(_ v: NSView) {
            if !v.registeredDraggedTypes.isEmpty, !(v is NSTableView) {
                cands.append("\(v.convert(v.bounds, to: nil).integral.origin.y):\(v.bounds.intersection(v.visibleRect).contains(v.convert(to, from: nil)))\(v === drag.target ? "*" : "")")
            }
            v.subviews.forEach(walkAll)
        }
        if let root = window.contentView?.superview { walkAll(root) }
        let (dropped, target) = drag.drop()
        post(.leftMouseUp, to, window)
        if target == "none" {
            var registered: [String] = []
            func walk(_ v: NSView) {
                if !v.registeredDraggedTypes.isEmpty { registered.append("\(className(v)) \(v.convert(v.bounds, to: nil).integral) \(v.registeredDraggedTypes.prefix(3).map(\.rawValue))") }
                v.subviews.forEach(walk)
            }
            if let root = window.contentView?.superview { walk(root) }
            return "error no drop target under the pointer at \(to): \(chain.joined(separator: " < ")) registered=\(registered.prefix(8).joined(separator: "; "))"
        }
        // SwiftUI drop handlers load their items asynchronously.
        try? await Task.sleep(for: .milliseconds(700))
        let asked = drag.info.calls.reduce(into: [String]()) { if $0.last != $1 { $0.append($1) } }.suffix(8).joined(separator: ",")
        return "to=\(Int(to.y)) cands=\(cands.joined(separator: ",")) drops=\(DropTrace.log.suffix(2).joined(separator: "|")) pressed=\(pressed) source=\(source) items=\(drag.itemTypes.joined(separator: ",")) asked=\(asked) target=\(target) operation=\(accepted.rawValue) dropped=\(dropped) active=\(NSApp.isActive)"
    }

    static func post(_ type: NSEvent.EventType, _ point: NSPoint, _ window: NSWindow, _ flags: NSEvent.ModifierFlags = []) {
        guard let e = NSEvent.mouseEvent(with: type, location: point, modifierFlags: flags, timestamp: ProcessInfo.processInfo.systemUptime,
                                         windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1,
                                         pressure: type == .leftMouseUp ? 0 : 1) else { return }
        NSApp.postEvent(e, atStart: false)
    }

    static func className(_ v: NSView?) -> String { v.map { String(describing: type(of: $0)) } ?? "none" }
}

extension NSView {
    /// Swapped with `beginDraggingSession(with:event:source:)` by `InAppDrag.install`, so after
    /// the swap this name runs AppKit's original.
    @objc dynamic func tangent_beginDraggingSession(with items: [NSDraggingItem], event: NSEvent, source: NSDraggingSource) -> NSDraggingSession {
        if InAppPointer.driving { return InAppDrag.begin(items, view: self, event: event, source: source) }
        return tangent_beginDraggingSession(with: items, event: event, source: source)
    }
}

/// What a drop destination reads about the drag in progress.
final class InAppDraggingInfo: NSObject, NSDraggingInfo {
    let window: NSWindow
    let pasteboard: NSPasteboard
    let source: NSDraggingSource
    let sequence: Int
    var location: NSPoint = .zero
    var sourceMask: NSDragOperation = .every

    init(window: NSWindow, pasteboard: NSPasteboard, source: NSDraggingSource, sequence: Int) {
        self.window = window
        self.pasteboard = pasteboard
        self.source = source
        self.sequence = sequence
    }

    var draggingDestinationWindow: NSWindow? { window }
    var draggingSourceOperationMask: NSDragOperation { sourceMask }
    var draggingLocation: NSPoint { location }
    var draggedImageLocation: NSPoint { location }
    var draggedImage: NSImage? { nil }
    var draggingPasteboard: NSPasteboard { calls.append("pasteboard"); return pasteboard }
    /// What the destination asked for (diagnostics in the verb's reply).
    var calls: [String] = []
    var draggingSource: Any? { source }
    var draggingSequenceNumber: Int { sequence }
    func slideDraggedImage(to screenPoint: NSPoint) {}
    var draggingFormation: NSDraggingFormation = .none
    var animatesToDestination = false
    var numberOfValidItemsForDrop = 1
    func enumerateDraggingItems(options enumOpts: NSDraggingItemEnumerationOptions = [], for view: NSView?, classes classArray: [AnyClass],
                                searchOptions: [NSPasteboard.ReadingOptionKey: Any] = [:], using block: (NSDraggingItem, Int, UnsafeMutablePointer<ObjCBool>) -> Void) {
        calls.append("enumerate(\(classArray.map { String(describing: $0) }.joined(separator: ",")))")
        guard let objects = pasteboard.readObjects(forClasses: classArray, options: searchOptions) else { calls.append("none"); return }
        calls.append("\(objects.count) objects")
        var stop = ObjCBool(false)
        for (i, o) in objects.enumerated() {
            guard let w = o as? NSPasteboardWriting else { continue }
            block(NSDraggingItem(pasteboardWriter: w), i, &stop)
            if stop.boolValue { break }
        }
    }
    var springLoadingHighlight: NSSpringLoadingHighlight { .none }
    func resetSpringLoading() {}
}
#endif
