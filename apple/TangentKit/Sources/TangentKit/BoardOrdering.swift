import Foundation

// List and board interaction: swimlanes (a second grouping dimension), hidden board columns,
// the two shared ranks (manual `sort_order`, priority `priority_sort_order`), keyboard
// reordering, keyboard status changes that land on top, and find in view.

/// Which shared rank a drop or a keyboard nudge rewrites.
public enum RankField: String, Sendable {
    /// `sort_order`: manual ordering, the board default.
    case manual = "sort_order"
    /// `priority_sort_order`: the relative order inside priority-ordered views.
    case priority = "priority_sort_order"
}

/// Keyboard reordering inside a manually ordered section.
public enum Reorder: String, CaseIterable, Sendable {
    case up, down, top, bottom
}

/// One board row when a sub-grouping is on: a lane value, with a cell per column.
public struct Swimlane: Identifiable, Hashable, Sendable {
    public let id: String
    public var title: String
    public var value: SectionValue
    public var state: WorkflowState?
    public var color: String?
    /// Issues per column, keyed by the column's section id.
    public var cells: [String: [Issue]] = [:]
    public var count: Int { cells.values.reduce(0) { $0 + $1.count } }
}

extension DisplayOptions {
    /// Hides a board column, or shows it again.
    public mutating func toggleHidden(_ sectionId: String) {
        if let i = hiddenGroups.firstIndex(of: sectionId) { hiddenGroups.remove(at: i) } else { hiddenGroups.append(sectionId) }
    }

    /// Sub-groupings offered next to the current grouping (never the same dimension twice).
    public var subGroupingChoices: [IssueGrouping] {
        IssueGrouping.available.filter { $0 != grouping && $0 != .focus }
    }
}

extension Array where Element == IssueSection {
    /// Board columns in view order, and the hidden ones that fold away at the end.
    public func splitHidden(_ display: DisplayOptions) -> (shown: [IssueSection], hidden: [IssueSection]) {
        guard !display.hiddenGroups.isEmpty else { return (self, []) }
        let hidden = Set(display.hiddenGroups)
        return (filter { !hidden.contains($0.id) }, filter { hidden.contains($0.id) })
    }
}

extension Workspace {
    // MARK: Swimlanes

    /// Fills `lanes` on every section from `display.subGrouping`. Lanes come from grouping all
    /// matched issues once, so every section has the same lanes in the same order (board rows
    /// line up); each lane keeps its section's issue order.
    func addLanes(_ sections: inout [IssueSection], _ matched: [Issue], display: DisplayOptions, teamId: String?, view: ViewFilter, now: Date) {
        let sub = display.subGrouping
        guard sub != .none, sub != display.grouping, !sections.isEmpty else { return }
        let inView = Set(sections.flatMap { $0.issues.map(\.id) })
        let canonical = group(matched.filter { inView.contains($0.id) }, by: sub, teamId: teamId, showEmpty: display.showEmptySubGroups, view: view, now: now)
        let members = canonical.map { Set($0.issues.map(\.id)) }
        for i in sections.indices {
            sections[i].lanes = canonical.enumerated().map { n, lane in
                var l = lane
                l.issues = sections[i].issues.filter { members[n].contains($0.id) }
                return l
            }
        }
    }

    /// Board rows for sub-grouped sections: one per lane, in lane order, with a cell per column.
    public func swimlanes(_ sections: [IssueSection]) -> [Swimlane] {
        guard let first = sections.first(where: { !$0.lanes.isEmpty }) else { return [] }
        var rows = first.lanes.map { Swimlane(id: $0.id, title: $0.title, value: $0.value, state: $0.state, color: $0.color) }
        let index = Dictionary(uniqueKeysWithValues: rows.enumerated().map { ($1.id, $0) })
        for s in sections {
            for lane in s.lanes { if let r = index[lane.id] { rows[r].cells[s.id] = lane.issues } }
        }
        return rows
    }

    // MARK: Ranks

    /// New rank values for `ids` dropped at `index` of `ordered` (the target's issues, in view
    /// order): spaced between the new neighbours (higher rank comes first), or, when the
    /// neighbours tie, the whole run renumbered. In a priority ordering a drop changes priority
    /// only when the issues land strictly between two cards that share a priority other than
    /// their own (so they stay where they were dropped); a drop at either end of a list, on a
    /// boundary between priorities or into an empty column keeps each issue's priority. Moving
    /// into another priority group (`target`) sets that group's priority through the section
    /// value; the rank is then taken among that group.
    struct Placement {
        var rank: RankField
        var values: [String: Double]
        var priority: Priority?
        var others: [Mutation]

        func moved(_ issue: Issue) -> Row {
            var row: Row = [:]
            if let v = values[issue.id] { row[rank.rawValue] = .number(v) }
            if let priority, priority != issue.priority { row["priority"] = .from(priority.rawValue) }
            return row
        }
    }

    /// The priority a priority-ordered drop gives the moved issues: the shared priority of the
    /// cards just above and just below, when both exist and agree; otherwise none (each issue
    /// keeps its own). `Placement.moved` skips issues already at that priority.
    static func landingPriority(above: Priority?, below: Priority?) -> Priority? {
        guard let above, let below, above == below else { return nil }
        return above
    }

    func placement(_ ids: [String], into ordered: [Issue], at index: Int, rank: RankField, target: Priority? = nil) -> Placement {
        let moving = Set(ids)
        let rest = ordered.filter { !moving.contains($0.id) }
        let i = min(max(index, 0), rest.count)
        func key(_ issue: Issue) -> Double { rank == .manual ? issue.sortOrder : issue.prioritySortOrder }
        // The run the issues join: the whole list, or, by priority, the issues of the priority
        // they end up with (the group they move to, where they land, or their own).
        var priority: Priority?
        var run = rest
        var at = i
        if rank == .priority {
            let own = ids.lazy.compactMap { id in self.issues[id]?.priority ?? ordered.first { $0.id == id }?.priority }.first
            if target == nil {
                priority = Self.landingPriority(above: i > 0 ? rest[i - 1].priority : nil, below: i < rest.count ? rest[i].priority : nil)
            }
            if let p = target ?? priority ?? own {
                at = rest.prefix(i).filter { $0.priority == p }.count
                run = rest.filter { $0.priority == p }
            }
        }
        let above = at > 0 ? key(run[at - 1]) : nil
        let below = at < run.count ? key(run[at]) : nil
        let n = Double(ids.count + 1)
        let hi = above ?? ((below ?? 0) + n)
        let lo = below ?? ((above ?? n) - n)
        let step = (hi - lo) / n
        if step.magnitude > 1e-9 {
            let values = Dictionary(uniqueKeysWithValues: ids.enumerated().map { ($1, hi - step * Double($0 + 1)) })
            return Placement(rank: rank, values: values, priority: priority, others: [])
        }
        // Neighbours share a rank: renumber the run around the dropped issues.
        let final = Array(run.prefix(at).map(\.id)) + ids + run.suffix(from: at).map(\.id)
        let base = (run.map(key).min() ?? 0)
        var values: [String: Double] = [:]
        for (k, id) in final.enumerated() { values[id] = base + Double(final.count - k) }
        let others = run.compactMap { issue -> Mutation? in
            guard let v = values[issue.id], v != key(issue) else { return nil }
            return Mutation(entity: Issue.entity, id: issue.id, kind: "update", data: [rank.rawValue: .number(v)])
        }
        return Placement(rank: rank, values: values.filter { moving.contains($0.key) }, priority: priority, others: others)
    }

    // MARK: Keyboard reordering

    /// Where `ids` go among the other issues of `ordered` for a keyboard reorder: one step up or
    /// down (a selected run moves as a block), or to the top or bottom. Nil when nothing moves.
    public static func reorderIndex(_ ids: Set<String>, in ordered: [Issue], _ r: Reorder) -> Int? {
        guard let first = ordered.firstIndex(where: { ids.contains($0.id) }),
              let last = ordered.lastIndex(where: { ids.contains($0.id) }) else { return nil }
        let rest = ordered.filter { !ids.contains($0.id) }
        let beforeFirst = ordered[..<first].filter { !ids.contains($0.id) }.count
        let beforeLast = ordered[..<last].filter { !ids.contains($0.id) }.count
        let index = switch r {
        case .top: 0
        case .bottom: rest.count
        case .up: max(beforeFirst - 1, 0)
        case .down: min(beforeLast + 1, rest.count)
        }
        let moved = ordered.filter { ids.contains($0.id) }.map(\.id)
        let result = rest.prefix(index).map(\.id) + moved + rest.suffix(from: index).map(\.id)
        return result == ordered.map(\.id) ? nil : index
    }

    /// Alt-↑/↓ and Alt-Shift-↑/↓: moves the selected issues of one section (`ordered`, in view
    /// order) through the same batch a drag writes.
    @discardableResult
    public func reorder(_ ids: [String], in ordered: [Issue], _ r: Reorder, value: SectionValue, rank: RankField = .manual) -> Bool {
        let set = Set(ids)
        guard let index = Self.reorderIndex(set, in: ordered, r) else { return false }
        let inOrder = ordered.map(\.id).filter { set.contains($0) }
        move(inOrder, to: value, ordered: ordered, index: index, rank: rank)
        return true
    }

    /// Alt-↑/↓ over a whole page: moves the targeted issues inside each section (or lane) that
    /// holds some of them, one batch per cell. `move` is called with the issues, the section
    /// value, the cell's issues, the index and the lane. True only when something moved, so an
    /// unhandled key falls through.
    public static func reorderPlan(_ targets: Set<String>, in sections: [IssueSection], _ r: Reorder)
        -> [(ids: [String], value: SectionValue, ordered: [Issue], index: Int, lane: SectionValue?)] {
        guard !targets.isEmpty else { return [] }
        var plan: [(ids: [String], value: SectionValue, ordered: [Issue], index: Int, lane: SectionValue?)] = []
        for s in sections {
            let cells: [(IssueSection, SectionValue?)] = s.lanes.isEmpty ? [(s, nil)] : s.lanes.map { ($0, $0.value) }
            for (cell, lane) in cells {
                let mine = cell.issues.map(\.id).filter(targets.contains)
                guard !mine.isEmpty, let index = reorderIndex(Set(mine), in: cell.issues, r) else { continue }
                plan.append((mine, s.value, cell.issues, index, lane))
            }
        }
        return plan
    }

    /// Applies `reorderPlan`; false when nothing moved.
    @discardableResult
    public func reorder(_ targets: Set<String>, in sections: [IssueSection], _ r: Reorder) -> Bool {
        let plan = Self.reorderPlan(targets, in: sections, r)
        for step in plan { move(step.ids, to: step.value, ordered: step.ordered, index: step.index, lane: step.lane) }
        return !plan.isEmpty
    }

    // MARK: Status by keyboard

    /// A status change from the keyboard or the command menu: the issues land at the top of
    /// their new column (above every manual rank), keeping their relative order. Issues
    /// already in that status do not move.
    public func setStateAtTop(_ ids: [String], _ stateId: String) {
        guard let s = states[stateId] else { return }
        moveToTop(ids.filter { issues[$0].map { $0.teamId == s.teamId } ?? false }, to: .state(type: s.type, name: s.name))
    }

    /// Like `setStateAtTop` for any section value (multi-team status picks use state names).
    public func moveToTop(_ ids: [String], to value: SectionValue) {
        let changing = ids.compactMap { issues[$0] }.compactMap { i in fields(moving: i, to: value).map { (i, $0) } }
            .sorted { $0.0.sortOrder > $1.0.sortOrder }
        guard !changing.isEmpty else { return }
        let top = (issues.values.map(\.sortOrder).max() ?? 0) + Double(changing.count)
        submit(changing.enumerated().map { n, pair in
            var data = pair.1
            data["sort_order"] = .number(top - Double(n) + 1)
            return Mutation(entity: Issue.entity, id: pair.0.id, kind: "update", data: data)
        })
    }

    // MARK: Find in view

    /// What Esc closes on a list page, innermost first: the peek, then an open issue (the
    /// general handler closes it), then find in view. Find never outranks an open issue.
    public enum EscapeStep: Equatable, Sendable { case closePeek, closeIssue, closeFind, none }

    nonisolated public static func escapeStep(peekOpen: Bool, issueOpen: Bool, findOpen: Bool) -> EscapeStep {
        if peekOpen { return .closePeek }
        if issueOpen { return .closeIssue }
        if findOpen { return .closeFind }
        return .none
    }

    /// Find in view (⌘F): an exact identifier, or every word of the query in the title.
    public func matchesFind(_ issue: Issue, _ query: String) -> Bool {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { return true }
        if identifier(issue).caseInsensitiveCompare(q) == .orderedSame { return true }
        return q.split(whereSeparator: \.isWhitespace).allSatisfy {
            issue.title.range(of: $0, options: [.caseInsensitive, .diacriticInsensitive]) != nil
        }
    }

    /// Sections narrowed to issues matching `query`; sections left empty drop out unless `keepEmpty`.
    public func find(_ sections: [IssueSection], _ query: String, keepEmpty: Bool = false) -> [IssueSection] {
        guard !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return sections }
        return sections.compactMap { s in
            var s = s
            s.issues = s.issues.filter { matchesFind($0, query) }
            for i in s.lanes.indices { s.lanes[i].issues = s.lanes[i].issues.filter { matchesFind($0, query) } }
            return s.issues.isEmpty && !keepEmpty ? nil : s
        }
    }
}
