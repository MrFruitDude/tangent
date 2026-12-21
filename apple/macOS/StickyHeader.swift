import AppKit
import TangentKit

/// The list's pinned group header: while you scroll, the band of the group (and, when
/// sub-grouped, the sub-group) the top row belongs to stays at the top edge; the next group's
/// band pushes it out. Drawn by the same renderer as the rows, and clicking it collapses that
/// group like the band itself.
final class StickyHeaderView: NSView {
    weak var coordinator: IssueTableView.Coordinator?
    weak var scroll: NSScrollView?
    /// Rows of the pinned bands, top first.
    private(set) var bands: [Int] = []
    private var shift: CGFloat = 0

    static func install(in scroll: NSScrollView, coordinator: IssueTableView.Coordinator) {
        let v = StickyHeaderView()
        v.coordinator = coordinator
        v.scroll = scroll
        v.isHidden = true
        coordinator.sticky = v
        scroll.addSubview(v)
        scroll.contentView.postsBoundsChangedNotifications = true
        NotificationCenter.default.addObserver(v, selector: #selector(clipMoved), name: NSView.boundsDidChangeNotification, object: scroll.contentView)
        NotificationCenter.default.addObserver(v, selector: #selector(clipMoved), name: NSView.frameDidChangeNotification, object: scroll.contentView)
    }

    deinit { NotificationCenter.default.removeObserver(self) }

    override var isFlipped: Bool { true }
    override var isOpaque: Bool { false }

    @objc private func clipMoved(_ note: Notification) {
        MainActor.assumeIsolated { refresh() }
    }

    /// Recomputes which bands are pinned for the current scroll position.
    func refresh() {
        guard let scroll, let c = coordinator, let table = c.table else { isHidden = true; return }
        let clip = scroll.contentView.bounds
        let top = table.row(at: NSPoint(x: 1, y: clip.minY + 1))
        // At the very top the real bands are in place; nothing to pin.
        guard clip.minY > 1, top >= 0, c.rows.indices.contains(top) else { isHidden = true; return }
        var group: Int?
        var lane: Int?
        var r = top
        while r >= 0 {
            switch c.rows[r] {
            case .subgroup: if lane == nil && group == nil { lane = r }
            case .group: group = r
            case .issue: break
            }
            if group != nil { break }
            r -= 1
        }
        let rows = [group, lane].compactMap { $0 }
        guard !rows.isEmpty else { isHidden = true; return }
        let h = CGFloat(rows.count) * Tokens.groupHeaderHeight
        // The next band of the same level pushes the pinned one up.
        var push: CGFloat = 0
        if let next = ((top + 1)..<c.rows.count).first(where: { c.rows[$0].isHeader }) {
            let nextTop = table.rect(ofRow: next).minY - clip.minY
            if nextTop < h { push = nextTop - h }
        }
        bands = rows
        shift = push
        let content = scroll.contentView.frame
        frame = NSRect(x: content.minX, y: scroll.isFlipped ? content.minY : content.maxY - h, width: content.width, height: h)
        isHidden = false
        needsDisplay = true
    }

    /// Where the pinned bands are, for hit tests (TangentKit `StickyBands`).
    var layout: StickyBands { StickyBands(count: bands.count, bandHeight: Tokens.groupHeaderHeight, shift: shift) }

    /// The pinned group band's own tooltip (its count: "3 issues · 10 points") at `p`, in this
    /// view's coordinates; nil anywhere else on the header. The list shows it instead of the
    /// tooltip of the row scrolled beneath.
    func tip(at p: NSPoint) -> (CGRect, String)? {
        guard let c = coordinator, let i = layout.band(atY: p.y), c.rows.indices.contains(bands[i]),
              case .group(let m, _) = c.rows[bands[i]] else { return nil }
        let text = m.tooltip
        let r = RowRenderer.groupCountRect(bounds: layout.rect(of: i, width: bounds.width), model: m)
        return !text.isEmpty && r.contains(p) ? (r, text) : nil
    }

    // The strip a push has uncovered shows the rows: clicks there go to them.
    override func hitTest(_ point: NSPoint) -> NSView? {
        guard let host = superview else { return nil }
        return layout.covers(y: convert(point, from: host).y) ? super.hitTest(point) : nil
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let c = coordinator, let ctx = NSGraphicsContext.current?.cgContext else { return }
        let palette = Self.palette(for: effectiveAppearance)
        ctx.saveGState()
        ctx.clip(to: bounds)
        for (i, row) in bands.enumerated() where c.rows.indices.contains(row) {
            let rect = layout.rect(of: i, width: bounds.width)
            switch c.rows[row] {
            case .group(let m, _): RowRenderer.drawGroup(ctx, bounds: rect, model: m, palette: palette, compact: false)
            case .subgroup(let m, _, _): Self.drawSubgroup(ctx, bounds: rect, model: m, palette: palette)
            case .issue: break
            }
        }
        ctx.restoreGState()
    }

    override func mouseDown(with event: NSEvent) {}

    override func mouseUp(with event: NSEvent) {
        let p = convert(event.locationInWindow, from: nil)
        guard let i = layout.band(atY: p.y) else { return }
        coordinator?.click(row: bands[i], point: NSPoint(x: p.x, y: 0), modifiers: event.modifierFlags, width: bounds.width)
    }

    /// A sub-group band: the group band, indented one step so it reads as nested.
    static func drawSubgroup(_ ctx: CGContext, bounds: CGRect, model: GroupRowModel, palette p: RowPalette) {
        let indent: CGFloat = 22
        ctx.saveGState()
        ctx.setFillColor(p.panel)
        ctx.fill(bounds)
        ctx.translateBy(x: indent, y: 0)
        var lighter = p
        lighter.groupHeader = p.subgroupHeader ?? p.groupHeader
        RowRenderer.drawGroup(ctx, bounds: CGRect(x: bounds.minX, y: bounds.minY, width: bounds.width - indent, height: bounds.height),
                              model: model, palette: lighter, compact: false)
        ctx.restoreGState()
    }

    static func palette(for appearance: NSAppearance) -> RowPalette {
        var palette: RowPalette!
        appearance.performAsCurrentDrawingAppearance {
            palette = RowPalette(text: Tokens.text.cgColor, text2: Tokens.text2.cgColor, text3: Tokens.text3.cgColor,
                                 faint: Tokens.text3.cgColor.copy(alpha: 0.45)!, border: Tokens.border.cgColor, panel: Tokens.panel.cgColor,
                                 hover: Tokens.hover.cgColor, selected: Tokens.selected.cgColor, groupHeader: Tokens.groupHeader.cgColor,
                                 accent: Tokens.accent.cgColor, chevron: Tokens.chevron.cgColor, subgroupHeader: Tokens.subgroupHeader.cgColor)
        }
        return palette
    }
}
