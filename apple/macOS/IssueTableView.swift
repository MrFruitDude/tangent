import AppKit
import SwiftUI
import TangentKit

/// The issue list: a plain `NSTableView` whose rows draw themselves with Core Graphics.
/// No SwiftUI and no subviews per row, so scrolling 10k issues stays smooth.
struct IssueTableView: NSViewRepresentable {
    @Environment(AppModel.self) private var app
    let sections: [IssueSection]
    /// Changes whenever `sections` would differ (data revision, filter, display options, collapse).
    let dataVersion: Int
    let fields: RowFields
    let focusedId: String?
    let selection: [String]

    enum RowItem {
        case group(GroupRowModel, IssueSection)
        /// A sub-group (swimlane) nested in `parent` (`DisplayOptions.subGrouping`).
        case subgroup(GroupRowModel, IssueSection, parent: IssueSection)
        case issue(IssueRowModel)
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> NSScrollView {
        let table = IssueTable()
        table.coordinator = context.coordinator
        let column = NSTableColumn(identifier: .init("main"))
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.headerView = nil
        table.style = .plain
        table.intercellSpacing = .zero
        table.selectionHighlightStyle = .none
        table.backgroundColor = .clear
        table.usesAutomaticRowHeights = false
        table.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        // Not floating: AppKit draws a separator under floating group rows that the inset bands can't hide.
        table.floatsGroupRows = false
        table.dataSource = context.coordinator
        table.delegate = context.coordinator
        table.focusRingType = .none
        table.registerForDraggedTypes([.string])
        table.setDraggingSourceOperationMask(.move, forLocal: true)
        table.draggingDestinationFeedbackStyle = .gap

        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.hasVerticalScroller = true
        scroll.scrollerStyle = .overlay
        scroll.autohidesScrollers = true
        scroll.drawsBackground = false
        scroll.automaticallyAdjustsContentInsets = false
        scroll.contentInsets = NSEdgeInsets(top: 0, left: 0, bottom: 12, right: 0)
        context.coordinator.table = table
        StickyHeaderView.install(in: scroll, coordinator: context.coordinator)
        table.tipView = HoverTipView.install(in: scroll)
        Coordinator.latest = context.coordinator
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        let started = Perf.enabled ? CFAbsoluteTimeGetCurrent() : 0
        defer { if Perf.enabled { Perf.log("list update \(context.coordinator.rows.count) rows", since: started) } }
        let c = context.coordinator
        c.app = app
        if c.dataVersion == dataVersion {
            c.updateHighlight(focused: focusedId, selection: Set(selection))
            return
        }
        c.dataVersion = dataVersion
        c.fields = fields
        let ws = app.workspace
        var rows: [RowItem] = []
        var rowSections: [IssueSection] = []
        var rowLanes: [IssueSection?] = []
        rows.reserveCapacity(sections.reduce(0) { $0 + $1.issues.count + 1 })
        let showPoints = app.display.groupShowsEstimate
        for g in sections {
            let collapsed = app.collapsedGroups.contains(g.id)
            // An ungrouped list has no header band.
            if g.value != .all || g.id.hasPrefix("activity/") { rows.append(.group(GroupRowModel(section: g, in: ws, collapsed: collapsed, showPoints: showPoints), g)); rowSections.append(g); rowLanes.append(nil) }
            if collapsed { continue }
            // Sub-grouped: each lane is a nested, collapsible group of its own.
            let parts: [(IssueSection?, [Issue])] = g.lanes.isEmpty ? [(nil, g.issues)]
                : g.lanes.filter { !$0.issues.isEmpty || app.display.showEmptyGroups }.map { ($0, $0.issues) }
            for (lane, issues) in parts {
                if let lane {
                    let key = AppModel.subgroupKey(g.id, lane.id)
                    let shut = app.collapsedGroups.contains(key)
                    rows.append(.subgroup(GroupRowModel(section: lane, in: ws, collapsed: shut, showPoints: showPoints), lane, parent: g))
                    rowSections.append(g); rowLanes.append(lane)
                    if shut { continue }
                }
                for issue in issues {
                    var m = c.model(for: issue, in: ws)
                    m.depth = g.depth[issue.id] ?? 0
                    if case .search = app.destination, let hit = app.searchHits[issue.id] {
                        m.titleHighlights = hit.titleRanges
                        m.snippet = hit.snippet.map { ($0.text, $0.ranges) }
                    }
                    rows.append(.issue(m))
                    rowSections.append(g); rowLanes.append(lane)
                }
            }
        }
        c.rowSections = rowSections
        c.rowLanes = rowLanes
        c.update(rows: rows, focused: focusedId, selection: Set(selection))
    }

    @MainActor
    final class Coordinator: NSObject, NSTableViewDataSource, NSTableViewDelegate {
        weak var table: IssueTable?
        /// The most recently made list (automation drives its drop code: `group-drop`).
        static weak var latest: Coordinator?
        var app: AppModel?
        var rows: [RowItem] = []
        var focused: String?
        var selection: Set<String> = []
        var hoverRow = -1
        var identifierWidth: CGFloat = 56
        var dataVersion = Int.min
        var fields = RowFields()
        /// The section each row belongs to (drop targets), and its swimlane when sub-grouped.
        var rowSections: [IssueSection] = []
        var rowLanes: [IssueSection?] = []
        /// The pinned header band(s) over the list's top edge.
        weak var sticky: StickyHeaderView?
        private var modelCache: [String: (issue: Issue, model: IssueRowModel)] = [:]
        private var modelMeta = -1
        private var widthCache: [String: CGFloat] = [:]

        /// Row models are rebuilt only for issues that changed (or when states/labels/users did).
        func model(for issue: Issue, in ws: Workspace) -> IssueRowModel {
            if modelMeta != ws.metaRevision { modelCache = [:]; modelMeta = ws.metaRevision }
            // Links and pull requests live outside the issue row, so they are part of the cache check.
            if let cached = modelCache[issue.id], cached.issue == issue,
               ws.attachmentCounts(issue.id) == (cached.model.links, cached.model.pullRequests) { return cached.model }
            let m = IssueRowModel(issue: issue, in: ws)
            modelCache[issue.id] = (issue, m)
            return m
        }

        private func identifierWidth(_ s: String) -> CGFloat {
            if let w = widthCache[s] { return w }
            let w = TextDrawing.width(s, font: RowRenderer.identifierFont)
            widthCache[s] = w
            return w
        }
        private var lastFocused: String?
        private var rowIndex: [String: Int] = [:]

        /// Focus/selection only: redraw the rows whose highlight changed, no reload.
        func updateHighlight(focused newFocused: String?, selection newSelection: Set<String>) {
            let changed = Set([focused, newFocused].compactMap { $0 }).union(selection.symmetricDifference(newSelection))
            focused = newFocused
            selection = newSelection
            for id in changed {
                if let i = rowIndex[id] { table?.rowView(atRow: i, makeIfNecessary: false)?.needsDisplay = true }
            }
            if newFocused != lastFocused, let f = newFocused, let i = rowIndex[f] { reveal(i) }
            lastFocused = newFocused
        }

        func update(rows newRows: [RowItem], focused: String?, selection: Set<String>) {
            table?.hideTip()
            rows = newRows
            rowIndex = [:]
            for (i, r) in rows.enumerated() { if case .issue(let m) = r, rowIndex[m.id] == nil { rowIndex[m.id] = i } }
            self.focused = focused
            self.selection = selection
            identifierWidth = max(36, rows.reduce(0) { w, r in
                if case .issue(let m) = r { return max(w, identifierWidth(m.identifier)) }
                return w
            }.rounded(.up))
            table?.reloadData()
            sticky?.refresh()
            if focused != lastFocused, let focused, let i = rowIndex[focused] {
                reveal(i)
            }
            lastFocused = focused
        }

        /// Scrolls a row into view, together with its group header when it's the group's first row.
        private func reveal(_ i: Int) {
            guard let table else { return }
            // A freshly created table has no size yet; scrolling now would pin the row to the top.
            if table.visibleRect.height < 1 {
                DispatchQueue.main.async { [weak self] in
                    guard let self, self.table?.visibleRect.height ?? 0 >= 1, self.rows.indices.contains(i) else { return }
                    self.reveal(i)
                }
                return
            }
            if i > 0, rows[i - 1].isHeader { table.scrollRowToVisible(i - 1) }
            table.scrollRowToVisible(i)
        }

        /// Fetches the text of the issues on screen once scrolling settles, so a click opens at once.
        private var prefetchSoon: DispatchWorkItem?
        private func prefetchVisible() {
            prefetchSoon?.cancel()
            let item = DispatchWorkItem { [weak self] in
                MainActor.assumeIsolated {
                    guard let self, let table = self.table else { return }
                    let shown = table.rows(in: table.visibleRect)
                    guard shown.length > 0 else { return }
                    self.app?.sync.prefetch((shown.location..<shown.location + shown.length).compactMap { self.issueId(at: $0).map(DetailRef.issue) })
                }
            }
            prefetchSoon = item
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.12, execute: item)
        }

        func numberOfRows(in tableView: NSTableView) -> Int { rows.count }

        func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
            rows[row].isHeader ? Tokens.groupHeaderHeight : Tokens.rowHeight
        }

        func tableView(_ tableView: NSTableView, isGroupRow row: Int) -> Bool { rows[row].isHeader }

        func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? { nil }

        func tableView(_ tableView: NSTableView, rowViewForRow row: Int) -> NSTableRowView? {
            let id = NSUserInterfaceItemIdentifier("row")
            let view = (tableView.makeView(withIdentifier: id, owner: nil) as? DrawnRowView) ?? DrawnRowView()
            view.identifier = id
            view.coordinator = self
            view.index = row
            prefetchVisible()
            view.needsDisplay = true
            return view
        }

        func issueId(at row: Int) -> String? {
            guard rows.indices.contains(row), case .issue(let m) = rows[row] else { return nil }
            return m.id
        }

        private func wsCanEdit(_ app: AppModel, _ id: String) -> Bool {
            guard let issue = app.workspace.issues[id] else { return false }
            return issue.archivedAt == nil
        }

        func click(row: Int, point: NSPoint, modifiers: NSEvent.ModifierFlags, width: CGFloat) {
            guard let app, rows.indices.contains(row) else { return }
            switch rows[row] {
            case .group(let m, let section):
                if section.value == .all { app.toggleGroup(section.id); return }
                if point.x > width - RowMetrics.bandInset - RowMetrics.addButtonWidth {
                    app.startNewIssue(in: section)
                } else if m.points != nil, case let r = RowRenderer.groupCountRect(bounds: CGRect(x: 0, y: 0, width: width, height: 1), model: m),
                          point.x >= r.minX, point.x <= r.maxX {
                    // The count switches between issue count and summed estimate.
                    app.toggleGroupEstimate()
                } else {
                    app.toggleGroup(section.id)
                }
            case .subgroup(_, let lane, let parent):
                if point.x > width - RowMetrics.bandInset - RowMetrics.addButtonWidth {
                    app.startNewIssue(in: parent, lane: lane.value)
                } else {
                    app.toggleGroup(AppModel.subgroupKey(parent.id, lane.id))
                }
            case .issue(let m):
                // Test against the actual painted cells. Hidden columns and nested
                // issues can move every target. Modifier clicks still select rows.
                if modifiers.intersection([.command, .shift, .control, .option]).isEmpty,
                   let t = table, let view = t.rowView(atRow: row, makeIfNecessary: false) as? DrawnRowView,
                   let window = t.window, wsCanEdit(app, m.id),
                   let (field, rect) = view.properties.first(where: { $0.1.contains(view.convert(point, from: t)) }) {
                    let bounds = view.convert(rect, to: nil)
                    let anchor = CGRect(x: field == .status || field == .priority ? bounds.midX - 7 : bounds.minX,
                                        y: window.frame.height - bounds.maxY, width: bounds.width, height: bounds.height)
                    let ids = app.contextTargets(m.id).filter { wsCanEdit(app, $0) }
                    app.presentProperty(field, ids: ids, at: anchor)
                    return
                }
                // The Sentry indicator opens the linked Sentry issue instead of the issue.
                if m.sentryURL != nil, let t = table, let view = t.rowView(atRow: row, makeIfNecessary: false) as? DrawnRowView {
                    let local = CGPoint(x: point.x, y: point.y - t.rect(ofRow: row).minY)
                    if view.tips.contains(where: { $0.1 == RowRenderer.sentryTip && $0.0.contains(local) }) {
                        app.openSentry(m.id)
                        return
                    }
                }
                if modifiers.contains(.shift) {
                    app.select(m.id, extend: true, toggle: false)
                } else if modifiers.contains(.command) || point.x < RowMetrics.gutter + 12 {
                    // Cmd-click, or the checkbox in the leading gutter.
                    app.select(m.id, extend: false, toggle: true)
                } else {
                    app.clearSelection()
                    app.open(m.id)
                }
            }
        }

        // MARK: Dragging rows between groups

        func dragIds(startingAt row: Int) -> [String]? {
            guard let id = issueId(at: row), let app else { return nil }
            return app.selection.contains(id) ? app.selection : [id]
        }

        /// What dragging from `row` carries: issues, or a group header (to reorder groups).
        func dragPayload(startingAt row: Int) -> String? {
            if let ids = dragIds(startingAt: row) { return "tangent-issues:" + ids.joined(separator: ",") }
            if rows.indices.contains(row), case .group(_, let section) = rows[row], section.value != .all { return "tangent-group:" + section.id }
            return nil
        }

        /// A group header dropped above `row`: its new place among the groups.
        func dropGroup(_ id: String, above row: Int) -> Bool {
            guard let app else { return false }
            let index = rows.prefix(row).filter { if case .group(_, let s) = $0 { s.id != id } else { false } }.count
            app.moveGroup(id, to: index)
            return true
        }

        func tableView(_ tableView: NSTableView, validateDrop info: NSDraggingInfo, proposedRow row: Int,
                       proposedDropOperation op: NSTableView.DropOperation) -> NSDragOperation {
            guard info.draggingSource as? IssueTable === table, !rows.isEmpty, rowSections.first?.id.hasPrefix("activity/") != true else { return [] }
            if op == .on { tableView.setDropRow(row, dropOperation: .above) }
            return .move
        }

        func tableView(_ tableView: NSTableView, acceptDrop info: NSDraggingInfo, row: Int, dropOperation: NSTableView.DropOperation) -> Bool {
            if let text = info.draggingPasteboard.string(forType: .string), text.hasPrefix("tangent-group:") {
                return dropGroup(String(text.dropFirst("tangent-group:".count)), above: row)
            }
            guard let app, let text = info.draggingPasteboard.string(forType: .string), text.hasPrefix("tangent-issues:") else { return false }
            let ids = text.dropFirst("tangent-issues:".count).split(separator: ",").map(String.init)
            // Dropping above a group header lands at the end of the group before it.
            var section: IssueSection?
            var lane: IssueSection?
            var before: String?
            if row < rows.count, case .issue(let m) = rows[row] {
                section = rowSections[row]; lane = rowLanes[row]; before = m.id
            } else if row > 0 {
                section = rowSections[row - 1]; lane = rowLanes[row - 1]
            } else {
                section = rowSections.first
            }
            guard let section else { return false }
            app.drop(ids, into: section.id, lane: lane?.id, before: before)
            return true
        }

        func setHover(_ row: Int) {
            guard row != hoverRow else { return }
            let old = hoverRow
            hoverRow = row
            // Space peeks at the hovered issue (BoardInteraction.swift).
            app?.boardUI.hoveredIssueId = issueId(at: row)
            for r in [old, row] where r >= 0 && r < rows.count { table?.rowView(atRow: r, makeIfNecessary: false)?.needsDisplay = true }
        }
    }
}

final class IssueTable: NSTableView {
    weak var coordinator: IssueTableView.Coordinator?
    private var tracking: NSTrackingArea?

    private var pressed: (row: Int, point: NSPoint, event: NSEvent)?
    /// The list's tooltip card (due date, group count, label chips) and the chip it waits on.
    weak var tipView: HoverTipView?
    private var pendingTip: (rect: CGRect, text: String)?
    private var tipGeneration = 0

    // A person's first click into a window that is not in front acts as AppKit's table view
    // decides (it selects the row). The DEBUG in-app pointer (automation) always clicks through.
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { InAppPointer.driving || super.acceptsFirstMouse(for: event) }

    // A click acts on mouse-up, so pressing and moving a row drags it instead.
    override func mouseDown(with event: NSEvent) {
        let p = convert(event.locationInWindow, from: nil)
        let row = row(at: p)
        pressed = row >= 0 && event.clickCount == 1 ? (row, p, event) : nil
    }

    /// AppKit already captured the flipped row in display order. Keep the bitmap's native
    /// orientation and scale, and capture it before scrolling can recycle the source row.
    func dragPreview(for row: Int) -> NSImage? {
        guard let view = rowView(atRow: row, makeIfNecessary: false),
              let bitmap = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return nil }
        view.cacheDisplay(in: view.bounds, to: bitmap)
        let image = NSImage(size: view.bounds.size)
        image.addRepresentation(bitmap)
        return image
    }

    override func mouseDragged(with event: NSEvent) {
        guard let press = pressed else { return }
        let p = convert(event.locationInWindow, from: nil)
        guard hypot(p.x - press.point.x, p.y - press.point.y) > 4, let payload = coordinator?.dragPayload(startingAt: press.row) else { return }
        pressed = nil
        let item = NSPasteboardItem()
        item.setString(payload, forType: .string)
        let dragging = NSDraggingItem(pasteboardWriter: item)
        let rect = rect(ofRow: press.row)
        guard let image = dragPreview(for: press.row) else { return }
        dragging.setDraggingFrame(rect, contents: image)
        beginDraggingSession(with: [dragging], event: press.event, source: self)
    }

    override func mouseUp(with event: NSEvent) {
        guard let press = pressed else { return }
        pressed = nil
        coordinator?.click(row: press.row, point: press.point, modifiers: press.event.modifierFlags, width: bounds.width)
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let t = NSTrackingArea(rect: .zero, options: [.mouseMoved, .mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect], owner: self, userInfo: nil)
        addTrackingArea(t)
        tracking = t
    }

    override func mouseMoved(with event: NSEvent) {
        let p = convert(event.locationInWindow, from: nil)
        // The tracking area spans the visible rect, so it also sees the pointer over the pinned
        // group header. That spot is the header's: no row hover, and only the header's own
        // count tooltip, never the tooltip of the row scrolled beneath it.
        if let sticky = coordinator?.sticky, !sticky.isHidden {
            let sp = sticky.convert(p, from: self)
            if sticky.layout.covers(y: sp.y), sp.x >= 0, sp.x < sticky.bounds.width {
                coordinator?.setHover(-1)
                if let hit = sticky.tip(at: sp) { scheduleTip(rect: convert(hit.0, from: sticky), text: hit.1) } else { hideTip() }
                return
            }
        }
        coordinator?.setHover(row(at: p))
        hoverTip(at: p)
    }

    override func mouseExited(with event: NSEvent) {
        coordinator?.setHover(-1)
        hideTip()
    }

    /// Resting on a chip that has a tooltip shows it after half a second, or straight away when
    /// another tooltip is already showing; anywhere else hides it.
    private func hoverTip(at p: NSPoint) {
        let row = row(at: p)
        guard row >= 0, let view = rowView(atRow: row, makeIfNecessary: false) as? DrawnRowView else { hideTip(); return }
        let origin = rect(ofRow: row).origin
        guard let hit = view.tips.first(where: { !$0.1.isEmpty && $0.0.contains(CGPoint(x: p.x - origin.x, y: p.y - origin.y)) }) else { hideTip(); return }
        scheduleTip(rect: hit.0.offsetBy(dx: origin.x, dy: origin.y), text: hit.1)
    }

    /// Shows `text` over `rect` (table coordinates) after the rest delay, or at once when a
    /// tooltip is already up.
    private func scheduleTip(rect: CGRect, text: String) {
        if let pendingTip, pendingTip.rect == rect, pendingTip.text == text { return }
        let showing = tipView?.isHidden == false
        pendingTip = (rect, text)
        tipGeneration += 1
        if showing { showTip(); return }
        let generation = tipGeneration
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { [weak self] in
            guard let self, self.tipGeneration == generation else { return }
            self.showTip()
        }
    }

    private func showTip() {
        guard let pendingTip, let tipView, let scroll = enclosingScrollView else { return }
        tipView.show(pendingTip.text, over: convert(pendingTip.rect, to: scroll))
    }

    func hideTip() {
        tipGeneration += 1
        pendingTip = nil
        tipView?.hide()
    }

    override var acceptsFirstResponder: Bool { false }

    override func menu(for event: NSEvent) -> NSMenu? {
        let row = row(at: convert(event.locationInWindow, from: nil))
        if let c = coordinator, let app = c.app, c.rows.indices.contains(row), case .group(_, let section) = c.rows[row] {
            return GroupMenu.make(app, sectionId: section.id)
        }
        guard let id = coordinator?.issueId(at: row), let app = coordinator?.app else { return nil }
        // The same entries as a board card's menu, with their keys (IssueContextMenuViews.swift).
        return IssueRowMenu.make(app, targets: app.contextTargets(id))
    }
}

final class MenuTarget: NSObject {
    let action: @MainActor () -> Void
    init(_ action: @escaping @MainActor () -> Void) { self.action = action }
    @MainActor @objc func fire(_ sender: Any?) { action() }
}

final class DrawnRowView: NSTableRowView, NSViewToolTipOwner {
    weak var coordinator: IssueTableView.Coordinator?
    var index = 0
    private(set) var tips: [(CGRect, String)] = []
    private(set) var properties: [(IssueProperty, CGRect)] = []

    /// The due badge says how many days are left; a group's count compares issues and points.
    private func updateToolTip(rect: CGRect?, text: String?) {
        setToolTips(rect.flatMap { r in text.map { [(r, $0)] } } ?? [])
    }

    /// One tooltip per area (the due badge, each label chip). The list shows them in its own
    /// card (`HoverTipView`) when the pointer rests on one. The row also carries the texts as
    /// its accessibility help, since nothing registers them with AppKit's tooltips any more.
    private func setToolTips(_ new: [(CGRect, String)]) {
        tips = new
        let help = new.map(\.1).filter { !$0.isEmpty }.joined(separator: ", ")
        if accessibilityHelp() != help { setAccessibilityHelp(help.isEmpty ? nil : help) }
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { InAppPointer.driving || super.acceptsFirstMouse(for: event) }

    func view(_ view: NSView, stringForToolTip tag: NSView.ToolTipTag, point: NSPoint, userData data: UnsafeMutableRawPointer?) -> String {
        let i = Int(bitPattern: data) - 1
        return tips.indices.contains(i) ? tips[i].1 : ""
    }

    override var isFlipped: Bool { true }
    override var isOpaque: Bool { false }

    override func drawBackground(in dirtyRect: NSRect) {}
    override func drawSelection(in dirtyRect: NSRect) {}
    override func drawSeparator(in dirtyRect: NSRect) {}

    override func draw(_ dirtyRect: NSRect) {
        guard let c = coordinator, c.rows.indices.contains(index), let ctx = NSGraphicsContext.current?.cgContext else { return }
        var palette: RowPalette!
        effectiveAppearance.performAsCurrentDrawingAppearance {
            palette = RowPalette(text: Tokens.text.cgColor, text2: Tokens.text2.cgColor, text3: Tokens.text3.cgColor,
                                 faint: Tokens.text3.cgColor.copy(alpha: 0.45)!, border: Tokens.border.cgColor, panel: Tokens.panel.cgColor,
                                 hover: Tokens.hover.cgColor, selected: Tokens.selected.cgColor, groupHeader: Tokens.groupHeader.cgColor,
                                 accent: Tokens.accent.cgColor, chevron: Tokens.chevron.cgColor, subgroupHeader: Tokens.subgroupHeader.cgColor)
        }
        properties.removeAll(keepingCapacity: true)
        switch c.rows[index] {
        case .group(let m, _):
            RowRenderer.drawGroup(ctx, bounds: bounds, model: m, palette: palette, compact: false)
            updateToolTip(rect: RowRenderer.groupCountRect(bounds: bounds, model: m), text: m.tooltip)
        case .subgroup(let m, _, _):
            StickyHeaderView.drawSubgroup(ctx, bounds: bounds, model: m, palette: palette)
            updateToolTip(rect: nil, text: nil)
        case .issue(let m):
            let highlight: RowRenderer.Highlight = (c.focused == m.id || c.selection.contains(m.id)) ? .selected : (c.hoverRow == index ? .hover : .none)
            var tips = RowRenderer.drawIssue(ctx, bounds: bounds, model: m, palette: palette, highlight: highlight, identifierWidth: c.identifierWidth,
                                             compact: false, fields: c.fields) { self.properties.append(($0, $1)) }
            if let r = RowRenderer.dueChipRect(bounds: bounds, model: m, fields: c.fields), let t = m.dueTooltip { tips.append((r, t)) }
            setToolTips(tips)
            // Checkbox in the leading gutter: on hover, and always once anything is selected.
            let selected = c.selection.contains(m.id)
            if selected || c.hoverRow == index || !c.selection.isEmpty {
                RowRenderer.drawCheckbox(ctx, center: CGPoint(x: RowMetrics.gutter, y: bounds.midY), checked: selected, palette: palette)
            }
        }
    }
}

/// The list's tooltip: a small raised card above the chip under the pointer (or below it near
/// the top edge), drawn inside the window like the rows. It never takes clicks and hides when
/// the list scrolls or reloads.
final class HoverTipView: NSView {
    private(set) var text = ""
    private static let pad = CGSize(width: 9, height: 5)
    private static let margin: CGFloat = 8  // room for the shadow

    static func install(in scroll: NSScrollView) -> HoverTipView {
        let v = HoverTipView()
        v.isHidden = true
        scroll.addSubview(v)
        scroll.contentView.postsBoundsChangedNotifications = true
        NotificationCenter.default.addObserver(v, selector: #selector(scrolled), name: NSView.boundsDidChangeNotification, object: scroll.contentView)
        return v
    }

    deinit { NotificationCenter.default.removeObserver(self) }

    @objc private func scrolled(_ note: Notification) { MainActor.assumeIsolated { hide() } }

    override var isFlipped: Bool { true }
    override var isOpaque: Bool { false }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    /// Shows `text` next to `anchor`, a rect in the scroll view's coordinates.
    func show(_ text: String, over anchor: CGRect) {
        guard let host = superview else { return }
        self.text = text
        let size = (text as NSString).size(withAttributes: [.font: RowRenderer.chipFont])
        let w = ceil(size.width) + Self.pad.width * 2 + Self.margin * 2
        let h = ceil(size.height) + Self.pad.height * 2 + Self.margin * 2
        let bounds = host.bounds
        let x = min(max(anchor.midX - w / 2, bounds.minX + 2 - Self.margin), bounds.maxX - w - 2 + Self.margin)
        let gap: CGFloat = 4
        var frame: CGRect
        if host.isFlipped {
            frame = CGRect(x: x, y: anchor.minY - gap - h + Self.margin, width: w, height: h)
            if frame.minY + Self.margin < bounds.minY { frame.origin.y = anchor.maxY + gap - Self.margin }
        } else {
            frame = CGRect(x: x, y: anchor.maxY + gap - Self.margin, width: w, height: h)
            if frame.maxY - Self.margin > bounds.maxY { frame.origin.y = anchor.minY - gap - h + Self.margin }
        }
        self.frame = frame.integral
        isHidden = false
        needsDisplay = true
    }

    func hide() {
        guard !isHidden else { return }
        isHidden = true
        text = ""
    }

    override func draw(_ dirtyRect: NSRect) {
        let card = bounds.insetBy(dx: Self.margin, dy: Self.margin)
        let path = NSBezierPath(roundedRect: card, xRadius: 7, yRadius: 7)
        effectiveAppearance.performAsCurrentDrawingAppearance {
            NSGraphicsContext.saveGraphicsState()
            let shadow = NSShadow()
            shadow.shadowColor = NSColor.black.withAlphaComponent(0.12)
            shadow.shadowBlurRadius = 6
            shadow.shadowOffset = NSSize(width: 0, height: -2)
            shadow.set()
            Tokens.panelRaised.setFill()
            path.fill()
            NSGraphicsContext.restoreGraphicsState()
            Tokens.border.setStroke()
            path.lineWidth = 1
            path.stroke()
            (text as NSString).draw(at: NSPoint(x: card.minX + Self.pad.width, y: card.minY + Self.pad.height),
                                    withAttributes: [.font: RowRenderer.chipFont, .foregroundColor: Tokens.text])
        }
    }
}

/// Set while the DEBUG in-app pointer (`point-*` automation verbs) delivers its events, so the
/// list takes them as it takes a pointer's in a window that is in front. Always false otherwise.
@MainActor
enum InAppPointer {
    static var driving = false
}

enum Perf {
    static let enabled = ProcessInfo.processInfo.environment["TANGENT_PERF"] == "1"
    static func log(_ what: String, since start: CFAbsoluteTime) {
        print(String(format: "PERF %@: %.2f ms", what, (CFAbsoluteTimeGetCurrent() - start) * 1000))
        fflush(stdout)
    }
}

/// A group header's menu: move it in the custom group sequence, or reset the sequence.
@MainActor
enum GroupMenu {
    static func make(_ app: AppModel, sectionId: String) -> NSMenu {
        let menu = NSMenu()
        let ids = app.sections.map(\.id)
        let i = ids.firstIndex(of: sectionId) ?? 0
        var entries: [(String, Bool, @MainActor () -> Void)] = [
            ("Move group up", i > 0, { app.shiftGroup(sectionId, by: -1) }),
            ("Move group down", i < ids.count - 1, { app.shiftGroup(sectionId, by: 1) }),
        ]
        if !app.display.groupOrder.isEmpty { entries.append(("Reset group order", true, { app.resetGroupOrder() })) }
        for (title, enabled, action) in entries {
            let item = NSMenuItem(title: title, action: enabled ? #selector(MenuTarget.fire(_:)) : nil, keyEquivalent: "")
            let target = MenuTarget(action)
            item.target = target
            item.representedObject = target
            menu.addItem(item)
        }
        return menu
    }
}

extension IssueTableView.RowItem {
    var isHeader: Bool {
        if case .issue = self { return false }
        return true
    }
}
