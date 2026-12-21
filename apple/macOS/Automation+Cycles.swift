#if DEBUG
import Foundation
import TangentKit

/// Cycles, driven through the same state and calls the views use. One verb, `cyc <sub> <args>`;
/// a cycle is `<KEY>/<number>`:
///
///     cyc list <KEY>                         the cycles page as shown: groups, gaps, metrics
///     cyc info <KEY>/<n>                     dates, progress, score, capacity, snapshots
///     cyc archived <KEY>/<n> | cyc restore <KEY>/<n>  archive row actions
///     cyc graph <KEY>/<n>                    the progress graph's points
///     cyc sidebar                            whether the details sidebar is open (⌘I toggles it: `key cmd+i`)
///     cyc open rename|describe|reschedule <KEY>/<n>   the row's context menu items
///     cyc draft name|description|start|end <value>  type into the open sheet (dates YYYY-MM-DD)
///     cyc save | cyc cancel                  the sheet's buttons
///     cyc start-now <KEY>/<n> | cyc end-today <KEY>/<n>   the context menu items
///     cyc menu <KEY>/<n>                     the context menu's items for that cycle
///     cyc auto-started <KEY> on|off          Settings › Add started issues (may ask first)
///     cyc auto-answer cycle|backlog          the confirmation dialog's buttons
///     cyc feed <KEY>                         the calendar address the settings row shows
///     cyc settings-scroll [calendar]         scroll team settings to the cycles (or calendar) section
///     cyc first-start <KEY> open|close       the "First cycle starts" date picker
///     cyc rotate-ask <KEY> | cyc rotate-confirm   "New address" and its confirmation
///     cyc download <KEY> <path>              what "Download .ics" opens, saved to <path>
///     cyc subscribe <KEY>/<n> google|copy|download   a cycle menu's "Subscribe to calendar" item: its target
extension Automation {
    func cyclesVerb(_ command: String, _ arg: String) async -> String? {
        guard command == "cyc" else { return nil }
        let ws = app.workspace
        let ui = CycleUI.shared
        let words = arg.split(separator: " ", maxSplits: 1).map(String.init)
        guard let sub = words.first else { return "error usage: cyc <sub> <args>" }
        let rest = words.count > 1 ? words[1] : ""

        func team(_ key: String) -> Team? { ws.team(forKey: key) }
        func cycle(_ spec: String) -> Cycle? {
            let p = spec.split(separator: "/").map(String.init)
            guard p.count == 2, let t = team(p[0]), let n = Int(p[1]) else { return nil }
            return ws.cycles(team: t.id).first { $0.number == n }
        }
        func day(_ s: String, _ teamId: String) -> Date? {
            let p = s.split(separator: "-").compactMap { Int($0) }
            guard p.count == 3 else { return nil }
            return ws.cycleCalendar(team: teamId).date(from: DateComponents(year: p[0], month: p[1], day: p[2]))
        }
        func amount(_ v: Double) -> String { v.rounded() == v ? String(Int(v)) : String(format: "%.2f", v) }
        func progress(_ p: CycleProgress?) -> String {
            guard let p else { return "-" }
            return "scope=\(amount(p.scope)) started=\(amount(p.started)) completed=\(amount(p.completed)) unit=\(p.unit.rawValue) score=\(p.score.map(CycleText.percent) ?? "-")"
        }

        switch sub {
        case "archived", "restore":
            let parts = rest.split(separator: "/")
            guard parts.count == 2, let t = team(String(parts[0])), let number = Int(parts[1]),
                  let c = ws.archivedCycles(team: t.id).first(where: { $0.number == number }) else { return "error unknown archived cycle" }
            if sub == "restore" {
                guard TeamRules.manages(ws, team: t.id) else { return "error cannot restore this cycle" }
                ws.restoreCycle(c.id)
                return "restoring \(c.displayName)"
            }
            app.go(.cycle(c.id))
            ui.sidebar = true
            ui.open(.rename(c.id), ws)
            return "archived \(c.displayName) rename=\(ui.sheet != nil) frozen=\(ws.cycleGraph(c.id)?.frozen == true)"
        case "list":
            guard let t = team(rest) else { return "error unknown team" }
            let now = Date()
            let all = ws.cycles(team: t.id).sorted { $0.startsAt < $1.startsAt }
            let gaps = ws.cycleGaps(team: t.id)
            return all.map { c in
                let state = c.isActive(at: now) ? "current" : c.isUpcoming(at: now) ? "upcoming" : "past"
                var line = "\(c.displayName) #\(c.number) \(CycleText.range(c, ws)) \(state)"
                if let d = c.description { line += " desc=\"\(d)\"" }
                if let cap = ws.cycleCapacity(c.id, now: now) { line += " capacity=\(amount(cap.planned))/\(amount(cap.capacity))\(cap.fits ? "" : " over")" }
                if state == "past" { line += " score=\(ws.cycleScore(c.id).map(CycleText.percent) ?? "-")" }
                if let g = gaps[c.id] { line += " | then \(g.title)" }
                return line
            }.joined(separator: "\n")
        case "info":
            guard let c = cycle(rest) else { return "error unknown cycle" }
            let snaps = ws.snapshots(of: c.id)
            return "\(c.displayName) \(c.startsAt.ISO8601Format())..\(c.endsAt.ISO8601Format()) completed=\(c.completedAt != nil) "
                + "now: \(progress(ws.cycleProgress(c.id))) final: \(progress(ws.finalProgress(c.id))) snapshots=\(snaps.count)"
                + (snaps.last.map { " last=\($0.day)" } ?? "")
        case "graph":
            guard let c = cycle(rest), let g = ws.cycleGraph(c.id) else { return "error unknown cycle" }
            let f = DateFormatter()
            f.dateFormat = "MM-dd"
            f.timeZone = ws.cycleCalendar(team: c.teamId).timeZone
            return "frozen=\(g.frozen) unit=\(g.unit.rawValue) " + g.points.map { "\(f.string(from: $0.date)):\(amount($0.scope))/\(amount($0.started))/\(amount($0.completed))" }.joined(separator: " ")
        case "sidebar":
            return ui.sidebar ? "open" : "closed"
        case "open":
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, let c = cycle(p[1]) else { return "error usage: cyc open rename|describe|reschedule <KEY>/<n>" }
            switch p[0] {
            case "rename": ui.open(.rename(c.id), ws)
            case "describe": ui.open(.describe(c.id), ws)
            case "reschedule": ui.open(.reschedule(c.id), ws)
            default: return "error unknown sheet"
            }
            return "ok"
        case "draft":
            guard let s = ui.sheet, let c = ws.cycles[s.cycleId] else { return "error no sheet open" }
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            let value = p.count > 1 ? p[1] : ""
            switch p.first {
            case "name": ui.draftName = value
            case "description": ui.draftDescription = value
            case "start": guard let d = day(value, c.teamId) else { return "error date" }; ui.draftStart = d
            case "end": guard let d = day(value, c.teamId) else { return "error date" }; ui.draftEnd = d
            default: return "error draft name|description|start|end"
            }
            return "ok"
        case "save":
            guard ui.sheet != nil else { return "error no sheet open" }
            ui.save(ws)
            return "ok"
        case "cancel":
            ui.sheet = nil
            return "ok"
        case "menu":
            guard let c = cycle(rest) else { return "error unknown cycle" }
            var items = ["Rename…", "Edit description…"]
            let parent = CycleActions.scheduleParent(ws, c.teamId)
            if let parent, c.completedAt == nil { items.append("Dates follow \(parent.name)'s cycles") }
            if parent == nil, c.completedAt == nil { items.append(c.isActive() ? "Change end date…" : "Reschedule…") }
            if CycleActions.canStartNow(ws, c) { items.append("Start now") }
            if c.isActive(), parent == nil { items.append("End today") }
            items.append("Subscribe to calendar › Google Calendar, Copy calendar address, Download .ics file")
            return items.joined(separator: " | ")
        case "start-now":
            guard let c = cycle(rest) else { return "error unknown cycle" }
            guard CycleActions.canStartNow(ws, c) else { return "error the menu doesn't offer Start now for this cycle" }
            CycleActions.startNow(ws, c.id)
            return "ok"
        case "end-today":
            guard let c = cycle(rest), c.isActive() else { return "error not the current cycle" }
            guard CycleActions.scheduleParent(ws, c.teamId) == nil else { return "error the menu doesn't offer End today for a sub-team" }
            CycleActions.endToday(ws, c.id)
            return "ok"
        case "auto-started":
            let p = rest.split(separator: " ").map(String.init)
            guard p.count == 2, let t = team(p[0]) else { return "error usage: cyc auto-started <KEY> on|off" }
            ui.setAutoAddStarted(ws, team: t.id, p[1] == "on")
            return ui.askAutoAdd == t.id ? "asking: \(ws.looseStartedIssues(team: t.id).count) started issues without a cycle" : "ok"
        case "auto-answer":
            guard ui.askAutoAdd != nil, ["cycle", "backlog"].contains(rest) else { return "error no question open, or answer cycle|backlog" }
            ui.answerAutoAdd(ws, rest)
            return "ok"
        case "feed":
            guard let t = team(rest) else { return "error unknown team" }
            if ui.feeds[t.id] == nil { await ui.loadFeed(app.sync.config, team: t.id) }
            if let e = ui.feedError[t.id] { return "error \(e)" }
            guard let f = ui.feeds[t.id] else { return "error no feed" }
            return "\(f.name) url=\(f.url) webcal=\(f.webcal) google=\(f.google)"
        case "settings-scroll":
            app.settingsScrollTarget = rest == "calendar" ? "cycle-calendar" : "cycles"
            return "ok"
        case "first-start":
            // The "First cycle starts" chip: opens or closes its date picker.
            let p = rest.split(separator: " ").map(String.init)
            guard p.count == 2, let t = team(p[0]) else { return "error usage: cyc first-start <KEY> open|close" }
            ui.firstStartOpen = p[1] == "open" ? t.id : nil
            return "ok"
        case "rotate-ask":
            // The "New address" button: asks before replacing.
            guard let t = team(rest) else { return "error unknown team" }
            ui.confirmRotate = t.id
            return "ok"
        case "rotate-confirm":
            // The dialog's "Replace address" button.
            guard let t = ui.confirmRotate else { return "error no question open" }
            ui.confirmRotate = nil
            let old = ui.feeds[t]?.url
            await ui.loadFeed(app.sync.config, team: t, rotate: true)
            return "old=\(old ?? "-") new=\(ui.feeds[t]?.url ?? "-")"
        case "subscribe":
            // A cycle menu's "Subscribe to calendar" item: what it would open or copy. Nothing is
            // opened and the clipboard is left alone.
            let p = rest.split(separator: " ").map(String.init)
            guard p.count == 2, let c = cycle(p[0]), let kind = CycleUI.Subscribe(rawValue: p[1]) else { return "error usage: cyc subscribe <KEY>/<n> google|copy|download" }
            guard let target = await ui.subscription(kind, app.sync.config, team: c.teamId) else { return "error \(ui.feedError[c.teamId] ?? "no feed")" }
            return target
        case "download":
            // Fetch what the "Download .ics" link opens and save it, reporting how it was served.
            let p = rest.split(separator: " ", maxSplits: 1).map(String.init)
            guard p.count == 2, let t = team(p[0]) else { return "error usage: cyc download <KEY> <path>" }
            if ui.feeds[t.id] == nil { await ui.loadFeed(app.sync.config, team: t.id) }
            guard let f = ui.feeds[t.id], let url = URL(string: f.downloadURL) else { return "error no feed" }
            guard let (data, res) = try? await URLSession.shared.data(from: url), let http = res as? HTTPURLResponse else { return "error fetch failed" }
            do { try data.write(to: URL(fileURLWithPath: p[1])) } catch { return "error \(error.localizedDescription)" }
            return "status=\(http.statusCode) type=\(http.value(forHTTPHeaderField: "Content-Type") ?? "-") disposition=\(http.value(forHTTPHeaderField: "Content-Disposition") ?? "-") bytes=\(data.count) url=\(f.downloadURL)"
        default:
            return "error unknown cyc command '\(sub)'"
        }
    }
}
#endif
