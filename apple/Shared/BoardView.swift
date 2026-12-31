import SwiftUI
import TangentKit

extension AppModel {
    /// Drops issues into a section (a board column or list group), or one swimlane cell of it,
    /// before `beforeId` when given. In manual or priority order the drop also places them,
    /// rewriting the shared rank. Board drags, bulk moves and automation all come here.
    /// `place: false` joins the column and leaves the rank alone. `priority` also takes on that
    /// priority (⌘ on a board in priority order).
    func drop(_ ids: [String], into sectionId: String, lane laneId: String? = nil, before beforeId: String? = nil,
              place: Bool = true, priority: Priority? = nil) {
        guard let target = sections.first(where: { $0.id == sectionId }) else { return }
        let source = sections.first { s in s.issues.contains { $0.id == ids.first } }
        let lane = laneId.flatMap { l in target.lanes.first { $0.id == l } }
        let laneFrom = source?.lanes.first { l in l.issues.contains { $0.id == ids.first } }
        let ordered = lane?.issues ?? target.issues
        var index: Int?
        if place, dropRank != nil {
            let rest = ordered.filter { !ids.contains($0.id) }
            index = beforeId.flatMap { b in rest.firstIndex { $0.id == b } } ?? rest.count
        }
        workspace.move(ids, to: target.value, from: source?.value, ordered: ordered, index: index,
                       lane: lane?.value ?? priority.map { .priority($0) }, laneFrom: laneFrom?.value, rank: dropRank ?? .manual)
    }
}

/// Columns of cards, one per section. Cards drag between columns (setting that column's
/// value) and within a column (manual or priority order). With a sub-grouping the board
/// splits into swimlanes; hidden columns fold into a strip at the end that still takes drops.
struct BoardView: View {
    @Environment(AppModel.self) private var app
    let sections: [IssueSection]
    var compact = false
    #if os(macOS)
    @State private var drag = BoardDrag()
    #endif

    var body: some View {
        #if os(macOS)
        board
            .overlay { BoardLiftedCard() }
            .environment(drag)
            .gesture(DragGesture(minimumDistance: 4, coordinateSpace: .global)
                .onChanged { drag.moved($0, app: app) }
                .onEnded { _ in drag.ended(app: app) })
            .modifier(BoardTestPointer())
        #else
        board
        #endif
    }

    private var board: some View {
        let (shown, hidden) = sections.splitHidden(app.display)
        let lanes = app.workspace.swimlanes(shown)
        return ScrollViewReader { proxy in
            ScrollView(.horizontal) {
                HStack(alignment: .top, spacing: compact ? 10 : 8) {
                    if lanes.isEmpty {
                        ForEach(shown) { section in
                            BoardColumn(section: section, compact: compact)
                        }
                    } else {
                        SwimlaneBoard(columns: shown, lanes: lanes, compact: compact)
                    }
                    if !hidden.isEmpty { HiddenColumns(sections: hidden) }
                }
                .padding(.horizontal, compact ? 12 : 8)
                .padding(.top, 4)
            }
            .scrollIndicators(.automatic)
            .onChange(of: app.focusedIssueId) { _, id in
                if let id { withAnimation(.easeOut(duration: 0.12)) { proxy.scrollTo(id) } }
            }
        }
    }
}

/// Drag payload: the dragged issue ids, comma separated.
private enum DragPayload {
    static let prefix = "tangent-issues:"
    static func encode(_ ids: [String]) -> String { prefix + ids.joined(separator: ",") }
    static func decode(_ s: String) -> [String]? {
        guard s.hasPrefix(prefix) else { return nil }
        return s.dropFirst(prefix.count).split(separator: ",").map(String.init)
    }
}

/// A column header dropped on another column takes its place.
@MainActor
private func dropGroup(_ app: AppModel, _ items: [String], onto sectionId: String) -> Bool {
    guard let g = items.first, g.hasPrefix("tangent-group:") else { return false }
    app.moveGroup(String(g.dropFirst("tangent-group:".count)), to: app.sections.firstIndex { $0.id == sectionId } ?? 0)
    return true
}

@MainActor
private func sectionIcon(_ section: IssueSection, _ ws: Workspace) -> FilterOption.Icon {
    switch section.value {
    case .state: return section.state.map { .state($0) } ?? .glyph("circle-dot-dashed")
    case .priority(let p): return .priority(p)
    case .assignee(let id): return .user(id.flatMap { ws.users[$0] })
    case .label(let id): return .label(id == nil ? nil : section.color)
    case .team(let id): return ws.teams[id].map { .team($0) } ?? .glyph("users")
    case .parent: return .glyph("layers")
    case .project(let id): return id == nil ? .glyph("box") : .label(section.color)
    case .cycle: return .glyph("rotate-ccw")
    case .milestone: return .glyph("diamond")
    case .focus(let b): return .glyph(FocusBucket.glyph(b))
    case .sla: return .glyph("calendar-clock")
    case .customer: return .glyph("building-2")
    case .release: return .glyph("git-branch")
    case .all: return .glyph("list")
    }
}

#if os(macOS)
/// Use the list's four-point drag threshold and keep group identifiers inside Tangent.
private struct ColumnDragSource: NSViewRepresentable {
    let id: String
    let title: String

    func makeNSView(context: Context) -> Handle { Handle() }
    func updateNSView(_ view: Handle, context: Context) {
        view.payload = "tangent-group:" + id
        view.title = title
    }

    final class Handle: NSView, NSDraggingSource {
        var payload = ""
        var title = ""
        private var down: NSEvent?

        override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
            InAppPointer.driving || super.acceptsFirstMouse(for: event)
        }

        override func hitTest(_ point: NSPoint) -> NSView? {
            // Keep secondary clicks on SwiftUI's context menu.
            if let event = NSApp.currentEvent, event.type == .rightMouseDown || event.modifierFlags.contains(.control) { return nil }
            return super.hitTest(point)
        }

        override func mouseDown(with event: NSEvent) { down = event }
        override func mouseUp(with event: NSEvent) { down = nil }
        override func mouseDragged(with event: NSEvent) {
            guard let press = down else { return }
            let p = press.locationInWindow, q = event.locationInWindow
            guard hypot(q.x - p.x, q.y - p.y) > 4 else { return }
            down = nil
            let item = NSPasteboardItem()
            item.setString(payload, forType: .string)
            let drag = NSDraggingItem(pasteboardWriter: item)
            let label = NSAttributedString(string: title, attributes: [
                .font: NSFont.systemFont(ofSize: 13, weight: .medium), .foregroundColor: NSColor.labelColor
            ])
            let size = NSSize(width: min(bounds.width, label.size().width + 20), height: 26)
            let preview = NSImage(size: size, flipped: false) { rect in
                NSColor.controlBackgroundColor.setFill()
                NSBezierPath(roundedRect: rect, xRadius: 6, yRadius: 6).fill()
                label.draw(in: rect.insetBy(dx: 10, dy: 5))
                return true
            }
            let grab = convert(p, from: nil)
            drag.setDraggingFrame(NSRect(x: grab.x - size.width / 2, y: grab.y - 13, width: size.width, height: 26), contents: preview)
            beginDraggingSession(with: [drag], event: press, source: self)
        }

        func draggingSession(_ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext) -> NSDragOperation {
            context == .withinApplication ? [.copy, .move] : []
        }
    }
}
#endif

/// A column's title row: icon, name, count, its menu and "+".
struct BoardColumnHeader: View {
    @Environment(AppModel.self) private var app
    let section: IssueSection

    var body: some View {
        HStack(spacing: 8) {
            FilterOptionIcon(icon: sectionIcon(section, app.workspace)).frame(width: 16, height: 16)
            Text(section.title).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
            Text("\(section.issues.count)").font(.inter(13)).foregroundStyle(Color.cText3).monospacedDigit()
            Spacer()
            Menu {
                menuItems
            } label: {
                Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3).frame(width: 24, height: 24).contentShape(Rectangle())
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().help("Column options")
            Button { app.startNewIssue(in: section) } label: {
                Glyph(name: "plus", size: 14).foregroundStyle(Color.cText3).frame(width: 24, height: 24).contentShape(Rectangle())
            }
            .buttonStyle(.plain).help("New issue in \(section.title)")
        }
        #if os(macOS)
        .padding(.horizontal, 6).frame(height: 46).padding(.bottom, 8)
        #else
        .padding(.horizontal, 6).frame(height: 36)
        #endif
        .contentShape(Rectangle())
        .pointTarget("board-header|" + section.title)
        // Drag a column header onto another column to reorder groups; the menu does the same by steps.
        #if os(macOS)
        .overlay { ColumnDragSource(id: section.id, title: section.title).padding(.trailing, 64) }
        #else
        .draggable("tangent-group:" + section.id) {
            Text(section.title).font(.inter(12.5, .medium)).padding(.horizontal, 10).frame(height: 26)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
        }
        #endif
        .contextMenu { menuItems }
    }

    @ViewBuilder private var menuItems: some View {
        Button("Hide column") { app.display.toggleHidden(section.id) }
        Divider()
        Button("Move left") { app.shiftGroup(section.id, by: -1) }
        Button("Move right") { app.shiftGroup(section.id, by: 1) }
        if !app.display.groupOrder.isEmpty { Button("Reset group order") { app.resetGroupOrder() } }
    }
}

/// Cards of one column (or one swimlane cell), each a drop target that places above it.
struct CardStack: View {
    @Environment(AppModel.self) private var app
    let section: IssueSection
    var laneId: String?
    let issues: [Issue]
    var tail: CGFloat = 60

    var body: some View {
        let ws = app.workspace
        #if os(macOS)
        let zone = BoardDrag.Zone(section: section.id, lane: laneId)
        // Each slot carries its own spacing, so a card that leaves takes it along.
        LazyVStack(spacing: 0) {
            ForEach(issues) { issue in
                BoardCardSlot(id: issue.id, zone: zone) {
                    BoardCard(issue: issue, model: IssueRowModel(issue: issue, in: ws), fields: RowFields(app.display),
                              showStatus: app.display.grouping != .status && app.display.subGrouping != .status)
                }
                .id(issue.id)
            }
            BoardEndGap(zone: zone)
            Color.clear.frame(height: tail)
        }
        #else
        LazyVStack(spacing: 6) {
            ForEach(issues) { issue in
                BoardCard(issue: issue, model: IssueRowModel(issue: issue, in: ws), fields: RowFields(app.display),
                          showStatus: app.display.grouping != .status && app.display.subGrouping != .status)
                    .id(issue.id)
                    .dropDestination(for: String.self) { items, _ in
                        if dropGroup(app, items, onto: section.id) { return true }
                        guard let ids = items.first.flatMap(DragPayload.decode) else { return false }
                        app.drop(ids, into: section.id, lane: laneId, before: issue.id)
                        return true
                    }
            }
            // Space at the end takes drops "at the bottom".
            Color.clear.frame(height: tail)
        }
        #endif
    }
}

struct BoardColumn: View {
    @Environment(AppModel.self) private var app
    let section: IssueSection
    var compact = false
    @State private var targeted = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            BoardColumnHeader(section: section)
            ScrollView(.vertical) {
                CardStack(section: section, issues: section.issues).padding(.bottom, 12)
            }
            .boardOrderNote(section.id)
        }
        .padding(.horizontal, compact ? 6 : 8)
        .frame(width: compact ? 300 : 340)
        .background(RoundedRectangle(cornerRadius: compact ? 10 : 6).fill(targeted ? Color.cSelected.opacity(0.6) : Color.cGroupHeader.opacity(0.45)))
        .dropDestination(for: String.self) { items, _ in
            if dropGroup(app, items, onto: section.id) { return true }
            guard let ids = items.first.flatMap(DragPayload.decode) else { return false }
            app.drop(ids, into: section.id)
            return true
        } isTargeted: { targeted = $0 }
        .boardDrop(section.id)
    }
}

/// Swimlanes: column headers on top, then one collapsible row per lane with a cell per column.
/// Lane headers stay pinned while their row scrolls.
struct SwimlaneBoard: View {
    @Environment(AppModel.self) private var app
    let columns: [IssueSection]
    let lanes: [Swimlane]
    var compact = false

    var body: some View {
        let width: CGFloat = compact ? 300 : 340
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 10) {
                ForEach(columns) { c in
                    BoardColumnHeader(section: c).padding(.horizontal, 6).frame(width: width)
                        .dropDestination(for: String.self) { items, _ in dropGroup(app, items, onto: c.id) }
                }
            }
            ScrollView(.vertical) {
                LazyVStack(alignment: .leading, spacing: 0, pinnedViews: [.sectionHeaders]) {
                    ForEach(lanes) { lane in
                        let collapsed = app.collapsedGroups.contains(AppModel.laneKey(lane.id))
                        Section {
                            if !collapsed {
                                HStack(alignment: .top, spacing: 10) {
                                    ForEach(columns) { c in
                                        SwimlaneCell(section: c, lane: lane).frame(width: width).frame(maxHeight: .infinity)
                                    }
                                }
                                // Every cell of a lane is as tall as its fullest one, so columns read as bands.
                                .fixedSize(horizontal: false, vertical: true)
                                .padding(.bottom, 10)
                            }
                        } header: {
                            LaneHeader(lane: lane, collapsed: collapsed, firstColumn: columns.first)
                        }
                    }
                }
                .padding(.bottom, 12)
            }
        }
    }
}

/// One lane's header band: chevron, lane value, card count; click to collapse.
struct LaneHeader: View {
    @Environment(AppModel.self) private var app
    let lane: Swimlane
    let collapsed: Bool
    let firstColumn: IssueSection?

    var body: some View {
        let section = IssueSection(id: lane.id, title: lane.title, value: lane.value, issues: [], state: lane.state, color: lane.color)
        HStack(spacing: 8) {
            Glyph(name: collapsed ? "chevron-right" : "chevron-down", size: 13).foregroundStyle(Color.cText3)
            FilterOptionIcon(icon: sectionIcon(section, app.workspace)).frame(width: 16, height: 16)
            Text(lane.title).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
            Text("\(lane.count)").font(.inter(13)).foregroundStyle(Color.cText3).monospacedDigit()
            if let c = firstColumn {
                Button { app.startNewIssue(in: c, lane: lane.value) } label: {
                    Glyph(name: "plus", size: 13).foregroundStyle(Color.cText3).frame(width: 22, height: 22).contentShape(Rectangle())
                }
                .buttonStyle(.plain).help("New issue in \(lane.title)")
            }
            Spacer()
        }
        .padding(.horizontal, 10).frame(height: 34)
        .background(Color.cPanel)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        .contentShape(Rectangle())
        .onTapGesture { app.toggleGroup(AppModel.laneKey(lane.id)) }
    }
}

/// One column × lane cell.
struct SwimlaneCell: View {
    @Environment(AppModel.self) private var app
    let section: IssueSection
    let lane: Swimlane
    @State private var targeted = false

    var body: some View {
        CardStack(section: section, laneId: lane.id, issues: lane.cells[section.id] ?? [], tail: 28)
            .boardOrderNote(section.id, lane: lane.id)
            .padding(.horizontal, 6).padding(.top, 6)
            .frame(minHeight: 64, maxHeight: .infinity, alignment: .top)
            .background(RoundedRectangle(cornerRadius: 10).fill(targeted ? Color.cSelected.opacity(0.6) : Color.cGroupHeader.opacity(0.55)))
            .dropDestination(for: String.self) { items, _ in
                if dropGroup(app, items, onto: section.id) { return true }
                guard let ids = items.first.flatMap(DragPayload.decode) else { return false }
                app.drop(ids, into: section.id, lane: lane.id)
                return true
            } isTargeted: { targeted = $0 }
            .boardDrop(section.id, lane: lane.id)
    }
}

/// Hidden columns, folded at the end of the board: name and count only. Cards dropped on a
/// row move into that column without showing it again.
struct HiddenColumns: View {
    @Environment(AppModel.self) private var app
    let sections: [IssueSection]

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text("Hidden columns").font(.inter(13, .medium)).foregroundStyle(Color.cText2)
                .padding(.horizontal, 8).frame(height: 36)
            ForEach(sections) { s in HiddenColumnRow(section: s) }
        }
        .padding(.horizontal, 4).padding(.bottom, 8)
        .frame(width: 236, alignment: .topLeading)
    }
}

private struct HiddenColumnRow: View {
    @Environment(AppModel.self) private var app
    let section: IssueSection
    @State private var targeted = false
    @State private var hover = false

    var body: some View {
        HStack(spacing: 8) {
            FilterOptionIcon(icon: sectionIcon(section, app.workspace)).frame(width: 16, height: 16)
            Text(section.title).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
            Text("\(section.issues.count)").font(.inter(13)).foregroundStyle(Color.cText3).monospacedDigit()
            Spacer()
            if hover {
                Button("Show") { app.display.toggleHidden(section.id) }
                    .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
            }
        }
        .padding(.horizontal, 8).frame(height: 34)
        .background(RoundedRectangle(cornerRadius: 7).fill(targeted ? Color.cSelected : (hover ? Color.cHover : Color.cGroupHeader.opacity(0.55))))
        .contentShape(Rectangle())
        .onHover { hover = $0 }
        .contextMenu { Button("Show column") { app.display.toggleHidden(section.id) } }
        .dropDestination(for: String.self) { items, _ in
            guard let ids = items.first.flatMap(DragPayload.decode) else { return false }
            app.drop(ids, into: section.id)
            return true
        } isTargeted: { targeted = $0 }
        .boardDrop(section.id, folded: true) { targeted = $0 }
    }
}

struct BoardCard: View {
    @Environment(AppModel.self) private var app
    let issue: Issue
    let model: IssueRowModel
    let fields: RowFields
    let showStatus: Bool
    /// Drawn under the pointer while it is dragged.
    var lifted = false
    @State private var hover = false

    var body: some View {
        let ws = app.workspace
        let selected = app.selection.contains(issue.id)
        let focused = app.focusedIssueId == issue.id
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                // Same checkbox as list rows: on hover, and on every card once anything is selected.
                if selected || (hover && !compactPlatform) || !app.selection.isEmpty {
                    SelectBox(checked: selected) { app.select(issue.id, extend: false, toggle: true) }
                }
                if fields.identifier { Text(model.identifier).font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit() }
                #if os(macOS)
                if let id = issue.parentId, let parent = ws.issues[id] {
                    if fields.identifier { Glyph(name: "chevron-right", size: 10).foregroundStyle(Color.cText2) }
                    Text(parent.title).font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
                }
                #endif
                Spacer(minLength: 0)
                if fields.assignee, let agent = model.delegate { AgentFace(agent: agent).help("Delegated to \(agent.signature)").agentHoverCard(agent) }
                if fields.assignee { Avatar(user: issue.assigneeId.flatMap { ws.users[$0] }, size: 18).boardProperty(.assignee, issue, app) }
            }
            HStack(alignment: .firstTextBaseline, spacing: 7) {
                if (showStatus || !compactPlatform) && fields.status, let s = ws.states[issue.stateId] { StatusIcon(state: s).boardProperty(.status, issue, app).alignmentGuide(.firstTextBaseline) { $0[.bottom] - 3 } }
                Text(issue.title).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(2).multilineTextAlignment(.leading)
            }
            let chips = fields.labels ? issue.labelIds.compactMap { ws.labels[$0] } : []
            let extra = (compactPlatform && (fields.created || fields.updated)) || (fields.project && model.project != nil) || (fields.cycle && model.cycle != nil) || (fields.milestone && model.milestone != nil)
                || (fields.links && model.links > 0) || (fields.pullRequests && model.pullRequests > 0) || (fields.sentry && model.sentryURL != nil)
            if (fields.priority && (!compactPlatform || issue.priority != .none)) || !chips.isEmpty || (fields.due && model.due != nil) || (fields.estimate && model.estimate != nil) || extra {
                FlowLayout(spacing: 5) {
                    if fields.priority, !compactPlatform || issue.priority != .none {
                        PriorityIcon(priority: issue.priority).padding(.horizontal, 5).frame(height: compactPlatform ? 22 : 24)
                            .overlay(RoundedRectangle(cornerRadius: compactPlatform ? 5 : 12).strokeBorder(Color.cBorder, lineWidth: 1))
                            .boardProperty(.priority, issue, app)
                    }
                    if fields.due, let due = model.due {
                        CardChip { Glyph(name: "calendar-clock", size: 12); Text(due) }
                            .foregroundStyle(DueColors.hex(model.dueTone).map { Color(hexString: $0) } ?? Color.cText2)
                            .boardProperty(.dueDate, issue, app)
                    }
                    if fields.estimate, let e = model.estimateText { CardChip { Text(e) }.foregroundStyle(Color.cText2).boardProperty(.estimate, issue, app) }
                    ForEach(chips) { l in CardChip { LabelDot(color: l.color); Text(l.name) }.foregroundStyle(Color.cText2).help(ws.labelTooltip(l.id) ?? l.name).boardProperty(.labels, issue, app) }
                    #if !os(macOS)
                    if fields.created { CardChip { Glyph(name: "calendar", size: 12); Text(model.date) }.foregroundStyle(Color.cText2).help("Created") }
                    if fields.updated { CardChip { Glyph(name: "history", size: 12); Text(model.updated) }.foregroundStyle(Color.cText2).help("Updated") }
                    #endif
                    if fields.project, let p = model.project { CardChip { LabelDot(color: p.color); Text(p.name) }.foregroundStyle(Color.cText2).boardProperty(.project, issue, app) }
                    if fields.cycle, let c = model.cycle { CardChip { Glyph(name: "rotate-ccw", size: 12); Text(c) }.foregroundStyle(Color.cText2).boardProperty(.cycle, issue, app) }
                    if fields.milestone, let m = model.milestone { CardChip { Glyph(name: "diamond", size: 12); Text(m) }.foregroundStyle(Color.cText2).boardProperty(.milestone, issue, app) }
                    if fields.links, model.links > 0 { CardChip { Glyph(name: "link", size: 12); Text("\(model.links)") }.foregroundStyle(Color.cText2) }
                    if fields.pullRequests, model.pullRequests > 0 { CardChip { Glyph(name: "git-pull-request", size: 12); Text("\(model.pullRequests)") }.foregroundStyle(Color.cText2) }
                    if fields.sentry, model.sentryURL != nil {
                        Button { app.openSentry(issue.id) } label: { CardChip { Glyph(name: "activity", size: 12) }.foregroundStyle(Color(hexString: "#8D63C9")) }
                            .buttonStyle(.plain).help(RowRenderer.sentryTip)
                    }
                }
            }
            #if os(macOS)
            if fields.created || fields.updated {
                HStack(spacing: 10) {
                    if fields.created { Text("Created \(model.date)") }
                    if fields.updated { Text("Updated \(model.updated)") }
                }
                .font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
            }
            #endif
        }
        .padding(.horizontal, 12).padding(.vertical, 10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 8).fill(selected && !lifted ? Color.cSelected : (hover ? Color.cHover : Color.cPanelRaised)))
        // The keyboard cursor reads as a firm outline, a selection as a filled card.
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(focused ? Color.cText3 : (selected ? Color.cBorderStrong : Color.cBorder), lineWidth: focused ? 1.5 : 1))
        .shadow(color: .black.opacity(compactPlatform ? 0.04 : 0), radius: 1, y: 1)
        .contentShape(RoundedRectangle(cornerRadius: 8))
        .onAppear { app.sync.prefetch([.issue(issue.id)]) }
        .onHover { h in
            hover = h
            if h { app.boardUI.hoveredIssueId = issue.id } else if app.boardUI.hoveredIssueId == issue.id { app.boardUI.hoveredIssueId = nil }
        }
        .onTapGesture { open() }
        // The list row's right-click menu, for this card or the selection holding it.
        .contextMenu { IssueContextMenuItems(issueId: issue.id) }
        #if !os(macOS)
        .draggable(DragPayload.encode(selected ? app.selection : [issue.id])) {
            Text(app.selection.count > 1 && selected ? "\(app.selection.count) issues" : model.identifier)
                .font(.inter(12.5, .medium)).padding(.horizontal, 10).frame(height: 26)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
        }
        #endif
    }

    private var compactPlatform: Bool {
        #if os(macOS)
        false
        #else
        true
        #endif
    }

    private func open() {
        #if os(macOS)
        let mods = NSEvent.modifierFlags
        if mods.contains(.command) { app.select(issue.id, extend: false, toggle: true); return }
        if mods.contains(.shift) { app.select(issue.id, extend: true, toggle: false); return }
        #endif
        app.clearSelection()
        app.open(issue.id)
    }
}

/// A card's selection box, matching the list's leading-gutter checkbox.
private struct SelectBox: View {
    let checked: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            ZStack {
                RoundedRectangle(cornerRadius: 4).fill(checked ? Color.cAccent : Color.cPanelRaised)
                RoundedRectangle(cornerRadius: 4).strokeBorder(checked ? Color.cAccent : Color.cBorderStrong, lineWidth: 1)
                if checked { Glyph(name: "check", size: 11).foregroundStyle(Color.white) }
            }
            .frame(width: 16, height: 16)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).help(checked ? "Deselect" : "Select")
    }
}

private struct CardChip<Content: View>: View {
    @ViewBuilder let content: Content
    var body: some View {
        HStack(spacing: 5) { content }
            .font(.inter(12)).lineLimit(1).padding(.horizontal, 8).frame(height: 24)
            .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

extension FocusBucket {
    /// Board column glyph for a My issues bucket.
    static func glyph(_ b: FocusBucket) -> String {
        switch b {
        case .urgent: "flag"
        case .sla: "calendar-clock"
        case .blocked: "octagon-x"
        case .cycle: "rotate-ccw"
        case .started, .todo, .triage, .backlog: "circle-dot-dashed"
        case .closed: "check"
        }
    }
}

private extension View {
    /// Resolve the anchor at click time so scrolling a large board doesn't
    /// publish geometry changes for every visible chip.
    @ViewBuilder func boardProperty(_ field: IssueProperty, _ issue: Issue, _ app: AppModel) -> some View {
        #if os(macOS)
        contentShape(Rectangle()).onTapGesture(coordinateSpace: .global) { point in
            if NSEvent.modifierFlags.contains(.command) { app.select(issue.id, extend: false, toggle: true) }
            else if NSEvent.modifierFlags.contains(.shift) { app.select(issue.id, extend: true, toggle: false) }
            else {
                app.presentProperty(field, ids: app.contextTargets(issue.id),
                                    at: CGRect(x: point.x - 8, y: point.y - 12, width: 16, height: 24))
            }
        }
        #else
        self
        #endif
    }
}
