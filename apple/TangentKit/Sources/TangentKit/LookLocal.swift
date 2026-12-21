import Foundation

// Desktop look pass round 2, area "local":
// the layout rules behind screen-local fixes, kept here so they can be tested.

/// Where an issue opened by a link lands, so the sidebar shows where it lives instead of the
/// list that happened to be open (APP-2 opened while Tangent Core › Triage stayed selected).
public enum IssueLinkLanding {
    /// The open list, as far as the rule cares.
    public enum Place: Equatable, Sendable {
        case team(String)
        case triage(String)
        case other
    }

    /// The list to switch to, or nil to keep the open one: an issue opened from its own team's
    /// issues (or, while it waits in triage, its triage queue) keeps that list; anywhere else it
    /// lands in its team's triage queue when it waits there, otherwise in its team's issues.
    public static func landing(current: Place, issueTeamId: String, inTriage: Bool) -> Place? {
        let home: Place = inTriage ? .triage(issueTeamId) : .team(issueTeamId)
        return current == home ? nil : home
    }
}

/// The Insights table's column widths in its card. Segment columns used to be 68 pt each after
/// a 128 pt slice column, so a fourth segment ("Low") and the Total ran off a 408 pt card.
public enum InsightTableLayout {
    public struct Widths: Equatable, Sendable {
        /// Content widths; each cell adds `pad` beside its text.
        public var slice: Double
        public var segment: Double
        public var total: Double
        /// Too many segments to fit even at their narrowest: the table scrolls sideways.
        public var scrolls: Bool
    }

    public static let pad = 8.0

    /// The least gap between two segment headers once the table scrolls (round 4: columns as
    /// wide as their headers left "Todo" and "In Progress" 8 pt apart, nearly touching).
    public static let headerGap = 12.0

    /// The widest a scrolling table's segment column grows to fit its header.
    public static let readableSegmentMax = 120.0

    /// `label` is the widest segment header's text width. Once the table scrolls sideways anyway,
    /// each segment column is as wide as that header (44…120 pt), so "In Progress" reads in full
    /// instead of "In Pro…" at the 44 pt that only fitting needs (round 2 regression).
    public static func widths(available: Double, segments n: Int, label: Double = 44) -> Widths {
        guard n > 0 else { return Widths(slice: max(128, available - pad * 2 - 72), segment: 68, total: 72, scrolls: false) }
        let room = available - pad * Double(n + 2)
        // Roomy: 128 pt slices, segments up to 68.
        let roomy = min(68, (room - 128 - 72) / Double(n))
        if roomy >= 48 { return Widths(slice: room - roomy * Double(n) - 72, segment: roomy, total: 72, scrolls: false) }
        // Tight: a narrower slice and total column, segments at least 44 (fits "Medium").
        let tight = min(68, (room - 96 - 52) / Double(n))
        if tight >= 44 { return Widths(slice: room - tight * Double(n) - 52, segment: tight, total: 52, scrolls: false) }
        return Widths(slice: 96, segment: min(readableSegmentMax, max(44, (label + headerGap).rounded(.up))), total: 52, scrolls: true)
    }
}

/// A board wider than its window: which edges hide columns, and where one step scrolls to.
public enum BoardScroll {
    public static func hidden(offset: Double, content: Double, container: Double) -> (leading: Bool, trailing: Bool) {
        (offset > 1, offset + container < content - 1)
    }

    /// One column further (or back), never past either end.
    public static func step(offset: Double, content: Double, container: Double, column: Double, forward: Bool) -> Double {
        let maxOffset = max(0, content - container)
        let target = forward ? offset + column : offset - column
        return min(max(0, target), maxOffset)
    }

    /// The always-visible scroll thumb under a board wider than its window (macOS hides overlay
    /// scroll bars until the board scrolls): its start and width on a `track` as wide as the
    /// container, at least `minWidth`. Nil when everything fits.
    public static func thumb(offset: Double, content: Double, container: Double, track: Double, minWidth: Double = 32) -> (x: Double, width: Double)? {
        guard content > container + 1, track > 0 else { return nil }
        let width = min(track, max(minWidth, track * container / content))
        let maxOffset = content - container
        let x = (track - width) * min(1, max(0, offset / maxOffset))
        return (x, width)
    }

    /// Dragging the thumb (round 4: it only showed position): the board's offset when the
    /// thumb, grabbed at `startOffset`, has moved `dx` points along its `track`.
    public static func offset(dragging dx: Double, from startOffset: Double, content: Double, container: Double, track: Double, minWidth: Double = 32) -> Double {
        let maxOffset = max(0, content - container)
        guard let t = thumb(offset: startOffset, content: content, container: container, track: track, minWidth: minWidth), track - t.width > 0 else { return startOffset }
        let target = startOffset + dx * maxOffset / (track - t.width)
        return min(max(0, target), maxOffset)
    }

    /// A click on the track beside the thumb: one container's width toward the click, as a
    /// scroll bar's track does.
    public static func page(clickAt x: Double, offset: Double, content: Double, container: Double, track: Double, minWidth: Double = 32) -> Double {
        let maxOffset = max(0, content - container)
        guard let t = thumb(offset: offset, content: content, container: container, track: track, minWidth: minWidth) else { return offset }
        if x < t.x { return max(0, offset - container) }
        if x > t.x + t.width { return min(maxOffset, offset + container) }
        return offset
    }
}

/// Keeping the open entry of a scrolling list in view (Settings' section list, round 4).
public enum SettingsListScroll {
    /// Where to scroll so a row (`row` from the content's top, `height` tall) shows with `room`
    /// above or below it, or nil when the row is already wholly in view: picking an entry the
    /// list shows never moves the list (round 6; round 5 nudged it 6 pt for an entry within
    /// `room` of the bottom edge, onto the Workspace heading). Round 3 scrolled the entry flush
    /// to the bottom edge, past the room it promised.
    public static func offset(row: Double, height: Double, visibleTop: Double, visibleHeight: Double, room: Double) -> Double? {
        let visibleBottom = visibleTop + visibleHeight
        if row >= visibleTop - 0.5, row + height <= visibleBottom + 0.5 { return nil }
        let top = row - room, bottom = row + height + room
        if top < visibleTop { return max(0, top) }
        if bottom > visibleBottom { return bottom - visibleHeight }
        return nil
    }

    /// Whether the list draws a hairline at an edge: at the top once it is scrolled, at the
    /// bottom while an entry continues below the visible part (`lastBottom` is the last entry's
    /// bottom, so the room below it alone draws none). Round 6 gave the bottom edge the top's
    /// treatment.
    public static func edges(visibleTop: Double, visibleHeight: Double, lastBottom: Double) -> (top: Bool, bottom: Bool) {
        (visibleTop > 0.5, lastBottom > visibleTop + visibleHeight + 0.5)
    }
}

/// How many tiles a dashboard puts side by side. Round 2's adaptive 460 pt minimum dropped to one
/// tile per row below a 944 pt page; tiles now sit two per row down to about a 780 pt page and
/// three only once a row of three keeps each tile as wide as two do on a standard window.
public enum DashboardGrid {
    public static func columns(pageWidth: Double) -> Int {
        if pageWidth >= 1640 { return 3 }
        if pageWidth >= 760 { return 2 }
        return 1
    }
}

extension TimelineScale {
    /// Where a bar's label goes so no milestone diamond covers it ("Sync engine v◇"). `start`
    /// and `width` are the label's place on the bar; `diamonds` the diamonds' centres, all from
    /// the bar's start. A label that reaches a diamond ends just before it when that leaves room
    /// to read (`minWidth`), and otherwise starts just after it. `truncated` says the label must
    /// fit `width`.
    public static func labelRoom(start: Double, width: Double, diamonds: [Double], radius: Double = 8.5, gap: Double = 4,
                                 minWidth: Double = 48) -> (start: Double, width: Double, truncated: Bool) {
        var start = start
        for d in diamonds.sorted() {
            let left = d - radius - gap, right = d + radius + gap
            if right <= start || left >= start + width { continue }
            if left - start >= minWidth { return (start, left - start, true) }
            start = right
        }
        return (start, width, false)
    }
}

extension Workspace {
    /// "240K", "$1.2M", "1,200" or "240000" as a number: what the customer page's revenue and size
    /// chips accept, since they show "$240K" like the list. Nil when there's no number.
    nonisolated public static func parseCompactNumber(_ text: String) -> Int? {
        var t = text.trimmingCharacters(in: .whitespaces).uppercased()
        t.removeAll { $0 == "$" || $0 == "," || $0 == " " }
        var scale = 1.0
        if t.hasSuffix("K") { scale = 1_000; t.removeLast() }
        else if t.hasSuffix("M") { scale = 1_000_000; t.removeLast() }
        else if t.hasSuffix("B") { scale = 1_000_000_000; t.removeLast() }
        guard let v = Double(t), v >= 0 else { return nil }
        return Int((v * scale).rounded())
    }
}

extension AIRules {
    /// The route summary as Settings › AI shows it: a message that sends people to
    /// "Settings › AI" points to the Providers section below instead, since that's the page.
    public static func routeNoteOnAIPage(_ summary: String) -> String {
        var s = summary
        for pointer in ["An admin can connect one in Settings › AI.", "Connect one in Settings › AI."] {
            s = s.replacingOccurrences(of: pointer, with: "Connect one under Providers below.")
        }
        s = s.replacingOccurrences(of: " (Settings › AI)", with: "")
        return s.replacingOccurrences(of: " in Settings › AI", with: "")
    }
}

/// What an in-place chip field (a release's version and commit, a customer's revenue and size)
/// saves when Return is pressed or it loses focus: the new text, nothing, or an empty value that
/// clears it. A release's version or commit may be empty, so its fields clear; round 2 left them
/// restoring the old value instead (round 3).
public enum ChipFieldSave {
    public static func commit(draft: String, value: String, shown: String, clears: Bool) -> String? {
        let t = draft.trimmingCharacters(in: .whitespaces)
        if t.isEmpty { return clears && !value.isEmpty ? "" : nil }
        return t != value && t != shown ? t : nil
    }
}
