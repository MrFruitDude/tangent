#if DEBUG
import AppKit
import Foundation
import TangentKit

/// Project view display options, the timeline, following a project view and initiative views
/// (`Shared/ProjectViewsUI.swift`, `Shared/ProjectTimeline.swift`), driven through the same
/// state the menus and buttons change. One verb, `pview <sub> <args>`:
///
///     pview display                         the Projects page's display options
///     pview group <grouping>                none|status|priority|lead|member|health|start|target|initiative|team
///     pview order <ordering>                manual|status|priority|updated|created
///     pview reverse on|off
///     pview completed all|pastWeek|pastMonth|pastYear|none
///     pview list                            what the page lists, by group: `Group: a,b | Group: c`
///     pview zoom week|month|quarter|year    the timeline toolbar's zoom
///     pview props lead,health,...           the bar details shown (Timeline › Properties)
///     pview cycles <team key>|none          the team whose cycles show behind the timeline
///     pview scroll today|<YYYY-MM-DD>       scroll the timeline (the Today button: `today`)
///     pview timeline                        scale, first visible day, ticks, bars and cycle bands
///     pview tab-save                        "Save display to …" for the open Projects page tab
///     pview follow <view>|on|off            Follow view / Unfollow view on a project view tab
///     pview inbox-open <project>            open the newest project-view notification about it
///     pview initiatives                     open the Initiatives page
///     pview ifilter <field> <value>|clear   the initiative filter menu (toggles a value)
///     pview igroup <grouping>  pview iorder <ordering>  pview ireverse on|off
///     pview isave <name>                    Save view on the Initiatives page
///     pview iview <name>|none               click an initiative view pill
///     pview isave-display                   "Save display to …" for the open initiative view
///     pview ilist                           what the Initiatives page lists, by group
extension Automation {
    func projectViewsVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "pview" else { return nil }
        let ws = app.workspace
        let ui = app.projectUI
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: pview <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""
        let vui = InitiativeViewUI.shared
        let day: (Date) -> String = { d in
            let f = DateFormatter()
            f.locale = Locale(identifier: "en_US_POSIX")
            f.dateFormat = "yyyy-MM-dd"
            return f.string(from: d)
        }
        func onOff(_ s: String) -> Bool? { s == "on" ? true : s == "off" ? false : nil }

        switch sub {
        case "display":
            let d = ui.display(layout: app.projectLayout)
            return "layout=\(d.layout ?? "-") grouping=\(d.grouping ?? "-") ordering=\(d.ordering ?? "-") reverse=\(d.reverse ?? false) "
                + "completed=\(d.completed ?? "-") zoom=\(d.timelineZoom ?? "-") props=\((d.timelineProperties ?? []).joined(separator: ",")) "
                + "cycles=\(d.cycleTeamId.flatMap { ws.teams[$0]?.key } ?? "none")"
        case "group":
            guard let g = ProjectGrouping(rawValue: rest) else { return "error grouping: " + ProjectGrouping.allCases.map(\.rawValue).joined(separator: "|") }
            ui.grouping = g; return "ok"
        case "order":
            guard let o = ProjectOrdering(rawValue: rest) else { return "error ordering: " + ProjectOrdering.allCases.map(\.rawValue).joined(separator: "|") }
            ui.ordering = o; return "ok"
        case "reverse":
            guard let on = onOff(rest) else { return "error usage: pview reverse on|off" }
            ui.reverse = on; return "ok"
        case "completed":
            guard let c = CompletedProjects(rawValue: rest) else { return "error completed: " + CompletedProjects.allCases.map(\.rawValue).joined(separator: "|") }
            ui.completed = c; return "ok"
        case "list":
            let list = app.listedProjects
            return ws.projectGroups(list, by: ui.grouping).filter { !$0.projects.isEmpty }
                .map { "\($0.title): " + $0.projects.map(\.name).joined(separator: ",") }.joined(separator: " | ")
        case "zoom":
            guard let z = TimelineZoom(rawValue: rest) else { return "error zoom: week|month|quarter|year" }
            ui.zoom = z; return "ok"
        case "props":
            let props = rest.split(separator: ",").compactMap { TimelineProperty(rawValue: String($0)) }
            ui.timelineProperties = props
            return "ok " + props.map(\.rawValue).joined(separator: ",")
        case "cycles":
            if rest == "none" { ui.cycleTeamId = nil; return "ok" }
            guard let t = ws.team(forKey: rest) else { return "error no team '\(rest)'" }
            ui.cycleTeamId = t.id; return "ok"
        case "scroll":
            let target: Date? = rest == "today" ? Date() : ProjectTimeline.scale([], ws, zoom: ui.zoom).day(rest)
            guard let target else { return "error usage: pview scroll today|YYYY-MM-DD" }
            ui.timelineScrollTo = target; return "ok"
        case "timeline":
            let list = app.listedProjects
            let s = ProjectTimeline.scale(list, ws, zoom: ui.zoom)
            let majors = s.ticks().filter(\.major).map(\.label).joined(separator: ",")
            let bars = list.compactMap { p in s.bar(start: p.startDate, target: p.targetDate).map { "\(p.name)@\(Int($0.x))+\(Int($0.width))" } }.joined(separator: " ")
            let bands = s.bands(ws.timelineCycles(team: ui.cycleTeamId), now: Date()).map { "\($0.label)@\(Int($0.x))+\(Int($0.width))\($0.current ? "*" : "")" }.joined(separator: " ")
            return "zoom=\(ui.zoom.rawValue) dayWidth=\(ui.zoom.dayWidth) start=\(day(s.start)) end=\(day(s.end)) width=\(Int(s.width)) "
                + "offset=\(Int(ui.timelineOffset)) firstVisible=\(ui.timelineFirstDay.map(day) ?? "-") today@\(Int(s.x(Date()))) "
                + "majors=[\(majors)] bars=[\(bars)] cycles=[\(bands)] props=\(ui.timelineProperties.map(\.rawValue).joined(separator: ","))"
        case "tab-save":
            guard ui.viewTab != nil else { return "error no Projects page tab is open" }
            app.saveProjectTabDisplay(); return "ok"
        case "follow":
            let f = rest.components(separatedBy: "|")
            guard f.count == 2, let on = onOff(f[1]) else { return "error usage: pview follow <view>|on|off" }
            guard let v = ws.views.values.first(where: { $0.kind == .projects && $0.name.lowercased() == f[0].lowercased() }) else { return "error no project view '\(f[0])'" }
            ws.followView(v.id, on)
            return "ok following=\(ws.isFollowingView(v.id))"
        case "inbox-open":
            // Click the newest project-view notification about a project in the inbox.
            guard let n = ws.notifications.values.filter({ ($0.kind == .projectViewEntered || $0.kind == .projectViewChanged)
                && $0.projectId.flatMap { ws.projects[$0]?.name.lowercased() } == rest.lowercased() }).max(by: { $0.createdAt < $1.createdAt })
            else { return "error no project view notification about '\(rest)'" }
            app.go(.inbox); app.openNotification(n.id)
            return "ok \(n.kind.rawValue): \(n.sentence(in: ws))"
        case "initiatives":
            app.go(.initiatives); return "ok"
        case "ifilter":
            if rest == "clear" { vui.filter = InitiativeFilter(); return "ok" }
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, let field = InitiativeCondition.Field(rawValue: p[0]) else { return "error usage: pview ifilter <field> <value>" }
            let value: String? = switch field {
            case .owner: p[1] == "none" ? nil : ws.users.values.first { $0.name.lowercased() == p[1].lowercased() }?.id
            case .team: ws.team(forKey: p[1])?.id
            case .customer: p[1] == "none" ? nil : ws.customers.values.first { $0.name.lowercased() == p[1].lowercased() }?.id
            default: p[1] == "none" ? nil : p[1]
            }
            vui.filter.toggle(field, value); return "ok"
        case "igroup":
            guard let g = InitiativeGrouping(rawValue: rest) else { return "error grouping: " + InitiativeGrouping.allCases.map(\.rawValue).joined(separator: "|") }
            vui.grouping = g; return "ok"
        case "iorder":
            guard let o = ProjectOrdering(rawValue: rest) else { return "error ordering" }
            vui.ordering = o; return "ok"
        case "ireverse":
            guard let on = onOff(rest) else { return "error usage: pview ireverse on|off" }
            vui.reverse = on; return "ok"
        case "isave":
            vui.save(name: rest, in: ws)
            return vui.viewId.map { "ok \($0)" } ?? "error not saved"
        case "isave-display":
            guard vui.displayChanged(in: ws) else { return "error nothing to save (no open view, or its display is unchanged)" }
            vui.saveDisplay(in: ws)
            try? await Task.sleep(for: .milliseconds(400))
            return "ok " + (vui.viewId.flatMap { ws.views[$0]?.displayJSON } ?? "")
        case "iview":
            if rest == "none" { vui.open(nil, in: ws); return "ok" }
            guard let v = ws.initiativeViews.first(where: { $0.name.lowercased() == rest.lowercased() }) else { return "error no initiative view '\(rest)'" }
            vui.open(v.id, in: ws)
            return "ok grouping=\(vui.grouping.rawValue) ordering=\(vui.ordering.rawValue) reverse=\(vui.reverse)"
        case "ilist":
            let open = vui.viewId.flatMap { ws.views[$0]?.name } ?? "-"
            let groups = ws.initiativeGroups(vui.listed(in: ws), by: vui.grouping)
                .map { "\($0.title): " + $0.initiatives.map(\.name).joined(separator: ",") }.joined(separator: " | ")
            return "view=\(open) views=\(ws.initiativeViews.map(\.name).joined(separator: ",")) \(groups)"
        default:
            return "error unknown pview command '\(sub)'"
        }
    }
}
#endif
