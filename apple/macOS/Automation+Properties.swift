#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Automation verbs for workflow settings, estimates and due dates. Each calls the same
/// workspace or app function the UI calls; nothing synthesises input.
///
///     estimate <ID> <value>|none         set or clear an estimate (the E picker's call)
///     due <ID> <YYYY-MM-DD|3d|2w>|none   set or clear a due date (the ⇧D picker's call)
///     row-badge <ID>                     what the list row draws: due text, tone, tooltip, estimate
///     group-headers                      each group header's shown total and its hover text
///     group-click <group name>           what a click on a header's count does (count ⇄ points)
///     workflow <KEY>                     statuses with category, lock, default and description
///     state-describe <KEY> <name>|<text> set a status description (empty clears)
///     state-drop <KEY> <name>|<target>   what dropping a dragged status on another does
///     default-state <KEY> <name>         the team's default status for new issues
///     settings-scroll workflow|estimates scroll the team settings page to a section
///
/// The in-app pointer (`point-*`) makes real mouse events at a spot in Tangent's own window, the
/// spot found the way the window hit-tests a pointer, and hands them to AppKit inside the app:
/// presses and drags go through the app's event queue (`NSApp.postEvent`), so the window
/// routes them to the view under that spot like a real pointer's; a hover goes to the view whose
/// mouse-moved tracking area covers the spot, the call AppKit makes for a real pointer. Nothing
/// reaches the window server, the real cursor, other apps or the focus.
///
///     point-hover <ID>|due              rest on the issue row's due-date chip: the tooltip shown
///     point-hover group|<name>          rest on a group header's count: the tooltip shown
///     point-leave                       move off the list: the tooltip hides
///     point-click group|<name>          click a group header's count (count ⇄ points)
///     point-hover sticky|<ID>|due       scroll so the issue's due chip sits under the pinned
///                                       group header, then rest there: the tooltip shown (the
///                                       header's own, never the row's beneath)
///     point-hover sticky|count          rest on the pinned group header's count
///     first-mouse                       whether the list takes a person's first click into a
///                                       window that is not in front, next to AppKit's default
///     point-drag <KEY> <name>|<target>[|hold]   press a status's grip in Team settings › Workflow,
///                                       drag it onto <target>'s row and let go (hold: keep it held)
///     point-release                     let go of a held drag
extension Automation {
    func propertiesVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        func issue(_ ident: String) -> Issue? { ws.issues.values.first { ws.identifier($0).lowercased() == ident.lowercased() } }
        func split(_ s: String) -> (String, String) {
            let p = s.split(separator: " ", maxSplits: 1).map(String.init)
            return (p.first ?? "", p.count > 1 ? p[1] : "")
        }
        switch command {
        case "estimate":
            let (ident, value) = split(arg)
            guard let i = issue(ident) else { return "error unknown issue" }
            if value == "none" { ws.setEstimate([i.id], nil); return "ok" }
            guard let n = Int(value), ws.estimateOptions(for: [i.id])?.values.contains(n) == true else {
                return "error not on the team's scale: \(ws.estimateOptions(for: [i.id])?.values.map(String.init).joined(separator: ",") ?? "estimates off")"
            }
            ws.setEstimate([i.id], n)
            return "ok"
        case "due":
            let (ident, value) = split(arg)
            guard let i = issue(ident) else { return "error unknown issue" }
            if value == "none" { ws.setDueDate([i.id], nil); return "ok" }
            guard let day = DueBadge.parseInput(value) else { return "error not a date" }
            ws.setDueDate([i.id], day)
            return "ok \(day)"
        case "row-badge":
            guard let i = issue(arg) else { return "error unknown issue" }
            let m = IssueRowModel(issue: i, in: ws)
            return "due=\(m.due ?? "-") tone=\(m.dueTone.rawValue) tip=\(m.dueTooltip ?? "-") estimate=\(m.estimateText ?? "-")"
        case "group-headers":
            return app.sections.map { s in
                let g = GroupRowModel(section: s, in: ws, showPoints: app.display.groupShowsEstimate)
                return "\(g.name): \(g.showPoints && g.points != nil ? "▵" : "")\(g.countText) [\(g.tooltip)]"
            }.joined(separator: " | ")
        case "group-click":
            guard let s = app.sections.first(where: { $0.title.lowercased() == arg.lowercased() }) else { return "error unknown group" }
            let g = GroupRowModel(section: s, in: ws, showPoints: app.display.groupShowsEstimate)
            guard g.points != nil else { return "error no estimates in this group" }
            app.toggleGroupEstimate()
            return app.display.groupShowsEstimate ? "points" : "count"
        case "workflow", "state-describe", "state-drop", "default-state":
            let (key, rest) = split(arg)
            guard let team = ws.team(forKey: key) else { return "error unknown team" }
            func state(_ name: String) -> WorkflowState? {
                ws.workflowStates(team.id).first { $0.name.lowercased() == name.trimmingCharacters(in: .whitespaces).lowercased() }
            }
            switch command {
            case "workflow":
                let def = ws.defaultState(team: team.id)?.id
                return ws.workflowStates(team.id).map { st in
                    var s = "\(st.type.rawValue):\(st.name)"
                    if st.locked { s += "[locked]" }
                    if st.id == def { s += "[default]" }
                    if let d = st.description { s += " “\(d)”" }
                    return s
                }.joined(separator: ", ")
            case "state-describe":
                let p = rest.split(separator: "|", maxSplits: 1, omittingEmptySubsequences: false).map(String.init)
                guard p.count == 2, let st = state(p[0]) else { return "error usage: state-describe KEY <name>|<text>" }
                ws.setStateDescription(st.id, p[1])
            case "state-drop":
                let p = rest.split(separator: "|").map(String.init)
                guard p.count == 2, let st = state(p[0]), let target = state(p[1]) else { return "error usage: state-drop KEY <name>|<target>" }
                guard st.type == target.type else { return "error different categories" }
                ws.dropState(st.id, onto: target.id)
            default:
                guard let st = state(rest) else { return "error unknown status" }
                guard st.type == .backlog || st.type == .unstarted else { return "error only a backlog or unstarted status" }
                ws.setDefaultState(team: team.id, st.id)
            }
            return "ok"
        case "picker-value":
            guard let i = issue(arg) else { return "error unknown issue" }
            return [ws.states[i.stateId]?.name ?? "-", i.priority.title, i.dueDate ?? "-", String(i.labelIds.count)].joined(separator: "|")
        case "picker-info":
            if app.customDueDate { return "calendar" }
            guard let field = app.palette?.property else { return "closed" }
            return field.rawValue + "|" + CommandPalette.shownTitles.joined(separator: "|")
        case "picker-click":
            let coords = arg.split(separator: " ").compactMap { Double($0) }
            guard coords.count == 2, let window = NSApp.windows.first(where: { $0.isVisible && $0.level == .normal && $0.frame.width >= 900 }) else { return "error picker-click x y" }
            let point = NSPoint(x: coords[0], y: window.frame.height - coords[1])
            guard window.contentView?.superview?.hitTest(point) != nil else { return "error no view" }
            InAppPointer.driving = true
            defer { InAppPointer.driving = false }
            InAppDrag.post(.leftMouseDown, point, window)
            try? await Task.sleep(for: .milliseconds(60))
            InAppDrag.post(.leftMouseUp, point, window)
            try? await Task.sleep(for: .milliseconds(350))
            return "ok"
        case "point-hover", "point-click", "point-leave":
            return await pointList(command, arg)
        case "first-mouse":
            // What AppKit asks before a click into a background window: IssueTable and its rows
            // next to plain AppKit table and row views (the in-app pointer is not driving).
            let down = NSEvent.mouseEvent(with: .leftMouseDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)
            let live = IssueTableView.Coordinator.latest?.table
            let table = live ?? IssueTable(frame: .zero)
            return "list=\(table.acceptsFirstMouse(for: down)) appkit=\(NSTableView(frame: .zero).acceptsFirstMouse(for: down))"
                + " row=\(DrawnRowView(frame: .zero).acceptsFirstMouse(for: down)) appkitRow=\(NSTableRowView(frame: .zero).acceptsFirstMouse(for: down))"
                + " driving=\(InAppPointer.driving) live=\(live != nil)"
        case "point-drag":
            let (key, rest) = split(arg)
            guard let team = ws.team(forKey: key) else { return "error unknown team" }
            let p = rest.split(separator: "|").map { $0.trimmingCharacters(in: .whitespaces).lowercased() }
            let states = ws.workflowStates(team.id)
            guard p.count >= 2, let st = states.first(where: { $0.name.lowercased() == p[0] }), let target = states.first(where: { $0.name.lowercased() == p[1] }) else {
                return "error usage: point-drag KEY <name>|<target>[|hold]"
            }
            guard let grip = WorkflowGripView.live.object(forKey: st.id as NSString), let window = grip.window,
                  let goal = WorkflowGripView.live.object(forKey: target.id as NSString), goal.window === window else {
                return "error open Team settings › Workflow first (go settings/\(key), settings-scroll workflow)"
            }
            let from = grip.convert(NSPoint(x: grip.bounds.midX, y: grip.bounds.midY), to: nil)
            let to = NSPoint(x: from.x, y: goal.convert(NSPoint(x: goal.bounds.midX, y: goal.bounds.midY), to: nil).y)
            let hit = Self.pointerHit(from, in: window)
            Self.post(.leftMouseDown, from, window)
            for i in 1...8 {
                Self.post(.leftMouseDragged, NSPoint(x: from.x, y: from.y + (to.y - from.y) * Double(i) / 8), window)
                try? await Task.sleep(for: .milliseconds(30))
            }
            try? await Task.sleep(for: .milliseconds(200))
            let held = "hit=\(Self.className(hit)) dy=\(Int(from.y - to.y)) active=\(NSApp.isActive)"
            if p.count > 2, p[2] == "hold" {
                Self.heldDrag = (window, to)
                return "held " + held
            }
            Self.post(.leftMouseUp, to, window)
            try? await Task.sleep(for: .milliseconds(600))
            return held + " order=" + ws.workflowStates(team.id).filter { $0.type == st.type }.map(\.name).joined(separator: ",")
        case "point-release":
            guard let (window, at) = Self.heldDrag else { return "error nothing held" }
            Self.heldDrag = nil
            Self.post(.leftMouseUp, at, window)
            try? await Task.sleep(for: .milliseconds(600))
            return "ok active=\(NSApp.isActive)"
        case "settings-scroll":
            app.settingsScrollTarget = arg
            try? await Task.sleep(for: .milliseconds(300))
            return "ok"
        default:
            return nil
        }
    }
}

// MARK: In-app pointer

extension Automation {
    private static var heldDrag: (NSWindow, NSPoint)?

    static func post(_ type: NSEvent.EventType, _ point: NSPoint, _ window: NSWindow) {
        guard let e = NSEvent.mouseEvent(with: type, location: point, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                                         windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1,
                                         pressure: type == .leftMouseUp || type == .mouseMoved ? 0 : 1) else { return }
        NSApp.postEvent(e, atStart: false)
    }

    /// The view a pointer at `point` (window coordinates) is over, as the window hit-tests it.
    static func pointerHit(_ point: NSPoint, in window: NSWindow) -> NSView? {
        (window.contentView?.superview ?? window.contentView)?.hitTest(point)
    }

    static func className(_ v: NSView?) -> String { v.map { String(describing: type(of: $0)) } ?? "none" }

    /// Hover, click and leave on the issue list (IssueTableView.swift).
    private func pointList(_ command: String, _ arg: String) async -> String {
        guard let c = IssueTableView.Coordinator.latest, let table = c.table, let window = table.window else { return "error no issue list on screen" }
        if command == "point-leave" {
            table.mouseExited(with: NSEvent.enterExitEvent(with: .mouseExited, location: .zero, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                                                           windowNumber: window.windowNumber, context: nil, eventNumber: 0, trackingNumber: 0, userData: nil)!)
            return "ok tip=\(table.tipView?.isHidden == false ? "shown" : "hidden")"
        }
        let p = arg.split(separator: "|", maxSplits: 1).map { $0.trimmingCharacters(in: .whitespaces) }
        guard p.count == 2 else { return "error usage: \(command) <ID>|due or group|<name>" }
        if command == "point-hover", p[0].lowercased() == "sticky" { return await stickyHover(c, table, window, p[1]) }
        let found: (row: Int, rect: (CGRect) -> CGRect?)? = {
            if p[0].lowercased() == "group" {
                for (i, r) in c.rows.enumerated() { if case .group(let m, _) = r, m.name.lowercased() == p[1].lowercased() { return (i, { RowRenderer.groupCountRect(bounds: $0, model: m) }) } }
            } else if let field = IssueProperty(rawValue: p[1]) {
                for (i, row) in c.rows.enumerated() {
                    guard case .issue(let m) = row, m.identifier.lowercased() == p[0].lowercased() else { continue }
                    return (i, { _ in
                        let view = table.rowView(atRow: i, makeIfNecessary: false) as? DrawnRowView
                        return view?.properties.first(where: { $0.0 == field })?.1
                    })
                }
            } else if p[1] == "due" {
                for (i, r) in c.rows.enumerated() { if case .issue(let m) = r, m.identifier.lowercased() == p[0].lowercased() { return (i, { RowRenderer.dueChipRect(bounds: $0, model: m, fields: c.fields) }) } }
            }
            return nil
        }()
        guard let found else { return "error not in the list: \(arg)" }
        table.scrollRowToVisible(found.row)
        try? await Task.sleep(for: .milliseconds(150))
        table.rowView(atRow: found.row, makeIfNecessary: false)?.displayIfNeeded()
        let rowRect = table.rect(ofRow: found.row)
        guard let chip = found.rect(CGRect(origin: .zero, size: rowRect.size)) else { return "error nothing drawn there" }
        let point = table.convert(NSPoint(x: rowRect.minX + chip.midX, y: rowRect.minY + chip.midY), to: nil)
        let hit = Self.pointerHit(point, in: window)
        if command == "point-hover" {
            // The view whose mouse-moved tracking area covers the spot gets the event, as AppKit does.
            var owner = hit
            while let v = owner, !v.trackingAreas.contains(where: { $0.options.contains(.mouseMoved) && ($0.options.contains(.inVisibleRect) ? v.visibleRect : $0.rect).contains(v.convert(point, from: nil)) }) {
                owner = v.superview
            }
            guard let owner, let e = NSEvent.mouseEvent(with: .mouseMoved, location: point, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                                                        windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 0, pressure: 0) else { return "error no tracking area at that spot (hit \(Self.className(hit)))" }
            owner.mouseMoved(with: e)
            let early = table.tipView?.isHidden == false
            try? await Task.sleep(for: .milliseconds(700))
            let tip = table.tipView.flatMap { $0.isHidden ? nil : $0.text } ?? "-"
            return "hit=\(Self.className(hit)) owner=\(Self.className(owner)) shownAtOnce=\(early) tip=\(tip)"
        }
        InAppPointer.driving = true
        defer { InAppPointer.driving = false }
        Self.post(.leftMouseDown, point, window)
        Self.post(.leftMouseUp, point, window)
        try? await Task.sleep(for: .milliseconds(300))
        InAppPointer.driving = false
        return "hit=\(Self.className(hit)) header=\(app.display.groupShowsEstimate ? "points" : "count") active=\(NSApp.isActive)"
    }

    /// `point-hover sticky|…`: the pointer over the pinned group header. The list's tracking
    /// area spans its visible rect, which the header overlays, so AppKit sends the move to the
    /// list (not to an ancestor of the header); this does the same.
    private func stickyHover(_ c: IssueTableView.Coordinator, _ table: IssueTable, _ window: NSWindow, _ target: String) async -> String {
        guard let scroll = table.enclosingScrollView, let sticky = c.sticky else { return "error no pinned header" }
        let t = target.split(separator: "|").map { $0.trimmingCharacters(in: .whitespaces) }
        let h = Tokens.groupHeaderHeight
        let clip = scroll.contentView
        var spot: NSPoint  // window coordinates
        if t.count == 2, t[1].lowercased() == "due" {
            guard let row = c.rows.firstIndex(where: { if case .issue(let m) = $0 { m.identifier.lowercased() == t[0].lowercased() } else { false } }),
                  case .issue(let m) = c.rows[row] else { return "error not in the list: \(t[0])" }
            let rowRect = table.rect(ofRow: row)
            guard let chip = RowRenderer.dueChipRect(bounds: CGRect(origin: .zero, size: rowRect.size), model: m, fields: c.fields) else { return "error no due chip" }
            // Scroll so the chip's middle sits in the middle of the pinned band.
            let y = max(2, rowRect.minY + chip.midY - h / 2)
            clip.scroll(to: NSPoint(x: clip.bounds.minX, y: y))
            scroll.reflectScrolledClipView(clip)
            sticky.refresh()
            try? await Task.sleep(for: .milliseconds(150))
            spot = table.convert(NSPoint(x: rowRect.minX + chip.midX, y: rowRect.minY + chip.midY), to: nil)
        } else if t == ["count"] {
            guard let row = c.rows.indices.first(where: { if case .issue = c.rows[$0] { $0 > 0 } else { false } }) else { return "error no issue rows" }
            clip.scroll(to: NSPoint(x: clip.bounds.minX, y: table.rect(ofRow: row).minY + 4))
            scroll.reflectScrolledClipView(clip)
            sticky.refresh()
            try? await Task.sleep(for: .milliseconds(150))
            guard !sticky.isHidden, case .group(let m, _)? = sticky.bands.first.map({ c.rows[$0] }) else { return "error nothing pinned" }
            let r = RowRenderer.groupCountRect(bounds: sticky.layout.rect(of: 0, width: sticky.bounds.width), model: m)
            spot = sticky.convert(NSPoint(x: r.midX, y: r.midY), to: nil)
        } else {
            return "error usage: point-hover sticky|<ID>|due or sticky|count"
        }
        let hit = Self.pointerHit(spot, in: window)
        let local = table.convert(spot, from: nil)
        let covered = table.visibleRect.contains(local)
        guard let e = NSEvent.mouseEvent(with: .mouseMoved, location: spot, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                                         windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 0, pressure: 0) else { return "error no event" }
        table.mouseMoved(with: e)
        try? await Task.sleep(for: .milliseconds(700))
        let tip = table.tipView.flatMap { $0.isHidden ? nil : $0.text } ?? "-"
        return "hit=\(Self.className(hit)) pinned=\(!sticky.isHidden) listTracks=\(covered) hover=\(c.hoverRow) tip=\(tip) active=\(NSApp.isActive)"
    }
}
#endif
