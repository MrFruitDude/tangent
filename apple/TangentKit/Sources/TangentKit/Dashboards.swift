import Foundation

// Dashboards (INS-12 to INS-17). The server (`server/src/dashboards.rs`) owns the rules; the
// replica keeps the rows raw and reads them here.
//
// - A dashboard lives in the workspace, in a team, or in its owner's personal dashboards. It
//   has an owner (reassignable), dashboard-wide filters (hideable once saved) and a refresh time.
// - Each tile is one insight (`InsightSpec`) shown as a chart, a table or a single number,
//   with its own filters layered on top of the dashboard's.
// - "My teams" and "Current user" are resolved by the server when a filter is saved, so every
//   viewer sees the same data. The issues behind each tile are computed on the server once and
//   kept until "Refresh data" (`GET /api/dashboards/{id}/data`); workspace dashboards leave out
//   private-team issues. The client draws each tile from those issues with the Insights engine.

public enum DashboardTileFormat: String, CaseIterable, Sendable {
    case chart, table, metric

    public var title: String {
        switch self {
        case .chart: "Chart"
        case .table: "Table"
        case .metric: "Metric"
        }
    }

    public var glyph: String {
        switch self {
        case .chart: "chart-no-axes-column"
        case .table: "list"
        case .metric: "square"
        }
    }
}

/// Where a dashboard lives.
public enum DashboardPlace: Hashable, Sendable {
    case workspace
    case team(String)
    case personal
}

public struct Dashboard: Record {
    public static let entity = "dashboards"
    public let id: String
    public var name: String
    public var description: String?
    public var ownerId: String?
    public var creatorId: String?
    public var teamId: String?
    public var personal: Bool
    public var filters: ViewFilter
    public var filtersHidden: Bool
    public var refreshedAt: Date?
    public var sortOrder: Double
    public var createdAt: Date

    public init?(row: Row) {
        guard let id = row["id"]?.string, let name = row["name"]?.string else { return nil }
        self.id = id
        self.name = name
        description = row["description"]?.string
        ownerId = row["owner_id"]?.string
        creatorId = row["creator_id"]?.string
        teamId = row["team_id"]?.string
        personal = row["personal"]?.bool ?? false
        filters = row["filters"].flatMap { ViewJSON.decode(ViewFilter.self, JSONCoding.encodeString($0)) } ?? ViewFilter()
        filtersHidden = row["filters_hidden"]?.bool ?? false
        refreshedAt = Dates.parse(row["refreshed_at"]?.string)
        sortOrder = row["sort_order"]?.double ?? 0
        createdAt = Dates.parse(row["created_at"]?.string) ?? Date()
    }

    public var place: DashboardPlace { personal ? .personal : teamId.map(DashboardPlace.team) ?? .workspace }
}

public struct DashboardTile: Record {
    public static let entity = "dashboard_tiles"
    public let id: String
    public var dashboardId: String
    public var title: String
    public var format: DashboardTileFormat
    public var spec: InsightSpec
    public var filters: ViewFilter
    public var sortOrder: Double

    public init?(row: Row) {
        guard let id = row["id"]?.string, let d = row["dashboard_id"]?.string else { return nil }
        self.id = id
        dashboardId = d
        title = row["title"]?.string ?? ""
        format = row["format"]?.string.flatMap(DashboardTileFormat.init(rawValue:)) ?? .chart
        spec = row["spec"].flatMap { ViewJSON.decode(InsightSpec.self, JSONCoding.encodeString($0)) } ?? InsightSpec()
        filters = row["filters"].flatMap { ViewJSON.decode(ViewFilter.self, JSONCoding.encodeString($0)) } ?? ViewFilter()
        sortOrder = row["sort_order"]?.double ?? 0
    }

    /// The tile's heading: its title, else what it measures ("Issue count by status").
    public var displayTitle: String {
        if !title.trimmingCharacters(in: .whitespaces).isEmpty { return title }
        return spec.slice == .none ? spec.measure.title : "\(spec.measure.title) by \(spec.slice.title.lowercased())"
    }
}

/// What the server computed for a dashboard: each tile's issues, and when.
public struct DashboardData: Decodable, Sendable, Equatable {
    public var computedAt: Date?
    public var tiles: [String: [String]]

    public init(computedAt: Date?, tiles: [String: [String]]) {
        self.computedAt = computedAt
        self.tiles = tiles
    }

    enum CodingKeys: String, CodingKey { case computedAt = "computed_at", tiles }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        computedAt = Dates.parse(try c.decodeIfPresent(String.self, forKey: .computedAt))
        tiles = try c.decodeIfPresent([String: [String]].self, forKey: .tiles) ?? [:]
    }
}

/// A group on the Dashboards tab: the workspace's, each team's, then my personal ones.
public struct DashboardSection: Identifiable, Sendable {
    public var id: String
    public var title: String
    public var dashboards: [Dashboard]
}

/// Opening the issues behind a tile, a bar or a row (INS-13).
public struct DashboardDrill: Hashable, Sendable {
    public var title: String
    public var issueIds: [String]
}

extension SyncEngine {
    /// `GET /api/dashboards/{id}/data`.
    public func dashboardData(_ id: String) async throws -> DashboardData {
        guard let req = request("/api/dashboards/\(id)/data") else { throw SyncError.badResponse(0) }
        return try JSONDecoder().decode(DashboardData.self, from: try await send(req))
    }
}

extension Workspace {
    // MARK: Reading

    public var dashboards: [String: Dashboard] { indexed("dashboards", on: [Dashboard.entity]) { rawRows(Dashboard.entity).compactMapValues(Dashboard.init(row:)) } }
    public var dashboardTiles: [String: DashboardTile] { indexed("dashboardTiles", on: [DashboardTile.entity]) { rawRows(DashboardTile.entity).compactMapValues(DashboardTile.init(row:)) } }

    /// A dashboard's tiles in order.
    public func tiles(of dashboardId: String) -> [DashboardTile] {
        dashboardTiles.values.filter { $0.dashboardId == dashboardId }.sorted { ($0.sortOrder, $0.id) < ($1.sortOrder, $1.id) }
    }

    /// The Dashboards tab: on the workspace page, the workspace's dashboards, each team's, then
    /// "Personal dashboards" (mine); on a team's page, that team's.
    public func dashboardSections(team: String?) -> [DashboardSection] {
        let all = dashboards.values.sorted { ($0.name.lowercased(), $0.id) < ($1.name.lowercased(), $1.id) }
        if let team {
            let list = all.filter { $0.teamId == team && !$0.personal }
            return list.isEmpty ? [] : [DashboardSection(id: "team:\(team)", title: teams[team]?.name ?? "Team", dashboards: list)]
        }
        var out: [DashboardSection] = []
        let ws = all.filter { !$0.personal && $0.teamId == nil }
        if !ws.isEmpty { out.append(DashboardSection(id: "workspace", title: "Workspace", dashboards: ws)) }
        let teamIds = Set(all.compactMap { $0.personal ? nil : $0.teamId })
        for t in teamIds.sorted(by: { (teams[$0]?.name ?? $0).lowercased() < (teams[$1]?.name ?? $1).lowercased() }) {
            out.append(DashboardSection(id: "team:\(t)", title: teams[t]?.name ?? "Team", dashboards: all.filter { !$0.personal && $0.teamId == t }))
        }
        let mine = all.filter { $0.personal && $0.ownerId == meId }
        if !mine.isEmpty { out.append(DashboardSection(id: "personal", title: "Personal dashboards", dashboards: mine)) }
        return out
    }

    /// "Workspace", the team's name, or "Personal".
    public func placeName(_ d: Dashboard) -> String {
        switch d.place {
        case .workspace: "Workspace"
        case .team(let t): teams[t]?.name ?? "Team"
        case .personal: "Personal"
        }
    }

    /// The places a dashboard can move to: the workspace, my teams, personal.
    public var dashboardPlaces: [DashboardPlace] {
        [.workspace] + sortedTeams.filter { myTeamIds.contains($0.id) }.map { .team($0.id) } + [.personal]
    }

    public func placeTitle(_ p: DashboardPlace) -> String {
        switch p {
        case .workspace: "Workspace"
        case .team(let t): teams[t]?.name ?? "Team"
        case .personal: "Personal dashboards"
        }
    }

    /// Whether I may hand a dashboard to someone else (the owner or an admin; not a personal one).
    public func mayReassign(_ d: Dashboard) -> Bool {
        !d.personal && (d.ownerId == meId || me?.isAdmin == true)
    }

    /// Who a dashboard can be handed to: active members (not guests) who see where it lives.
    public func dashboardOwnerCandidates(_ d: Dashboard) -> [User] {
        sortedUsers.filter { u in
            guard !u.isAgent, !u.isGuest, u.active else { return false }
            if let t = d.teamId, teams[t]?.isPrivate == true { return teamMembers.values.contains { $0.teamId == t && $0.userId == u.id } }
            return true
        }
    }

    /// Whether a write to this dashboard or one of its tiles is still on its way to the server
    /// (its data is fetched once the server has it, so it never comes back stale).
    public func dashboardWritesPending(_ id: String) -> Bool {
        store.outbox().contains { m in
            if m.entity == Dashboard.entity { return m.id == id }
            guard m.entity == DashboardTile.entity else { return false }
            return m.kind == "delete" || dashboardTiles[m.id]?.dashboardId == id || m.data["dashboard_id"]?.string == id
        }
    }

    // MARK: Insights → tiles

    /// The tile filter for an insight on a list: the list's own place (team, scope, assignee,
    /// delegate) as conditions, kept mandatory, plus the view's filters (which already carry a
    /// cycle's or project's scope).
    public func tileFilter(base: IssueFilter, view: ViewFilter) -> ViewFilter {
        var extra: [FilterCondition] = []
        if let t = base.teamId, t != "-" { extra.append(FilterCondition(.team, .in, [t])) }
        if let a = base.assigneeId { extra.append(FilterCondition(.assignee, .in, [a])) }
        if let d = base.delegateId { extra.append(FilterCondition(.delegate, .in, [d])) }
        switch base.scope {
        case .active: extra.append(FilterCondition(.statusType, .in, ["started", "unstarted"]))
        case .backlog: extra.append(FilterCondition(.statusType, .in, ["backlog"]))
        case .triage: extra.append(FilterCondition(.statusType, .in, ["triage"]))
        case .all, .archived: break
        }
        return view.requiring(extra)
    }

    // MARK: Results

    /// A tile's insight, drawn from the issues the server computed for it.
    public func tileResult(_ tile: DashboardTile, data: DashboardData?, history: StateHistory = [:], now: Date = Date(), calendar: Calendar = .current) -> InsightResult {
        let list = (data?.tiles[tile.id] ?? []).compactMap { issues[$0] }
        return insights(list, spec: tile.spec, teamId: nil, history: history, now: now, calendar: calendar)
    }

    /// A metric tile's number: the total (count, effort), the latest burn-up total, or the
    /// median for times.
    public func tileMetric(_ result: InsightResult) -> String {
        if result.kind == .scatter {
            return result.percentiles[50].map(Insights.duration) ?? "–"
        }
        return Insights.number(result.total)
    }

    /// Clicking a tile (`slice` and `segment` nil), a bar or row, or a cell: its issues, titled.
    public func drill(_ tile: DashboardTile, result: InsightResult, slice: String? = nil, segment: String? = nil) -> DashboardDrill? {
        if slice == nil && segment == nil {
            let ids = result.slices.flatMap(\.issueIds)
            var seen = Set<String>()
            let unique = ids.filter { seen.insert($0).inserted }
            return unique.isEmpty ? nil : DashboardDrill(title: tile.displayTitle, issueIds: unique)
        }
        guard let pick = result.pick(slice: slice, segment: segment) else { return nil }
        let order = result.slices.flatMap(\.issueIds)
        var seen = Set<String>()
        let ids = order.filter { pick.issueIds.contains($0) && seen.insert($0).inserted }
        return DashboardDrill(title: "\(tile.displayTitle) · \(pick.title)", issueIds: ids)
    }

    // MARK: Writing

    @discardableResult
    public func createDashboard(name: String, place: DashboardPlace = .workspace) -> String {
        let id = UUID().uuidString.lowercased()
        var data: Row = ["name": .string(name), "filters": .object([:])]
        switch place {
        case .workspace: break
        case .team(let t): data["team_id"] = .string(t)
        case .personal: data["personal"] = .bool(true)
        }
        submit([Mutation(entity: Dashboard.entity, id: id, kind: "create", data: data)])
        let now = Dates.now()
        patchLocal(entity: Dashboard.entity, id: id, ["owner_id": .from(meId), "creator_id": .from(meId), "created_at": .string(now), "updated_at": .string(now), "refreshed_at": .string(now)])
        return id
    }

    public func updateDashboard(_ id: String, _ fields: Row) {
        guard dashboards[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: Dashboard.entity, id: id, kind: "update", data: fields)])
    }

    public func renameDashboard(_ id: String, _ name: String) {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !n.isEmpty else { return }
        updateDashboard(id, ["name": .string(n)])
    }

    /// Dashboard-wide filters (INS-14); the server resolves "My teams" and "Current user".
    public func setDashboardFilters(_ id: String, _ filter: ViewFilter) {
        updateDashboard(id, ["filters": JSON.decodeObject(ViewJSON.encode(filter))])
    }

    public func setDashboardFiltersHidden(_ id: String, _ hidden: Bool) { updateDashboard(id, ["filters_hidden": .bool(hidden)]) }

    /// "Refresh data" (INS-16): the server stamps its own time and recomputes on the next read.
    public func refreshDashboard(_ id: String) { updateDashboard(id, ["refreshed_at": .string(Dates.now())]) }

    /// "Move to…" (INS-16).
    public func moveDashboard(_ id: String, to place: DashboardPlace) {
        switch place {
        case .workspace: updateDashboard(id, ["team_id": .null, "personal": .bool(false)])
        case .team(let t): updateDashboard(id, ["team_id": .string(t), "personal": .bool(false)])
        case .personal: updateDashboard(id, ["team_id": .null, "personal": .bool(true)])
        }
    }

    /// Reassign the owner (INS-16).
    public func setDashboardOwner(_ id: String, _ userId: String) { updateDashboard(id, ["owner_id": .string(userId)]) }

    public func deleteDashboard(_ id: String) {
        guard dashboards[id] != nil else { return }
        submit([Mutation(entity: Dashboard.entity, id: id, kind: "delete", data: [:])])
    }

    /// "Add to dashboard" (INS-12): an insight as a new tile.
    @discardableResult
    public func addTile(to dashboardId: String, title: String = "", spec: InsightSpec, filters: ViewFilter = ViewFilter(), format: DashboardTileFormat = .chart) -> String {
        let id = UUID().uuidString.lowercased()
        let order = (tiles(of: dashboardId).map(\.sortOrder).max() ?? -1) + 1
        submit([Mutation(entity: DashboardTile.entity, id: id, kind: "create", data: [
            "dashboard_id": .string(dashboardId), "title": .string(title), "format": .string(format.rawValue),
            "spec": JSON.decodeObject(ViewJSON.encode(spec)), "filters": JSON.decodeObject(ViewJSON.encode(filters)), "sort_order": .number(order),
        ])])
        return id
    }

    public func updateTile(_ id: String, _ fields: Row) {
        guard dashboardTiles[id] != nil, !fields.isEmpty else { return }
        submit([Mutation(entity: DashboardTile.entity, id: id, kind: "update", data: fields)])
    }

    public func setTileFormat(_ id: String, _ format: DashboardTileFormat) { updateTile(id, ["format": .string(format.rawValue)]) }

    /// Per-tile filters (INS-15), layered on the dashboard's.
    public func setTileFilters(_ id: String, _ filter: ViewFilter) { updateTile(id, ["filters": JSON.decodeObject(ViewJSON.encode(filter))]) }

    public func removeTile(_ id: String) {
        guard dashboardTiles[id] != nil else { return }
        submit([Mutation(entity: DashboardTile.entity, id: id, kind: "delete", data: [:])])
    }
}

extension JSON {
    /// A JSON object from its text (`{}` when it isn't one).
    static func decodeObject(_ text: String) -> JSON {
        (try? JSONDecoder().decode(JSON.self, from: Data(text.utf8))).flatMap { $0.object == nil ? nil : $0 } ?? .object([:])
    }
}
