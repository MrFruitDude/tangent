import Foundation

// Filter model v2: dynamic and calendar-day values, date bounds in a time zone, editing
// helpers for nested groups, and the display options that reshape sections (nesting,
// custom group order). The Rust server evaluates the same JSON in server/src/viewfilter.rs;
// both run the shared cases in server/tests/fixtures/viewfilter.json.

/// Special filter values and the date arithmetic behind `before` / `after` / `on`.
public enum FilterValue {
    /// Team value that stands for every team the viewer belongs to.
    public static let myTeams = "@myTeams"
    /// Calendar-day values that roll forward daily.
    public static let today = "today"
    public static let yesterday = "yesterday"

    /// A Gregorian calendar in `timeZone` (never the user's display calendar).
    public static func calendar(_ timeZone: TimeZone) -> Calendar {
        var c = Calendar(identifier: .gregorian)
        c.timeZone = timeZone
        return c
    }

    /// Day offset for `today` / `yesterday`, nil for anything else.
    public static func calendarDay(_ value: String) -> Int? {
        switch value {
        case today: 0
        case yesterday: -1
        default: nil
        }
    }

    /// Midnight starting the civil date `YYYY-MM-DD` in `timeZone`.
    public static func civilDate(_ value: String, timeZone: TimeZone) -> Date? {
        let parts = value.split(separator: "-")
        guard value.count == 10, parts.count == 3, let y = Int(parts[0]), let m = Int(parts[1]), let d = Int(parts[2]),
              (1...12).contains(m), (1...31).contains(d) else { return nil }
        return calendar(timeZone).date(from: DateComponents(year: y, month: m, day: d))
    }

    /// The point a date condition compares against: `start` (midnight for day values, the
    /// instant for timestamps) and the calendar day containing it, for `on`.
    public static func bound(_ raw: String, now: Date, calendar cal: Calendar) -> (start: Date, day: Range<Date>)? {
        guard let start = RelativeDate.resolve(raw, now: now, calendar: cal) else { return nil }
        let dayStart = cal.startOfDay(for: start)
        guard let next = cal.date(byAdding: .day, value: 1, to: dayStart) else { return nil }
        return (start, dayStart..<next)
    }

    /// An issue's date value as an instant: due dates are civil dates (midnight in the zone).
    public static func instant(_ value: String, calendar cal: Calendar) -> Date? {
        value.count == 10 ? civilDate(value, timeZone: cal.timeZone) : Dates.parse(value)
    }

    /// Expands dynamic values (`@myTeams`) for the viewer.
    @MainActor
    public static func expand(_ values: [String?], in ws: Workspace) -> [String?] {
        guard values.contains(myTeams) else { return values }
        return values.flatMap { v -> [String?] in v == myTeams ? ws.myTeamIds.sorted().map { $0 } : [v] }
    }
}

// MARK: - Editing

extension ViewFilter {
    /// How deep groups may nest below the top level; the server refuses deeper filters.
    public static let maxGroupDepth = 8

    /// The group at `path` (indices into `groups`, outermost first); the root for an empty path.
    public func group(at path: [Int]) -> ViewFilter? {
        var g = self
        for i in path {
            guard g.groups.indices.contains(i) else { return nil }
            g = g.groups[i]
        }
        return g
    }

    /// Edits the group at `path` in place.
    public mutating func update(at path: [Int], _ change: (inout ViewFilter) -> Void) {
        guard let first = path.first else { change(&self); return }
        guard groups.indices.contains(first) else { return }
        groups[first].update(at: Array(path.dropFirst()), change)
    }

    /// Modifier-click: makes `value` the only value of the value-list condition on `field`
    /// (keeping its operator), or adds an `in` condition with just that value.
    public mutating func replace(_ field: FilterCondition.Field, _ value: String?) {
        if let i = conditions.firstIndex(where: { $0.field == field && Self.listOps.contains($0.op) }) {
            conditions[i].values = [value]
        } else {
            conditions.append(FilterCondition(field, .in, [value]))
        }
    }

    /// Switches a condition's operator, keeping its values where they still make sense.
    public mutating func setOp(_ index: Int, _ op: FilterCondition.Op) {
        guard conditions.indices.contains(index) else { return }
        conditions[index].op = op
        if op == .empty || op == .notEmpty { conditions[index].values = [] }
        if conditions[index].field == .estimate {
            if [.gte, .lte, .gt, .lt].contains(op) {
                conditions[index].values = [conditions[index].values.compactMap { $0 }.first ?? "0"]
            } else if Self.listOps.contains(op), conditions[index].values.isEmpty {
                conditions[index].values = [nil]
            }
        }
        // A date operator needs a point; start from today.
        if [.before, .after, .on].contains(op), conditions[index].values.compactMap({ $0 }).isEmpty { conditions[index].values = [FilterValue.today] }
    }

    /// Adds the page's own conditions (a cycle, a project…) so they always apply, even when
    /// this filter matches `any`.
    public func requiring(_ extra: [FilterCondition]) -> ViewFilter {
        guard !extra.isEmpty else { return self }
        if match == .all || isEmpty {
            var f = self
            f.match = .all
            f.conditions += extra
            return f
        }
        var inner = self
        inner.timeZone = nil
        return ViewFilter(match: .all, conditions: extra, groups: [inner], timeZone: timeZone)
    }

    /// Operators that make sense for a field, in menu order.
    public static func ops(for field: FilterCondition.Field) -> [FilterCondition.Op] {
        if field.isDate { return [.before, .after, .on, .empty, .notEmpty] }
        if field == .estimate { return [.in, .notIn, .gte, .lte, .gt, .lt, .empty, .notEmpty] }
        if field.isNumeric { return [.gt, .lt] }
        if field == .title { return [.contains] }
        if field.isMultiValue { return [.in, .includesAll, .notIn, .empty, .notEmpty] }
        return [.in, .notIn, .empty, .notEmpty]
    }

    /// Plain-language operator, e.g. "includes all of" for labels.
    public static func opTitle(_ op: FilterCondition.Op, field: FilterCondition.Field, count: Int = 1) -> String {
        switch op {
        case .in: field.isMultiValue ? "includes any of" : (count > 1 ? "is any of" : "is")
        case .notIn: field.isMultiValue ? "includes none of" : (count > 1 ? "is none of" : "is not")
        case .includesAll: "includes all of"
        case .empty: "is empty"
        case .notEmpty: "is set"
        case .before: "before"
        case .after: "after"
        case .on: "on"
        case .contains: "contains"
        case .gt: "more than"
        case .lt: "less than"
        case .gte: "at least"
        case .lte: "at most"
        }
    }
}

// MARK: - Display: nesting and group order

extension DisplayOptions {
    /// Moves the section `id` to `index` within `current` (the sections as shown) and stores
    /// the resulting sequence.
    public mutating func moveGroup(_ id: String, to index: Int, current: [String]) {
        var ids = current.filter { $0 != id }
        ids.insert(id, at: min(max(index, 0), ids.count))
        groupOrder = ids
    }

    public mutating func resetGroupOrder() { groupOrder = [] }
}

extension Workspace {
    /// Link and pull request attachments on an issue (display fields `links`, `pullRequests`).
    /// Suggested and dismissed pull request matches don't count (`Attachment.isLinked`).
    public func attachmentCounts(_ issueId: String) -> (links: Int, pullRequests: Int) {
        let counts: [String: (Int, Int)] = indexed("attachmentCounts") {
            let linked: [Attachment] = attachments.values.filter(\.isLinked)
            return Dictionary(grouping: linked, by: \.issueId).mapValues { (list: [Attachment]) -> (Int, Int) in
                (list.filter { $0.kind == .link }.count, list.filter { $0.kind == .pullRequest }.count)
            }
        }
        return counts[issueId].map { (links: $0.0, pullRequests: $0.1) } ?? (0, 0)
    }

    /// Sub-issues follow their parent (depth-first) when the parent is in the same section.
    func nest(_ section: inout IssueSection) {
        let ids = Set(section.issues.map(\.id))
        var children: [String: [Issue]] = [:]
        var roots: [Issue] = []
        for issue in section.issues {
            if let p = issue.parentId, p != issue.id, ids.contains(p) { children[p, default: []].append(issue) } else { roots.append(issue) }
        }
        var out: [Issue] = []
        var depth: [String: Int] = [:]
        var seen = Set<String>()
        func walk(_ issue: Issue, _ d: Int) {
            guard seen.insert(issue.id).inserted else { return }
            out.append(issue)
            if d > 0 { depth[issue.id] = d }
            for c in children[issue.id] ?? [] { walk(c, d + 1) }
        }
        for r in roots { walk(r, 0) }
        for issue in section.issues where !seen.contains(issue.id) { walk(issue, 0) }  // parent cycles
        section.issues = out
        section.depth = depth
    }

    /// Sections in the custom sequence; ones the sequence doesn't name keep their default order, last.
    func applyGroupOrder(_ sections: [IssueSection], _ order: [String]) -> [IssueSection] {
        guard !order.isEmpty else { return sections }
        let rank = Dictionary(order.enumerated().map { ($1, $0) }, uniquingKeysWith: { a, _ in a })
        return sections.enumerated()
            .sorted { (rank[$0.element.id] ?? .max, $0.offset) < (rank[$1.element.id] ?? .max, $1.offset) }
            .map(\.element)
    }
}

extension Workspace {
    /// Status options use names across teams. Labels use one representative per
    /// path. Preserve a saved view's original IDs until the user edits it.
    public func filterOptionValue(_ field: FilterCondition.Field, _ value: String?) -> String? {
        guard let value else { return nil }
        switch field {
        case .status: return states[value]?.name ?? value
        case .label: return canonicalLabel(value) ?? value
        default: return value
        }
    }
}

extension Workspace {
    /// The same menu option can represent several teams' IDs. Keep all
    /// saved IDs for evaluation and show each option once in the chip.
    public func filterDisplayValues(_ condition: FilterCondition) -> [String?] {
        var seen = Set<String?>()
        return condition.values.map { filterOptionValue(condition.field, $0) }
            .filter { seen.insert($0).inserted }
    }
}

extension ViewFilter {
    /// Include nested groups when describing a saved view in the directory.
    public func directorySummary(_ describe: (FilterCondition) -> String) -> String {
        var terms = conditions.map(describe)
        for group in groups {
            let text = group.directorySummary(describe)
            if !text.isEmpty { terms.append("(\(text))") }
        }
        return terms.joined(separator: match == .any ? " or " : " and ")
    }
}
