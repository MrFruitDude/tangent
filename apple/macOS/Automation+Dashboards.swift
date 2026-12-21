#if DEBUG
import AppKit
import TangentKit

/// Dashboards and the analytics feed (DashboardViews.swift, AnalyticsFeedViews.swift). Each verb
/// calls what the matching control calls. Dashboards and tiles are named by their name/title
/// (case-insensitive); `|` separates arguments.
///
///   dashboards-tab views|dashboards [team key]   the Views page on that tab
///   dashboard-new <name>[|workspace|personal|<team key>]   "New dashboard" (opens it)
///   dashboard-open <name>
///   dashboard-add-insight <dashboard>          the Insights panel's "Add to dashboard" on this list
///   dashboard-add <dashboard>|<preset>         the dashboard's "Add insight" menu
///   dashboard-filter <dashboard>|<field>|<option title>   add a dashboard-wide filter
///   dashboard-filter-clear <dashboard>
///   dashboard-filters-hidden <dashboard> on|off
///   dashboard-tile-format <dashboard>|<tile>|chart|table|metric
///   dashboard-tile-filter <dashboard>|<tile>|<field>|<option title>
///   dashboard-tile-filters <dashboard>|<tile>  open the tile's Filters sheet
///   dashboard-click <dashboard>|<tile>[|<slice title>]   click the tile (metric), a bar or row
///   dashboard-refresh <dashboard>               "Refresh data"
///   dashboard-move <dashboard>|workspace|personal|<team key>
///   dashboard-owner <dashboard>|<person name>
///   dashboard-delete <dashboard>
///   dashboard-wait <dashboard>                  wait for its data to load
///   dashboard-state [<dashboard>]               the dashboard, its filters and each tile's numbers
///   feed-state | feed-set on|off|projects=0|1 | feed-refresh | feed-rotate   the analytics feed
extension Automation {
    func dashboardsVerb(_ command: String, _ arg: String) async -> String? {
        let ws = app.workspace
        let ui = DashboardsUI.shared
        let parts = arg.split(separator: "|", omittingEmptySubsequences: false).map { $0.trimmingCharacters(in: .whitespaces) }
        func dashboard(_ name: String?) -> Dashboard? {
            guard let name, !name.isEmpty else {
                if case .dashboard(let id) = app.destination { return ws.dashboards[id] }
                return nil
            }
            return ws.dashboards.values.first { $0.name.lowercased() == name.lowercased() }
        }
        func tile(_ d: Dashboard, _ title: String?) -> DashboardTile? {
            ws.tiles(of: d.id).first { $0.displayTitle.lowercased() == title?.lowercased() || $0.title.lowercased() == title?.lowercased() }
        }
        func place(_ s: String?) -> DashboardPlace? {
            switch s?.lowercased() {
            case nil, "", "workspace": return .workspace
            case "personal": return .personal
            case let key?: return ws.teams.values.first { $0.key.lowercased() == key }.map { .team($0.id) }
            }
        }
        func option(_ field: String, _ title: String) -> (FilterCondition.Field, String?)? {
            guard let f = FilterCondition.Field(rawValue: field) else { return nil }
            guard let o = app.filterOptions(f).first(where: { $0.title.lowercased() == title.lowercased() }) else { return nil }
            return (f, o.value)
        }
        func describe(_ f: ViewFilter) -> String {
            f.conditions.map { c in let d = app.describe(c); return "\(d.field) \(d.op) \(d.value)" }.joined(separator: ", ")
        }
        switch command {
        case "dashboards-tab":
            let p = arg.split(separator: " ").map(String.init)
            ui.tab = p.first == "views" ? .views : .dashboards
            let team = p.count > 1 ? ws.teams.values.first { $0.key.lowercased() == p[1].lowercased() }?.id : nil
            app.go(.views(team))
            return "ok tab=\(ui.tab.rawValue)"
        case "dashboard-new":
            guard let name = parts.first, !name.isEmpty, let p = place(parts.count > 1 ? parts[1] : nil) else { return "error usage: dashboard-new <name>[|place]" }
            let id = ws.createDashboard(name: name, place: p)
            app.go(.dashboard(id))
            return "ok id=\(id)"
        case "dashboard-open":
            guard let d = dashboard(arg) else { return "error no dashboard '\(arg)'" }
            app.go(.dashboard(d.id))
            return "ok"
        case "dashboard-add-insight":
            guard let d = dashboard(arg) else { return "error no dashboard '\(arg)'" }
            guard InsightsUI.supports(app) else { return "error open a list with insights first" }
            let id = DashboardsUI.addInsight(app, spec: InsightsUI.shared.spec, to: d.id)
            let t = ws.dashboardTiles[id]
            return "ok tile=\(t?.displayTitle ?? id) filters=\(t.map { ViewJSON.encode($0.filters) } ?? "")"
        case "dashboard-add":
            guard parts.count == 2, let d = dashboard(parts[0]) else { return "error usage: dashboard-add <dashboard>|<preset>" }
            guard let preset = AddInsightPresets.all.first(where: { $0.0.lowercased() == parts[1].lowercased() }) else {
                return "error presets: " + AddInsightPresets.all.map(\.0).joined(separator: ", ")
            }
            ws.addTile(to: d.id, title: preset.0, spec: preset.1, format: preset.0 == "Total issues" ? .metric : .chart)
            return "ok"
        case "dashboard-filter":
            guard parts.count == 3, let d = dashboard(parts[0]) else { return "error usage: dashboard-filter <dashboard>|<field>|<option>" }
            guard let (f, v) = option(parts[1], parts[2]) else { return "error no option '\(parts[2])' for \(parts[1])" }
            ws.setDashboardFilters(d.id, FilterChipsEditor.adding(d.filters, f, v))
            return "ok"
        case "dashboard-filter-clear":
            guard let d = dashboard(arg) else { return "error no dashboard '\(arg)'" }
            ws.setDashboardFilters(d.id, ViewFilter())
            return "ok"
        case "dashboard-filters-hidden":
            let p = arg.split(separator: " ").map(String.init)
            guard let d = dashboard(p.dropLast().joined(separator: " ")), let last = p.last else { return "error usage: dashboard-filters-hidden <dashboard> on|off" }
            ws.setDashboardFiltersHidden(d.id, last == "on")
            return "ok"
        case "dashboard-tile-format":
            guard parts.count == 3, let d = dashboard(parts[0]), let t = tile(d, parts[1]), let f = DashboardTileFormat(rawValue: parts[2]) else {
                return "error usage: dashboard-tile-format <dashboard>|<tile>|chart|table|metric"
            }
            ws.setTileFormat(t.id, f)
            return "ok"
        case "dashboard-tile-filter":
            guard parts.count == 4, let d = dashboard(parts[0]), let t = tile(d, parts[1]) else { return "error usage: dashboard-tile-filter <dashboard>|<tile>|<field>|<option>" }
            guard let (f, v) = option(parts[2], parts[3]) else { return "error no option '\(parts[3])' for \(parts[2])" }
            ws.setTileFilters(t.id, FilterChipsEditor.adding(t.filters, f, v))
            return "ok"
        case "dashboard-tile-filters":
            guard parts.count == 2, let d = dashboard(parts[0]), let t = tile(d, parts[1]) else { return "error no tile" }
            ui.editingTile = t.id
            return "ok"
        case "dashboard-click":
            guard parts.count >= 2, let d = dashboard(parts[0]), let t = tile(d, parts[1]) else { return "error usage: dashboard-click <dashboard>|<tile>[|<slice>]" }
            let r = ui.result(app, t)
            var slice: String?
            if parts.count > 2 {
                guard let s = r.slices.first(where: { $0.title.lowercased() == parts[2].lowercased() }) else { return "error no slice '\(parts[2])'" }
                slice = s.id
            }
            guard let drill = ws.drill(t, result: r, slice: slice) else { return "error nothing to open" }
            ui.open(drill, app)
            return "ok title=\(drill.title) list=" + drill.issueIds.compactMap { ws.issues[$0].map(ws.identifier) }.joined(separator: ",")
        case "dashboard-refresh":
            guard let d = dashboard(arg) else { return "error no dashboard '\(arg)'" }
            ui.refresh(app, d.id)
            return "ok"
        case "dashboard-move":
            guard parts.count == 2, let d = dashboard(parts[0]), let p = place(parts[1]) else { return "error usage: dashboard-move <dashboard>|workspace|personal|<team key>" }
            ws.moveDashboard(d.id, to: p)
            return "ok"
        case "dashboard-owner":
            guard parts.count == 2, let d = dashboard(parts[0]) else { return "error usage: dashboard-owner <dashboard>|<person>" }
            guard ws.mayReassign(d) else { return "error only the owner or an admin can hand it over, and not a personal one" }
            guard let u = ws.dashboardOwnerCandidates(d).first(where: { $0.name.lowercased() == parts[1].lowercased() }) else { return "error no candidate '\(parts[1])'" }
            ws.setDashboardOwner(d.id, u.id)
            return "ok"
        case "dashboard-delete":
            guard let d = dashboard(arg) else { return "error no dashboard '\(arg)'" }
            ws.deleteDashboard(d.id)
            return "ok"
        case "dashboard-wait":
            guard let d = dashboard(arg) else { return "error no dashboard '\(arg)'" }
            for _ in 0..<60 {
                await ui.load(app, d.id)
                if ui.data[d.id] != nil, !ui.loading.contains(d.id) { break }
                try? await Task.sleep(nanoseconds: 100_000_000)
            }
            return "ok computed=\(ui.data[d.id]?.computedAt.map { ISO8601DateFormatter().string(from: $0) } ?? "none")"
        case "dashboard-state":
            guard let d = dashboard(arg) else { return "error no dashboard '\(arg)'" }
            let owner = d.ownerId.flatMap { ws.users[$0]?.name } ?? "nobody"
            var out = "name=\(d.name) place=\(ws.placeName(d)) owner=\(owner) filters_hidden=\(d.filtersHidden) filters=[\(describe(d.filters))]"
            out += " refreshed=\(d.refreshedAt.map { ISO8601DateFormatter().string(from: $0) } ?? "none") computed=\(ui.data[d.id]?.computedAt.map { ISO8601DateFormatter().string(from: $0) } ?? "none")"
            for t in ws.tiles(of: d.id) {
                let r = ui.result(app, t)
                let slices = r.slices.prefix(8).map { "\($0.title)=\(r.format(r.sliceTotal($0.id).value))" }.joined(separator: ", ")
                out += " | tile=\(t.displayTitle) format=\(t.format.rawValue) issues=\(r.issueCount) metric=\(ws.tileMetric(r)) own_filters=[\(describe(t.filters))] slices: \(slices)"
            }
            return "ok " + out
        case "feed-state":
            let f = AnalyticsFeedUI.shared
            await f.load(app)
            guard let s = f.status else { return "error \(f.error ?? "no status")" }
            return "ok enabled=\(s.enabled) projects=\(s.includeProjects) issues=\(s.issues) project_rows=\(s.projects) refreshed=\(s.refreshedAt.map { ISO8601DateFormatter().string(from: $0) } ?? "none") issues_csv=\(s.urls?.issuesCSV ?? "none") xlsx=\(s.urls?.xlsx ?? "none")"
        case "feed-set":
            let f = AnalyticsFeedUI.shared
            switch arg {
            case "on": await f.set(app, enabled: true)
            case "off": await f.set(app, enabled: false)
            case "projects=0": await f.set(app, includeProjects: false)
            case "projects=1": await f.set(app, includeProjects: true)
            default: return "error usage: feed-set on|off|projects=0|1"
            }
            return f.error.map { "error \($0)" } ?? "ok enabled=\(f.status?.enabled ?? false)"
        case "feed-refresh":
            await AnalyticsFeedUI.shared.refresh(app)
            return AnalyticsFeedUI.shared.error.map { "error \($0)" } ?? "ok refreshed=\(AnalyticsFeedUI.shared.status?.refreshedAt.map { ISO8601DateFormatter().string(from: $0) } ?? "none")"
        case "feed-rotate":
            await AnalyticsFeedUI.shared.rotate(app)
            return AnalyticsFeedUI.shared.error.map { "error \($0)" } ?? "ok issues_csv=\(AnalyticsFeedUI.shared.status?.urls?.issuesCSV ?? "none")"
        default:
            return nil
        }
    }
}
#endif
