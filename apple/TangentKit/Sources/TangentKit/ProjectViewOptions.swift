import Foundation

// Display options of project and initiative views (VIEW-52..54), the timeline's scale, zoom,
// bar properties and cycle overlay (VIEW-28..31), and initiative views (VIEW-03). The values are
// stored in `views.display` as `ProjectViewDisplay`; the server checks them
// (server/src/project_views.rs).

/// How a project list is ordered.
public enum ProjectOrdering: String, CaseIterable, Codable, Sendable {
    case manual, status, priority, updated, created

    public var title: String {
        switch self {
        case .manual: "Manual"
        case .status: "Status"
        case .priority: "Priority"
        case .updated: "Last updated"
        case .created: "Last created"
        }
    }
}

/// Which finished (completed or canceled) projects a view still lists.
public enum CompletedProjects: String, CaseIterable, Codable, Sendable {
    case all, pastWeek, pastMonth, pastYear, none

    public var title: String {
        switch self {
        case .all: "All"
        case .pastWeek: "Past week"
        case .pastMonth: "Past month"
        case .pastYear: "Past year"
        case .none: "None"
        }
    }

    /// Days a finished project stays listed (`nil`: forever, or never for `none`).
    public var days: Int? {
        switch self {
        case .all, .none: nil
        case .pastWeek: 7
        case .pastMonth: 30
        case .pastYear: 365
        }
    }
}

/// The timeline's scale.
public enum TimelineZoom: String, CaseIterable, Codable, Sendable {
    case week, month, quarter, year

    public var title: String { rawValue.capitalized }

    /// Points per day.
    public var dayWidth: Double {
        switch self {
        case .week: 36
        case .month: 10
        case .quarter: 3.2
        case .year: 0.9
        }
    }
}

/// What a timeline bar shows besides its name.
public enum TimelineProperty: String, CaseIterable, Codable, Sendable {
    case lead, health, status, priority, members, milestones, dependencies, progress

    public var title: String {
        switch self {
        case .lead: "Lead"
        case .health: "Health"
        case .status: "Status"
        case .priority: "Priority"
        case .members: "Members"
        case .milestones: "Milestones"
        case .dependencies: "Dependencies"
        case .progress: "Progress"
        }
    }

    public static let defaults: [TimelineProperty] = [.lead, .health, .milestones, .progress]
}

/// Maps days to x positions on the timeline and back, and labels its header.
public struct TimelineScale: Sendable {
    public let zoom: TimelineZoom
    /// The first day drawn (x = 0) and the day after the last.
    public let start: Date
    public let end: Date
    public let calendar: Calendar
    /// The month (1-12) the workspace's fiscal year starts (TEAM-03): quarter and year ticks
    /// count from it, as project date chips do ("Q1 FY2028").
    public let fiscalStart: Int

    /// Where a bar's label sits (`shift` from the bar's start) so it stays readable when the
    /// bar starts left of the visible part: pinned to the visible edge. `overflow` is how far
    /// the label then reaches past the bar's end (the details after the bar move by that much).
    public static func labelPlacement(barX: Double, barWidth: Double, visibleMinX: Double, labelWidth: Double) -> (shift: Double, overflow: Double) {
        guard visibleMinX > barX, visibleMinX < barX + barWidth else { return (0, max(0, labelWidth - barWidth)) }
        let shift = visibleMinX - barX
        return (shift, max(0, shift + labelWidth - barWidth))
    }

    /// Where a larger unit's header label sits ("December 2026"): `pad` after its tick, or pinned
    /// to the visible edge while the unit started left of it, so the unit in view is always named
    /// in full; it is pushed out by the next unit's label rather than running into it.
    public static func stickyLabelX(tickX: Double, nextTickX: Double?, visibleMinX: Double, labelWidth: Double, pad: Double = 6) -> Double {
        let pinned = max(tickX + pad, visibleMinX + pad)
        guard let next = nextTickX else { return pinned }
        return max(tickX + pad, min(pinned, next - pad - labelWidth))
    }

    /// The Today badge's left edge: centred on the today line unless that covers a header label
    /// in its row (`labels`: left edge and width), then just beside the nearest such label.
    public static func todayBadgeX(todayX: Double, badgeWidth: Double, labels: [(x: Double, width: Double)], gap: Double = 3) -> Double {
        func clear(_ x: Double) -> Bool { !labels.contains { x < $0.x + $0.width + gap && x + badgeWidth > $0.x - gap } }
        let centred = todayX - badgeWidth / 2
        if clear(centred) { return centred }
        let candidates = labels.flatMap { [$0.x + $0.width + gap, $0.x - gap - badgeWidth] }.filter(clear)
        // The badge keeps touching the line when it can.
        let touching = candidates.filter { $0 <= todayX && $0 + badgeWidth >= todayX }
        return (touching.isEmpty ? candidates : touching).min { abs($0 - centred) < abs($1 - centred) } ?? centred
    }

    /// One header mark: `major` ones start a larger unit and carry its label.
    public struct Tick: Hashable, Sendable {
        public let date: Date
        public let x: Double
        public let label: String
        public let major: Bool
    }

    /// A scale from the start of the unit holding `from` to the end of the unit holding `to`.
    public init(zoom: TimelineZoom, from: Date, to: Date, calendar: Calendar, fiscalStart: Int = FuzzyDate.fiscalStartMonth) {
        let fiscal = FuzzyDate.clampFiscal(fiscalStart)
        self.zoom = zoom
        self.calendar = calendar
        self.fiscalStart = fiscal
        self.start = Self.unitStart(zoom, calendar.startOfDay(for: min(from, to)), calendar, fiscal)
        let last = Self.unitStart(zoom, calendar.startOfDay(for: max(from, to)), calendar, fiscal)
        self.end = Self.step(zoom, last, 1, calendar)
    }

    /// A scale around `days` (and `today`) with one unit of room before and two after.
    public init(zoom: TimelineZoom, covering days: [Date], today: Date, calendar: Calendar, fiscalStart: Int = FuzzyDate.fiscalStartMonth) {
        let all = days + [today]
        let fiscal = FuzzyDate.clampFiscal(fiscalStart)
        let lo = Self.step(zoom, Self.unitStart(zoom, calendar.startOfDay(for: all.min()!), calendar, fiscal), -1, calendar)
        let hi = Self.step(zoom, Self.unitStart(zoom, calendar.startOfDay(for: all.max()!), calendar, fiscal), 3, calendar)
        self.init(zoom: zoom, from: lo, to: calendar.date(byAdding: .day, value: -1, to: hi)!, calendar: calendar, fiscalStart: fiscal)
    }

    /// The unit a zoom level pans and pads by: a week, a month, a quarter or a year. Quarters
    /// and years start where the fiscal year puts them.
    static func unitStart(_ zoom: TimelineZoom, _ d: Date, _ cal: Calendar, _ fiscalStart: Int = 1) -> Date {
        switch zoom {
        case .week:
            var c = cal
            c.firstWeekday = 2
            return c.dateInterval(of: .weekOfYear, for: d)!.start
        case .month: return cal.date(from: cal.dateComponents([.year, .month], from: d))!
        case .quarter, .year:
            let y = cal.component(.year, from: d), m = cal.component(.month, from: d)
            let idx = FuzzyDate.periodStart(y, m, zoom == .quarter ? .quarter : .year, FuzzyDate.clampFiscal(fiscalStart))
            let (sy, sm) = FuzzyDate.ym(idx)
            return cal.date(from: DateComponents(year: sy, month: sm, day: 1))!
        }
    }

    /// "Q1 2027", or "Q1 FY2028" when the fiscal year doesn't start in January.
    func quarterLabel(_ d: Date, withYear: Bool) -> String {
        let y = calendar.component(.year, from: d), m = calendar.component(.month, from: d)
        let day = FuzzyDate.format(y, m, 1)
        if withYear { return FuzzyDate.label(day, .quarter, fiscalStart: fiscalStart) ?? "" }
        let into = ((m - fiscalStart) % 12 + 12) % 12
        return "Q\(into / 3 + 1)"
    }

    static func step(_ zoom: TimelineZoom, _ d: Date, _ n: Int, _ cal: Calendar) -> Date {
        switch zoom {
        case .week: cal.date(byAdding: .day, value: 7 * n, to: d)!
        case .month: cal.date(byAdding: .month, value: n, to: d)!
        case .quarter: cal.date(byAdding: .month, value: 3 * n, to: d)!
        case .year: cal.date(byAdding: .year, value: n, to: d)!
        }
    }

    /// Whole days from `start` to the day of `d`, plus the part of that day `d` is into.
    public func days(to d: Date) -> Double {
        let day = calendar.startOfDay(for: d)
        let whole = calendar.dateComponents([.day], from: start, to: day).day ?? 0
        let next = calendar.date(byAdding: .day, value: 1, to: day)!
        return Double(whole) + d.timeIntervalSince(day) / next.timeIntervalSince(day)
    }

    public func x(_ d: Date) -> Double { days(to: d) * zoom.dayWidth }

    /// The day under `x`.
    public func date(atX x: Double) -> Date {
        calendar.date(byAdding: .day, value: Int((x / zoom.dayWidth).rounded(.down)), to: start)!
    }

    public var width: Double { x(end) }

    /// A `YYYY-MM-DD` day as a date in the scale's calendar.
    public func day(_ s: String?) -> Date? {
        guard let s, let p = FuzzyDate.parts(String(s.prefix(10))) else { return nil }
        return calendar.date(from: DateComponents(year: p.y, month: p.m, day: p.d))
    }

    /// A bar from `startDay` to the end of `targetDay` (either alone gives a one-day bar).
    public func bar(start startDay: String?, target targetDay: String?) -> (x: Double, width: Double)? {
        guard let a = day(startDay) ?? day(targetDay) else { return nil }
        let b = day(targetDay) ?? a
        let lo = min(a, b), hi = max(a, b)
        let x0 = x(lo)
        return (x0, max(zoom.dayWidth, x(calendar.date(byAdding: .day, value: 1, to: hi)!) - x0))
    }

    /// The header: days in week zoom (majors on Mondays), weeks in month zoom (majors on the
    /// first of a month), months in quarter zoom (majors per quarter), quarters in year zoom.
    public func ticks() -> [Tick] {
        var out: [Tick] = []
        let f = DateFormatter()
        f.calendar = calendar
        f.timeZone = calendar.timeZone
        f.locale = Locale(identifier: "en_US_POSIX")
        func fmt(_ d: Date, _ format: String) -> String { f.dateFormat = format; return f.string(from: d) }
        var d = start
        switch zoom {
        case .week:
            while d < end {
                let monday = calendar.component(.weekday, from: d) == 2
                out.append(Tick(date: d, x: x(d), label: monday ? fmt(d, "MMM d") : fmt(d, "EEEEEE d"), major: monday))
                d = calendar.date(byAdding: .day, value: 1, to: d)!
            }
        case .month:
            // Mondays, plus the first of each month.
            while d < end {
                let first = calendar.component(.day, from: d) == 1
                let monday = calendar.component(.weekday, from: d) == 2
                if first { out.append(Tick(date: d, x: x(d), label: fmt(d, "MMMM yyyy"), major: true)) } else if monday {
                    out.append(Tick(date: d, x: x(d), label: fmt(d, "d"), major: false))
                }
                d = calendar.date(byAdding: .day, value: 1, to: d)!
            }
        case .quarter:
            while d < end {
                let m = calendar.component(.month, from: d)
                let major = ((m - fiscalStart) % 3 + 3) % 3 == 0
                out.append(Tick(date: d, x: x(d), label: major ? quarterLabel(d, withYear: true) : fmt(d, "MMM"), major: major))
                d = calendar.date(byAdding: .month, value: 1, to: d)!
            }
        case .year:
            while d < end {
                let m = calendar.component(.month, from: d)
                let major = m == fiscalStart
                let day = FuzzyDate.format(calendar.component(.year, from: d), m, 1)
                out.append(Tick(date: d, x: x(d), label: major ? (FuzzyDate.label(day, .year, fiscalStart: fiscalStart) ?? "") : quarterLabel(d, withYear: false), major: major))
                d = calendar.date(byAdding: .month, value: 3, to: d)!
            }
        }
        return out
    }

    /// A cycle drawn behind the timeline.
    public struct Band: Hashable, Sendable {
        public let cycleId: String
        public let x: Double
        public let width: Double
        public let label: String
        public let current: Bool
    }

    /// Bands for the cycles that overlap the scale (clipped to it), oldest first.
    public func bands(_ cycles: [Cycle], now: Date) -> [Band] {
        cycles.filter { $0.endsAt > start && $0.startsAt < end }.sorted { $0.startsAt < $1.startsAt }.map { c in
            let a = x(max(c.startsAt, start)), b = x(min(c.endsAt, end))
            return Band(cycleId: c.id, x: a, width: max(0, b - a), label: c.displayName, current: c.startsAt <= now && now < c.endsAt)
        }
    }
}

/// A filter over initiatives, stored in an initiative view's `filters` like `ProjectFilter`.
public struct InitiativeFilter: Codable, Hashable, Sendable {
    public var match: ViewFilter.Match = .all
    public var conditions: [InitiativeCondition] = []

    public init(match: ViewFilter.Match = .all, conditions: [InitiativeCondition] = []) {
        self.match = match
        self.conditions = conditions
    }

    enum CodingKeys: String, CodingKey { case match, conditions }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        match = try c.decodeIfPresent(ViewFilter.Match.self, forKey: .match) ?? .all
        conditions = (try c.decodeIfPresent([Lossy<InitiativeCondition>].self, forKey: .conditions) ?? []).compactMap(\.value)
    }

    public var isEmpty: Bool { conditions.isEmpty }

    public func values(_ field: InitiativeCondition.Field) -> [String?] {
        conditions.first { $0.field == field && $0.op == .in }?.values ?? []
    }

    /// Adds or removes one value of the `in` condition on `field`; drops the condition when empty.
    public mutating func toggle(_ field: InitiativeCondition.Field, _ value: String?) {
        if let i = conditions.firstIndex(where: { $0.field == field && $0.op == .in }) {
            if let j = conditions[i].values.firstIndex(of: value) { conditions[i].values.remove(at: j) } else { conditions[i].values.append(value) }
            if conditions[i].values.isEmpty { conditions.remove(at: i) }
        } else {
            conditions.append(InitiativeCondition(field, .in, [value]))
        }
    }

    public func matches(_ i: Initiative) -> Bool { matches(i, customers: []) }

    /// `customers`: the initiative's projects' customers (`Workspace.initiativeCustomerIds`).
    public func matches(_ i: Initiative, customers: [String]) -> Bool {
        guard !conditions.isEmpty else { return true }
        return match == .all ? conditions.allSatisfy { $0.matches(i, customers: customers) } : conditions.contains { $0.matches(i, customers: customers) }
    }
}

/// One condition on an initiative property.
public struct InitiativeCondition: Codable, Hashable, Sendable {
    public enum Field: String, Codable, CaseIterable, Sendable {
        case initiativeStatus, priority, owner, team, health, targetDate, name
        /// The customers of its projects (CUST-17).
        case customer

        public var title: String {
            switch self {
            case .customer: "Customers"
            case .initiativeStatus: "Status"
            case .priority: "Priority"
            case .owner: "Owner"
            case .team: "Team"
            case .health: "Health"
            case .targetDate: "Target date"
            case .name: "Name"
            }
        }
    }

    public var field: Field
    public var op: ProjectCondition.Op
    public var values: [String?]

    public init(_ field: Field, _ op: ProjectCondition.Op, _ values: [String?] = []) {
        (self.field, self.op, self.values) = (field, op, values)
    }

    func values(of i: Initiative, customers: [String] = []) -> [String?] {
        switch field {
        case .customer: customers.isEmpty ? [nil] : customers
        case .initiativeStatus: [i.status.rawValue]
        case .priority: [String(i.priority.rawValue)]
        case .owner: [i.ownerId]
        case .team: [i.leadTeamId]
        case .health: [i.health?.rawValue]
        case .targetDate: [i.targetDate]
        case .name: [i.name]
        }
    }

    public func matches(_ i: Initiative) -> Bool { matches(i, customers: []) }

    public func matches(_ i: Initiative, customers: [String]) -> Bool {
        // The same rules as a project condition, on the initiative's values.
        let have = values(of: i, customers: customers)
        let present = have.compactMap { $0 }
        switch op {
        case .in: return have.contains { values.contains($0) }
        case .notIn: return !have.contains { values.contains($0) }
        case .empty: return present.isEmpty
        case .notEmpty: return !present.isEmpty
        case .before:
            guard let bound = values.first ?? nil, let d = present.first else { return false }
            return d.prefix(10) < bound.prefix(10)
        case .after:
            guard let bound = values.first ?? nil, let d = present.first else { return false }
            return d.prefix(10) >= bound.prefix(10)
        case .contains:
            guard let q = values.first ?? nil, !q.isEmpty else { return true }
            return present.contains { $0.localizedCaseInsensitiveContains(q) }
        }
    }
}

/// How an initiative list is grouped.
public enum InitiativeGrouping: String, CaseIterable, Sendable {
    case none, status, priority, lead, health, target, initiative
    /// One group per customer of its projects (CUST-17).
    case customer

    public var title: String {
        switch self {
        case .customer: "Customers"
        case .none: "No grouping"
        case .status: "Status"
        case .priority: "Priority"
        case .lead: "Owner"
        case .health: "Health"
        case .target: "Target date"
        case .initiative: "Parent initiative"
        }
    }
}

public struct InitiativeGroup: Identifiable, Sendable {
    public let id: String
    public let title: String
    public let initiatives: [Initiative]
}

extension Workspace {
    // MARK: Project lists

    /// `list` ordered: manual (the workspace order), by status (backlog → canceled), priority
    /// (urgent first, none last), or last updated / created (newest first); ties keep the manual
    /// order. `reverse` flips any ordering but manual.
    public func orderProjects(_ list: [Project], by ordering: ProjectOrdering, reverse: Bool = false) -> [Project] {
        let manual = list.sorted { ($0.sortOrder, $0.name) > ($1.sortOrder, $1.name) }
        let rank = Dictionary(uniqueKeysWithValues: manual.enumerated().map { ($1.id, $0) })
        let statusRank = Dictionary(uniqueKeysWithValues: ProjectStatus.allCases.enumerated().map { ($1, $0) })
        let out: [Project] = switch ordering {
        case .manual: manual
        case .status: manual.sorted { (statusRank[$0.status]!, rank[$0.id]!) < (statusRank[$1.status]!, rank[$1.id]!) }
        case .priority: manual.sorted { ($0.priority.rank, rank[$0.id]!) < ($1.priority.rank, rank[$1.id]!) }
        case .updated: manual.sorted { $0.updatedAt != $1.updatedAt ? $0.updatedAt > $1.updatedAt : rank[$0.id]! < rank[$1.id]! }
        case .created: manual.sorted { $0.createdAt != $1.createdAt ? $0.createdAt > $1.createdAt : rank[$0.id]! < rank[$1.id]! }
        }
        return reverse && ordering != .manual ? out.reversed() : out
    }

    /// `list` without the finished projects outside `window` (open ones always stay).
    public func projects(_ list: [Project], completed window: CompletedProjects, now: Date = Date()) -> [Project] {
        list.filter { p in
            guard p.status.isClosed else { return true }
            switch window {
            case .all: return true
            case .none: return false
            default:
                let at = p.completedAt ?? p.canceledAt ?? p.updatedAt
                return now.timeIntervalSince(at) <= Double(window.days ?? 0) * 86_400
            }
        }
    }

    /// A team's cycles for the timeline overlay.
    public func timelineCycles(team teamId: String?) -> [Cycle] {
        guard let teamId else { return [] }
        return cycles(team: teamId)
    }

    // MARK: Initiative views (VIEW-03)

    /// Initiative views the person can see, by name.
    public var initiativeViews: [SavedView] {
        views.values.filter { $0.kind == .initiatives }.sorted { $0.name.localizedCaseInsensitiveCompare($1.name) == .orderedAscending }
    }

    /// Saves an initiative view (workspace level; shared or personal).
    @discardableResult
    public func createInitiativeView(name: String, filter: InitiativeFilter, display: ProjectViewDisplay = ProjectViewDisplay(), shared: Bool = true) -> String {
        createView(name: name, filters: ViewJSON.encode(filter), display: ViewJSON.encode(display), shared: shared, extra: ["kind": .string("initiatives")])
    }

    /// Writes display options into a project or initiative view, keeping keys this client does
    /// not set (how the view was shared before it was pinned, say). Nil fields aren't written.
    public func saveViewDisplay(_ id: String, _ display: ProjectViewDisplay) {
        guard let v = views[id] else { return }
        var merged = v.display.object ?? [:]
        let mine = ViewJSON.decode(JSON.self, ViewJSON.encode(display))?.object ?? [:]
        for (k, val) in mine where val != .null { merged[k] = val }
        updateView(id, fields: ["display": .object(merged)])
    }

    /// Whether an initiative view's grouping, ordering or reverse order differ from `display`
    /// (missing keys count as their defaults: no grouping, manual order, not reversed), so the
    /// open view offers "Save display to view".
    public func initiativeViewDisplayChanged(_ id: String, _ display: ProjectViewDisplay) -> Bool {
        guard let v = views[id], v.kind == .initiatives else { return false }
        let saved = ViewJSON.decode(ProjectViewDisplay.self, v.displayJSON) ?? ProjectViewDisplay()
        func norm(_ d: ProjectViewDisplay) -> [String] { [d.grouping ?? "none", d.ordering ?? ProjectOrdering.manual.rawValue, "\(d.reverse ?? false)"] }
        return norm(saved) != norm(display)
    }

    /// Initiatives matching an initiative view's filter.
    public func initiatives(_ list: [Initiative], matching viewId: String) -> [Initiative] {
        guard let v = views[viewId], let f = ViewJSON.decode(InitiativeFilter.self, v.filtersJSON) else { return list }
        return initiatives(list, matching: f)
    }

    /// Initiatives matching a filter (customer conditions see each initiative's projects' customers).
    public func initiatives(_ list: [Initiative], matching f: InitiativeFilter) -> [Initiative] {
        let custs = f.conditions.contains { $0.field == .customer }
        return list.filter { f.matches($0, customers: custs ? initiativeCustomerIds($0.id) : []) }
    }

    /// Initiatives ordered like projects (`orderProjects`); manual is priority, then the
    /// overview's order.
    public func orderInitiatives(_ list: [Initiative], by ordering: ProjectOrdering, reverse: Bool = false) -> [Initiative] {
        let manual = list.sorted { (-$0.sortOrder, $0.name) < (-$1.sortOrder, $1.name) }
        let rank = Dictionary(uniqueKeysWithValues: manual.enumerated().map { ($1.id, $0) })
        let statusRank = Dictionary(uniqueKeysWithValues: InitiativeStatus.allCases.enumerated().map { ($1, $0) })
        let updated = { (i: Initiative) in i.updatedAt ?? i.createdAt }
        let out: [Initiative] = switch ordering {
        case .manual: manual
        case .status: manual.sorted { (statusRank[$0.status]!, rank[$0.id]!) < (statusRank[$1.status]!, rank[$1.id]!) }
        case .priority: manual.sorted { ($0.priority.rank, rank[$0.id]!) < ($1.priority.rank, rank[$1.id]!) }
        case .updated: manual.sorted { updated($0) != updated($1) ? updated($0) > updated($1) : rank[$0.id]! < rank[$1.id]! }
        case .created: manual.sorted { $0.createdAt != $1.createdAt ? $0.createdAt > $1.createdAt : rank[$0.id]! < rank[$1.id]! }
        }
        return reverse && ordering != .manual ? out.reversed() : out
    }

    /// `list` (in display order) in groups; empty groups are left out, "No …" goes last.
    public func initiativeGroups(_ list: [Initiative], by grouping: InitiativeGrouping) -> [InitiativeGroup] {
        func groups<K: Hashable>(_ keys: [K?], id: (K) -> String, title: (K) -> String, none: String, key: (Initiative) -> K?) -> [InitiativeGroup] {
            var out: [InitiativeGroup] = keys.compactMap { k in
                let items = list.filter { key($0) == k }
                guard !items.isEmpty else { return nil }
                guard let k else { return InitiativeGroup(id: "none", title: none, initiatives: items) }
                return InitiativeGroup(id: id(k), title: title(k), initiatives: items)
            }
            if let i = out.firstIndex(where: { $0.id == "none" }) { out.append(out.remove(at: i)) }
            return out
        }
        switch grouping {
        case .none:
            return [InitiativeGroup(id: "all", title: "All initiatives", initiatives: list)]
        case .customer:
            // An initiative sits in each of its customers' groups; "No customer" last.
            var by: [String: [Initiative]] = [:], rest: [Initiative] = []
            for i in list {
                let ids = initiativeCustomerIds(i.id)
                if ids.isEmpty { rest.append(i) }
                for c in ids { by[c, default: []].append(i) }
            }
            var out = by.keys.sorted { (customers[$0]?.name ?? $0).localizedCaseInsensitiveCompare(customers[$1]?.name ?? $1) == .orderedAscending }
                .map { InitiativeGroup(id: "customer:\($0)", title: customers[$0]?.name ?? "Unknown", initiatives: by[$0] ?? []) }
            if !rest.isEmpty { out.append(InitiativeGroup(id: "customer:none", title: "No customer", initiatives: rest)) }
            return out
        case .status:
            return groups(InitiativeStatus.allCases.map { $0 }, id: { "status:\($0.rawValue)" }, title: { $0.title }, none: "", key: { $0.status })
        case .priority:
            return groups(Priority.allCases.sorted { $0.rank < $1.rank }.map { $0 }, id: { "priority:\($0.rawValue)" }, title: { $0.title }, none: "", key: { $0.priority })
        case .health:
            return groups(ProjectHealth.allCases.map { $0 } + [nil], id: { "health:\($0.rawValue)" }, title: { $0.title }, none: "No update", key: { $0.health })
        case .lead:
            let owners = Set(list.compactMap(\.ownerId)).sorted { (users[$0]?.name ?? $0) < (users[$1]?.name ?? $1) }
            return groups(owners.map { $0 } + [nil], id: { "lead:\($0)" }, title: { self.users[$0]?.name ?? "Unknown" }, none: "No owner", key: { $0.ownerId })
        case .target:
            let period = { (i: Initiative) -> ProjectPeriod? in
                guard let t = i.targetDate, FuzzyDate.parts(t) != nil else { return nil }
                return ProjectPeriod(resolution: i.targetResolution == .day ? .month : i.targetResolution, start: t)
            }
            let periods = Set(list.compactMap(period)).sorted { ($0.start, $0.resolution.coarseness) < ($1.start, $1.resolution.coarseness) }
            return groups(periods.map { $0 } + [nil], id: { "target:\($0.resolution.rawValue):\($0.start)" }, title: { $0.title }, none: "No target date", key: period)
        case .initiative:
            let parents = Set(list.compactMap(\.parentId)).sorted { (initiatives[$0]?.name ?? $0) < (initiatives[$1]?.name ?? $1) }
            return groups(parents.map { $0 } + [nil], id: { "initiative:\($0)" }, title: { self.initiatives[$0]?.name ?? "Unknown" }, none: "No parent initiative", key: { $0.parentId })
        }
    }
}
