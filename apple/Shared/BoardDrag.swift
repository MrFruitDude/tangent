import SwiftUI
import TangentKit
#if os(macOS)
import AppKit

/// Dragging cards on the Mac board. The card itself lifts and follows the pointer, its old place
/// closes up, and the column under it says what a drop will do: a gap where the card lands when
/// the drop places it, or the board's ordering when it doesn't. It is an in-window gesture, not a
/// system drag session, so there is no "+" badge, no snapshot and no fly-back.
@MainActor
@Observable
final class BoardDrag {
    /// One column, one swimlane cell of it, or a folded column.
    struct Zone: Hashable {
        let section: String
        var lane: String? = nil
        var folded = false
    }

    struct Target: Equatable {
        let zone: Zone
        /// The card the drop lands above; nil is the end of the column.
        var before: String?
        /// The drop places the card at `before` (manual order, or priority order with ⌘).
        var places: Bool
    }

    private(set) var ids: [String] = []
    private(set) var cardId: String?
    private(set) var home: Zone?
    private(set) var size: CGSize = .zero
    private(set) var target: Target?
    private(set) var commandHeld = false
    /// Read by the floating card only, so a move redraws nothing else.
    private(set) var pointer: CGPoint = .zero
    private(set) var grab: CGSize = .zero

    // Geometry in window coordinates. Not observed: scrolling updates it all the time.
    @ObservationIgnored var zones: [Zone: CGRect] = [:]
    @ObservationIgnored var cards: [String: (zone: Zone, frame: CGRect)] = [:]
    @ObservationIgnored private var monitor: Any?
    @ObservationIgnored private var scroller: Task<Void, Never>?
    @ObservationIgnored private var cancelled = false

    var active: Bool { cardId != nil }

    #if DEBUG
    @ObservationIgnored static weak var latest: BoardDrag?
    func holdCommand(_ app: AppModel) { commandHeld = true; retarget(app) }
    #endif

    /// The card's old place closes once it is over another column.
    func leavesGapClosed(_ id: String) -> Bool { ids.contains(id) && target.map { $0.zone != home || $0.places } ?? false }

    func moved(_ value: DragGesture.Value, app: AppModel) {
        guard !cancelled else { return }
        if cardId == nil {
            guard let hit = cards.first(where: { $0.value.frame.contains(value.startLocation) && (zones[$0.value.zone]?.contains(value.startLocation) ?? false) }) else { cancelled = true; return }
            begin(hit.key, hit.value.zone, hit.value.frame, at: value.startLocation, app: app)
        }
        pointer = value.location
        retarget(app)
    }

    func ended(app: AppModel) {
        defer { stop(); cancelled = false }
        guard active, let target else { return }
        let ids = ids, sameColumn = target.zone == home
        if target.places {
            let priority = app.display.ordering == .priority && commandHeld ? landingPriority(target, app) : nil
            app.drop(ids, into: target.zone.section, lane: target.zone.lane, before: target.before, priority: priority)
        } else if !sameColumn {
            app.drop(ids, into: target.zone.section, lane: target.zone.lane, place: false)
        }
    }

    private func begin(_ id: String, _ zone: Zone, _ frame: CGRect, at start: CGPoint, app: AppModel) {
        ids = app.selection.contains(id) ? app.selection : [id]
        home = zone
        size = frame.size
        grab = CGSize(width: start.x - frame.minX, height: start.y - frame.minY)
        commandHeld = NSEvent.modifierFlags.contains(.command)
        cardId = id
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .flagsChanged]) { [weak self, weak app] event in
            let escape = event.type == .keyDown && event.keyCode == 53, command = event.modifierFlags.contains(.command)
            let consumed = event.type == .keyDown
            MainActor.assumeIsolated {
                guard let self, let app else { return }
                if escape { self.stop(); self.cancelled = true } else if self.commandHeld != command { self.commandHeld = command; self.retarget(app) }
            }
            return consumed ? nil : event
        }
        // Near an edge the column or board scrolls along while the pointer rests there.
        scroller = Task { [weak self, weak app] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(16))
                guard let self, let app, self.active, !Task.isCancelled else { return }
                if self.scrollAtEdges() { self.retarget(app) }
            }
        }
    }

    private func stop() {
        if let monitor { NSEvent.removeMonitor(monitor) }
        monitor = nil
        scroller?.cancel()
        scroller = nil
        cardId = nil
        ids = []
        target = nil
        home = nil
    }

    private func retarget(_ app: AppModel) {
        guard active else { return }
        let next = zones.first { $0.value.contains(pointer) }.map { zone, _ in
            let places = !zone.folded && (app.display.ordering == .manual || (Self.commandPlaces(app) && commandHeld))
            return Target(zone: zone, before: places ? landing(in: zone) : nil, places: places)
        }
        // Cards slide only when the target changes, not on every move of the pointer.
        if next != target { withAnimation(.easeOut(duration: 0.14)) { target = next } }
    }

    /// The first card whose middle is below the pointer. The gap that opens pushes that card further
    /// down, so the answer stays the same while the pointer rests.
    private func landing(in zone: Zone) -> String? {
        cards.filter { $0.value.zone == zone && !ids.contains($0.key) && $0.value.frame.midY > pointer.y }
            .min { $0.value.frame.minY < $1.value.frame.minY }?.key
    }

    /// ⌘ also changes the priority to that of the neighbour. Not with swimlanes, whose lane is the second value.
    static func commandPlaces(_ app: AppModel) -> Bool {
        app.display.ordering == .priority && !app.display.reverse && app.display.grouping != .priority && app.display.subGrouping == .none
    }

    private func landingPriority(_ target: Target, _ app: AppModel) -> Priority? {
        if let before = target.before { return app.workspace.issues[before]?.priority }
        return app.sections.first { $0.id == target.zone.section }?.issues.last { !ids.contains($0.id) }?.priority
    }

    // MARK: Scrolling at the edges

    private func scrollAtEdges() -> Bool {
        guard let window = NSApp.keyWindow ?? NSApp.mainWindow, let content = window.contentView else { return false }
        let point = content.convert(CGPoint(x: pointer.x, y: content.isFlipped ? pointer.y : content.bounds.height - pointer.y), to: nil)
        var view = content.superview?.hitTest(content.superview!.convert(point, from: nil)) ?? content.hitTest(point)
        var scrolled = false
        while let current = view {
            if let scroll = current as? NSScrollView { scrolled = Self.nudge(scroll, toward: point) || scrolled }
            view = current.superview
        }
        return scrolled
    }

    private static func nudge(_ scroll: NSScrollView, toward point: CGPoint) -> Bool {
        guard let document = scroll.documentView else { return false }
        let clip = scroll.contentView, p = clip.convert(point, from: nil), visible = clip.bounds
        func step(_ value: CGFloat, _ low: CGFloat, _ high: CGFloat) -> CGFloat {
            let edge: CGFloat = 48
            if value < low + edge { return -min(14, (low + edge - value) / 3) }
            if value > high - edge { return min(14, (value - high + edge) / 3) }
            return 0
        }
        var origin = visible.origin
        if document.frame.width > visible.width + 1 { origin.x += step(p.x, visible.minX, visible.maxX) }
        if document.frame.height > visible.height + 1 { origin.y += step(p.y, visible.minY, visible.maxY) }
        origin.x = min(max(origin.x, 0), max(0, document.frame.width - visible.width))
        origin.y = min(max(origin.y, 0), max(0, document.frame.height - visible.height))
        guard abs(origin.x - visible.origin.x) > 0.5 || abs(origin.y - visible.origin.y) > 0.5 else { return false }
        clip.scroll(to: origin)
        scroll.reflectScrolledClipView(clip)
        return true
    }
}

private struct BoardDropZone: ViewModifier {
    @Environment(BoardDrag.self) private var drag
    let zone: BoardDrag.Zone
    var targeted: ((Bool) -> Void)?

    func body(content: Content) -> some View {
        content
            .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { drag.zones[zone] = $0 }
            .onDisappear { drag.zones[zone] = nil }
            #if DEBUG
            .onAppear { BoardDrag.latest = drag }
            #endif
            .onChange(of: drag.target?.zone == zone) { _, over in targeted?(over) }
    }
}

/// A card's slot in its column: it reports where the card is, closes up when the card has moved
/// to another place, and opens a gap above it when the drop would land there.
struct BoardCardSlot<Content: View>: View {
    @Environment(BoardDrag.self) private var drag
    let id: String
    let zone: BoardDrag.Zone
    @ViewBuilder var content: Content

    var body: some View {
        let lifted = drag.ids.contains(id), closed = drag.leavesGapClosed(id)
        VStack(spacing: 0) {
            if let t = drag.target, t.places, t.zone == zone, t.before == id { BoardGap(height: drag.size.height).padding(.bottom, 6) }
            content
                .opacity(lifted ? 0 : 1)
                .background { if lifted && !closed { BoardGap(height: nil) } }
                .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { drag.cards[id] = (zone, $0) }
                .onDisappear { if drag.cards[id]?.zone == zone { drag.cards[id] = nil } }
                .frame(height: closed ? 0 : nil, alignment: .top)
                .clipped(antialiased: closed)
                // The stack's spacing goes with the card.
                .padding(.bottom, closed ? 0 : 6)
        }
    }
}

struct BoardGap: View {
    let height: CGFloat?
    var body: some View {
        RoundedRectangle(cornerRadius: 8).fill(Color.cHover).frame(height: height).frame(maxWidth: .infinity)
    }
}

/// The gap at the end of a column.
struct BoardEndGap: View {
    @Environment(BoardDrag.self) private var drag
    let zone: BoardDrag.Zone
    var body: some View {
        if let t = drag.target, t.places, t.zone == zone, t.before == nil { BoardGap(height: drag.size.height) }
    }
}

/// Over a column that a drop joins without choosing a place: the cards fade and the column says
/// how it is ordered.
struct BoardOrderNote: ViewModifier {
    @Environment(AppModel.self) private var app
    @Environment(BoardDrag.self) private var drag
    let zone: BoardDrag.Zone
    var roomy = true

    func body(content: Content) -> some View {
        let over = drag.target.map { $0.zone == zone && !$0.places && drag.home != zone } ?? false
        content
            .opacity(over ? 0.12 : 1)
            .overlay {
                if over {
                    VStack(spacing: 5) {
                        Text("Board ordered by \(app.display.ordering.title.lowercased())").font(.inter(13, .semibold)).foregroundStyle(Color.cText)
                        if roomy, BoardDrag.commandPlaces(app) {
                            Text("Hold ⌘ to also change priority").font(.inter(12)).foregroundStyle(Color.cText2)
                        }
                    }
                    .multilineTextAlignment(.center).padding(.horizontal, 12).transition(.opacity)
                    .accessibilityHidden(true)
                }
            }
    }
}

/// Test runs keep Tangent in the background, where SwiftUI ignores gestures. Only they need this.
struct BoardTestPointer: ViewModifier {
    func body(content: Content) -> some View {
        #if DEBUG
        content.allowsWindowActivationEvents(ProcessInfo.processInfo.environment["TANGENT_AUTOMATION_PORT"] != nil)
        #else
        content
        #endif
    }
}

/// The lifted card under the pointer, drawn over the whole board.
struct BoardLiftedCard: View {
    @Environment(AppModel.self) private var app
    @Environment(BoardDrag.self) private var drag

    var body: some View {
        GeometryReader { geo in
            if let id = drag.cardId, let issue = app.workspace.issues[id] {
                let origin = geo.frame(in: .global).origin
                BoardCard(issue: issue, model: IssueRowModel(issue: issue, in: app.workspace), fields: RowFields(app.display),
                          showStatus: app.display.grouping != .status && app.display.subGrouping != .status, lifted: true)
                    .frame(width: drag.size.width)
                    // One shape casts the shadow, not each word on the card.
                    .compositingGroup()
                    .shadow(color: .black.opacity(0.16), radius: 10, y: 4)
                    .overlay(alignment: .topTrailing) {
                        if drag.ids.count > 1 {
                            Text("\(drag.ids.count)").font(.inter(11.5, .semibold)).foregroundStyle(.white).monospacedDigit()
                                .padding(.horizontal, 6).frame(minWidth: 20, minHeight: 20)
                                .background(Color.cAccent, in: Capsule()).offset(x: 7, y: -7)
                        }
                    }
                    .offset(x: drag.pointer.x - drag.grab.width - origin.x, y: drag.pointer.y - drag.grab.height - origin.y)
            }
        }
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}
#endif

extension View {
    /// A place cards can be dropped. On iOS the system's drag and drop does this.
    @ViewBuilder func boardDrop(_ section: String, lane: String? = nil, folded: Bool = false, targeted: ((Bool) -> Void)? = nil) -> some View {
        #if os(macOS)
        modifier(BoardDropZone(zone: .init(section: section, lane: lane, folded: folded), targeted: targeted))
        #else
        self
        #endif
    }

    @ViewBuilder func boardOrderNote(_ section: String, lane: String? = nil) -> some View {
        #if os(macOS)
        modifier(BoardOrderNote(zone: .init(section: section, lane: lane), roomy: lane == nil))
        #else
        self
        #endif
    }
}
