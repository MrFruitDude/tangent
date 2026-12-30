import Foundation
import Observation
import TangentKit

/// Per-window state for list and board interaction: find in view, peek, and what the pointer
/// is over (peek opens on the hovered issue or project).
@MainActor
@Observable
final class BoardUIState {
    /// Find in view (⌘F): nil when the find field is closed.
    var find: String?
    /// The issue or project shown in the peek pane (Space).
    var peekIssueId: String?
    var peekProjectId: String?
    /// When Space opened the peek; releasing it later than `holdThreshold` closes it again (hold to peek).
    @ObservationIgnored var peekOpenedAt: Date?
    /// What the pointer is over. Not observed: only the keyboard reads it.
    @ObservationIgnored var hoveredIssueId: String? { didSet { if let id = hoveredIssueId, id != oldValue { onHover?(id) } } }
    /// Fetches the issue under the pointer ahead of a click (set by `AppModel`).
    @ObservationIgnored var onHover: ((String) -> Void)?
    @ObservationIgnored var hoveredProjectId: String?

    static let holdThreshold: TimeInterval = 0.35

    var peekOpen: Bool { peekIssueId != nil || peekProjectId != nil }
    /// The find text when the field holds a query.
    var activeFind: String? { find.flatMap { $0.trimmingCharacters(in: .whitespaces).isEmpty ? nil : $0 } }

    func closePeek() { peekIssueId = nil; peekProjectId = nil; peekOpenedAt = nil }
    /// Leaving a page closes find and peek.
    func reset() { find = nil; closePeek(); hoveredIssueId = nil; hoveredProjectId = nil }
}

extension AppModel {
    // MARK: Board geometry

    /// Shown board columns and the hidden ones folded at the end (hiding is a board option).
    var boardColumns: (shown: [IssueSection], hidden: [IssueSection]) {
        display.layout == .board ? sections.splitHidden(display) : (sections, [])
    }

    /// The collapse key of a board swimlane.
    static func laneKey(_ laneId: String) -> String { "lane:" + laneId }
    /// The collapse key of a list sub-group (a lane inside one group).
    static func subgroupKey(_ sectionId: String, _ laneId: String) -> String { sectionId + "|" + laneId }

    /// The board as rows of cells: lanes (one when there is no sub-grouping) × shown columns,
    /// collapsed lanes skipped. What keyboard navigation walks.
    var boardGrid: [[[String]]] {
        let columns = boardColumns.shown
        let lanes = workspace.swimlanes(columns)
        if lanes.isEmpty { return [columns.map { $0.issues.map(\.id) }] }
        return lanes.filter { !collapsedGroups.contains(Self.laneKey($0.id)) }.map { lane in
            columns.map { (lane.cells[$0.id] ?? []).map(\.id) }
        }
    }

    /// Board issue ids in reading order (lane, then column, then card): what J/K, ⇧-click
    /// ranges and ⌘A use on a board. Hidden columns are left out.
    var boardIssueIds: [String] {
        var seen = Set<String>()
        return boardGrid.flatMap { $0.flatMap { $0 } }.filter { seen.insert($0).inserted }
    }

    /// Arrow keys and J/K on a board: up and down within a column (continuing into the next
    /// lane), left and right to the nearest column with cards, keeping the row.
    func boardMove(dx: Int, dy: Int) {
        let grid = boardGrid
        guard let start = grid.lazy.flatMap({ $0 }).first(where: { !$0.isEmpty })?.first else { return }
        guard let f = focusedIssueId, let pos = Self.find(f, in: grid) else { focusedIssueId = start; return }
        var (lane, col, row) = pos
        if dx != 0 {
            var c = col + dx
            while grid[lane].indices.contains(c), grid[lane][c].isEmpty { c += dx }
            guard grid[lane].indices.contains(c) else { return }
            col = c
            row = min(row, grid[lane][c].count - 1)
        } else if dy != 0 {
            let r = row + dy
            if grid[lane][col].indices.contains(r) {
                row = r
            } else {
                // Off the end of a cell: the same column in the next lane that has cards.
                var l = lane + (dy > 0 ? 1 : -1)
                while grid.indices.contains(l), grid[l][col].isEmpty { l += dy > 0 ? 1 : -1 }
                guard grid.indices.contains(l) else { return }
                lane = l
                row = dy > 0 ? 0 : grid[l][col].count - 1
            }
        }
        focusedIssueId = grid[lane][col][row]
        if boardUI.peekIssueId != nil { boardUI.peekIssueId = focusedIssueId }
    }

    private static func find(_ id: String, in grid: [[[String]]]) -> (Int, Int, Int)? {
        for (l, lane) in grid.enumerated() {
            for (c, cell) in lane.enumerated() { if let r = cell.firstIndex(of: id) { return (l, c, r) } }
        }
        return nil
    }

    /// Collapses every swimlane, or expands them all when they are all collapsed (T).
    func toggleAllLanes() -> Bool {
        let lanes = workspace.swimlanes(boardColumns.shown)
        guard !lanes.isEmpty else { return false }
        let keys = lanes.map { Self.laneKey($0.id) }
        if keys.allSatisfy(collapsedGroups.contains) { collapsedGroups.subtract(keys) } else { collapsedGroups.formUnion(keys) }
        return true
    }

    // MARK: Ordering

    /// The rank a drop rewrites in the current ordering: manual order, or the shared priority
    /// rank; nil when the ordering is not something a drag can set (title, dates, reversed).
    var dropRank: RankField? {
        switch display.ordering {
        case .manual: .manual
        case .priority where !display.reverse: .priority
        default: nil
        }
    }

    /// Alt-↑/↓ (one step) and Alt-Shift-↑/↓ (top, bottom): moves the targeted issues inside
    /// their own column, cell or group. Manual ordering only; one batch per group.
    @discardableResult
    func reorderTargets(_ r: Reorder) -> Bool {
        guard display.ordering == .manual, openIssueId == nil else { return false }
        // False when nothing moved (already at the top, say), so the key falls through.
        return workspace.reorder(Set(targetIssueIds), in: sections, r)
    }

    // MARK: Peek

    /// Space: toggles the peek pane for the hovered issue (else the focused one) or, on a
    /// projects page, the hovered project.
    func togglePeek() -> Bool {
        if boardUI.peekOpen { boardUI.closePeek(); return true }
        let ws = workspace
        if destination.isList {
            let id = boardUI.hoveredIssueId.flatMap { ws.issues[$0] != nil ? $0 : nil } ?? focusedIssueId
            guard let id, ws.issues[id] != nil else { return false }
            boardUI.peekIssueId = id
        } else if case .projects = destination, let p = boardUI.hoveredProjectId ?? projectUI.selection.first, ws.projects[p] != nil {
            boardUI.peekProjectId = p
        } else {
            return false
        }
        boardUI.peekOpenedAt = Date()
        return true
    }

    /// Space released: a long press only showed the peek while held.
    func peekKeyReleased(at now: Date = Date()) {
        guard let opened = boardUI.peekOpenedAt else { return }
        boardUI.peekOpenedAt = nil
        if now.timeIntervalSince(opened) >= BoardUIState.holdThreshold { boardUI.closePeek() }
    }

    // MARK: Find in view

    /// ⌘F on a list, board or the inbox.
    func openFind() -> Bool {
        guard (destination.isList || destination == .inbox), openIssueId == nil else { return false }
        if boardUI.find == nil { boardUI.find = "" }
        return true
    }

    /// Sections narrowed by find in view.
    func applyFind(_ sections: [IssueSection]) -> [IssueSection] {
        guard let q = boardUI.activeFind else { return sections }
        return workspace.find(sections, q, keepEmpty: display.showEmptyGroups)
    }

    // MARK: Layout

    /// List ⇄ board. Boards default to manual order: switching to a board takes manual order
    /// unless an ordering was picked for this view, and switching back restores the view's default.
    func setLayout(_ layout: ViewLayout) {
        var d = display
        guard d.layout != layout else { return }
        let base = defaultDisplay(viewKey)
        if layout == .board, d.ordering == base.ordering { d.ordering = .manual }
        if layout == .list, d.ordering == .manual, base.ordering != .manual, base.layout == .list { d.ordering = base.ordering }
        d.layout = layout
        display = d
    }
}
