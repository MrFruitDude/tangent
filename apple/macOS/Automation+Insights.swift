#if DEBUG
import AppKit
import TangentKit

/// Insights (InsightsPanel.swift, TangentKit Insights.swift). Each verb calls what the panel's
/// controls, chart and table call; `key cmd+shift+i` drives the shortcut itself. Files go to the
/// given absolute path instead of a save panel, and links stay in `lastCopied`.
///
///   insights [on|off|toggle]            open or close the panel (on this list)
///   insights-spec k=v …                 measure=<count|effort|cycle_time|lead_time|triage_time|age>
///                                       slice=<dimension> segment=<dimension> archived=0|1
///                                       unprioritized=0|1 zoom=<25|50|75|95|off>
///   insights-state                      the panel, its spec, slices with totals, segments,
///                                       percentiles, the pick and the list it leaves
///   insights-hover <slice title>[|<segment title>]   hover a bar (tooltip) and its table row
///                                       (titles, or #<n> for the nth from 0)
///   insights-pick <slice title>[|<segment title>]    click a bar, row or cell; `|<segment>` alone
///                                       clicks a column; replies with the listed issues
///   insights-clear                      clear the pick
///   insights-dot <identifier>|slowest   click that issue's dot (or the highest one)
///   insights-dot-hover <identifier>     hover that issue's dot; replies with the card's lines
///   insights-zoom P25|P50|P75|P95       click a percentile chip or line (again: zoom out)
///   insights-full on|off                full screen
///   insights-csv <absolute path>        "Download data as CSV"
///   insights-link                       "Copy link": the link it would copy
///   insights-open <link>|copied         close the panel, then open a link (as the app does for
///                                       tangent:// URLs); `copied` opens the last copied link
///   insights-wait                       wait until the status history has loaded
extension Automation {
    func insightsVerb(_ command: String, _ arg: String) async -> String? {
        let ui = InsightsUI.shared
        func result() -> InsightResult { ui.result(app) }
        // A title, or `#<n>` for the nth (from 0), for date buckets whose titles move with the clock.
        func find(_ groups: [InsightGroup], _ title: String) -> InsightGroup? {
            if title.hasPrefix("#"), let n = Int(title.dropFirst()) { return groups.indices.contains(n) ? groups[n] : nil }
            return groups.first { $0.title.lowercased() == title.lowercased() }
        }
        func slice(_ title: String) -> InsightGroup? { find(result().slices, title) }
        func segment(_ title: String) -> InsightGroup? { find(result().segments, title) }
        func listed() -> String {
            let ws = app.workspace
            return app.listedIssues.map { ws.identifier($0) }.joined(separator: ",")
        }
        switch command {
        case "insights":
            guard InsightsUI.supports(app) else { return "error insights are on custom views, team issues, project issues and cycles" }
            switch arg {
            case "on": ui.open = true
            case "off": ui.close()
            default: ui.toggle(app)
            }
            return "ok open=\(ui.open)"
        case "insights-spec":
            for pair in arg.split(separator: " ") {
                let kv = pair.split(separator: "=", maxSplits: 1).map(String.init)
                guard kv.count == 2 else { return "error expected key=value, got \(pair)" }
                switch kv[0] {
                case "measure":
                    guard let m = InsightMeasure(rawValue: kv[1]) else { return "error measure: \(InsightMeasure.allCases.map(\.rawValue).joined(separator: "|"))" }
                    ui.spec.measure = m
                case "slice", "segment":
                    guard let d = InsightDimension(rawValue: kv[1]) else { return "error dimension: \(InsightDimension.allCases.map(\.rawValue).joined(separator: "|"))" }
                    if kv[0] == "slice" { ui.spec.slice = d } else { ui.spec.segment = d }
                case "archived": ui.spec.includeArchived = kv[1] == "1"
                case "unprioritized": ui.spec.includeUnprioritized = kv[1] == "1"
                case "zoom": ui.spec.zoom = Int(kv[1])
                default: return "error unknown key \(kv[0])"
                }
            }
            ui.clearPick()
            return "ok " + ViewJSON.encode(ui.spec)
        case "insights-state":
            let r = result()
            let slices = r.slices.map { s -> String in
                let cells = (r.spec.segment != .none || r.kind == .burnUp) ? " [" + r.segments.compactMap { g in r.cell(s.id, g.id).map { "\(g.title)=\(r.format($0.value))" } }.joined(separator: ", ") + "]" : ""
                return "\(s.title)=\(r.format(r.sliceTotal(s.id).value))\(cells)"
            }
            var out = "open=\(ui.open) full=\(ui.fullScreen) kind=\(r.kind) spec=\(ViewJSON.encode(r.spec)) issues=\(r.issueCount) total=\(r.format(r.total))"
            out += " slices: " + slices.joined(separator: "; ")
            if r.kind == .scatter {
                out += " | dots=\(r.points.count) " + InsightSpec.percentiles.map { "P\($0)=\(r.percentiles[$0].map(Insights.duration) ?? "-")" }.joined(separator: " ")
                out += " yTop=\(Insights.duration(r.yDomainTop))"
            }
            out += " | history=\(ui.history.count)"
            if let p = ui.activePick(app) { out += " | pick=\(p.title) list=\(listed())" }
            return out
        case "insights-hover":
            let parts = arg.components(separatedBy: "|")
            guard let s = slice(parts[0]) else { return "error no slice '\(parts[0])'" }
            ui.hoverSlice = s.id
            ui.hoverSegment = parts.count > 1 ? segment(parts[1])?.id : nil
            // The hover card's text (TangentKit `barHover`): value, share of the bar, share of the total.
            guard let h = result().barHover(s.id) else { return "ok \(s.title)" }
            let rows = h.rows.map { r in [r.title, r.formatted, InsightBarHover.percent(r.ofBar), InsightBarHover.percent(r.ofTotal)].compactMap { $0 }.joined(separator: " ") }
            return "ok \(h.title) · " + (rows + ["Total \(h.formattedTotal)" + (InsightBarHover.percent(h.totalShare).map { " " + $0 } ?? "")]).joined(separator: " · ")
        case "insights-dot-hover":
            // Hovering a dot: its card (issue, time, slice and segment).
            let ws = app.workspace
            let key = arg == "slowest" ? result().points.max { $0.value < $1.value }.flatMap { ws.issues[$0.issueId] }.map { ws.identifier($0) } ?? "" : arg
            guard let issue = ws.issue(forKey: key), let h = result().dotHover(issue.id) else { return "error no dot for \(arg)" }
            ui.hoverPoint = issue.id
            return "ok \(ws.identifier(issue)) \(result().spec.measure.title): \(h.value)" + (h.slice.map { " · \($0.dimension): \($0.value)" } ?? "")
                + (h.segment.map { " · \($0.dimension): \($0.value)" } ?? "")
        case "insights-pick":
            let parts = arg.components(separatedBy: "|")
            let s = parts[0].isEmpty ? nil : slice(parts[0])
            let g = parts.count > 1 ? segment(parts[1]) : nil
            if !parts[0].isEmpty && s == nil { return "error no slice '\(parts[0])'" }
            if parts.count > 1 && g == nil { return "error no segment '\(parts[1])'" }
            ui.setPick(slice: s?.id, segment: g?.id, result(), app)
            guard let p = ui.activePick(app) else { return "ok cleared" }
            return "ok \(p.title): \(p.issueIds.count) issues; list=\(listed())"
        case "insights-clear":
            ui.clearPick()
            return "ok list=\(app.listedIssues.count)"
        case "insights-dot":
            let ws = app.workspace
            // "slowest": the highest dot (what the eye goes to first).
            let key = arg == "slowest" ? result().points.max { $0.value < $1.value }.flatMap { ws.issues[$0.issueId] }.map { ws.identifier($0) } ?? "" : arg
            guard let issue = ws.issue(forKey: key) else { return "error no issue \(arg)" }
            guard result().points.contains(where: { $0.issueId == issue.id }) else { return "error \(arg) has no dot" }
            ui.openDot(issue.id, app)
            return "ok opened \(app.openIssueId.flatMap { ws.issues[$0] }.map { ws.identifier($0) } ?? "-")"
        case "insights-zoom":
            // A percentile chip or line click: "P50" zooms, the same again backs out.
            guard let n = Int(arg.uppercased().replacingOccurrences(of: "P", with: "")), InsightSpec.percentiles.contains(n) else { return "error usage: insights-zoom P25|P50|P75|P95" }
            ui.toggleZoom(n)
            return "ok zoom=\(ui.spec.zoom.map { "P\($0)" } ?? "off") yTop=\(Insights.duration(result().yDomainTop))"
        case "insights-full":
            ui.fullScreen = arg != "off"
            return "ok full=\(ui.fullScreen)"
        case "insights-csv":
            guard arg.hasPrefix("/") else { return "error usage: insights-csv <absolute path>" }
            let data = ui.csv(app)
            do { try data.write(to: URL(fileURLWithPath: arg)) } catch { return "error \(error.localizedDescription)" }
            return "ok \(ui.spec.fileName) \(data.count) bytes"
        case "insights-link":
            guard let l = ui.copyLink(app) else { return "error no link for this list" }
            return "ok copied=\(app.lastCopied == l) \(l)"
        case "insights-open":
            // "copied": the link "Copy link" put in `lastCopied`. An https link on the server opens
            // the app through the server's redirect to tangent:// (links.rs), which keeps the query.
            var link = arg == "copied" ? app.lastCopied ?? "" : arg
            if let base = app.linkBase?.absoluteString, link.hasPrefix("http") {
                var b = base; while b.hasSuffix("/") { b.removeLast() }
                if link.hasPrefix(b + "/") { link = "tangent://" + link.dropFirst(b.count + 1) }
            }
            guard let url = URL(string: link) else { return "error bad link" }
            ui.close()
            app.handle(url)
            return "ok open=\(ui.open) spec=\(ViewJSON.encode(ui.spec)) at=\(app.title)"
        case "insights-wait":
            for _ in 0..<100 {
                await ui.loadHistoryIfNeeded(app)
                if !ui.loadingHistory { break }
                try? await Task.sleep(nanoseconds: 50_000_000)
            }
            return "ok history=\(ui.history.count)"
        default:
            return nil
        }
    }
}
#endif
