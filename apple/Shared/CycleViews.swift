import SwiftUI
import Charts
import TangentKit

// Cycles: the list page (with gaps, capacity and scores), the cycle details sidebar and its
// progress graph, the edit sheets, and the team's cycle settings. Shared by the Mac and iOS apps.

// MARK: State

/// What the cycle pages are editing, kept outside the views so the debug automation channel
/// drives exactly the state the context menu and sheets use.
@MainActor @Observable
final class CycleUI {
    static let shared = CycleUI()

    enum Sheet: Identifiable, Equatable {
        case rename(String), describe(String), reschedule(String)
        var id: String {
            switch self {
            case .rename(let c): "rename-\(c)"
            case .describe(let c): "describe-\(c)"
            case .reschedule(let c): "reschedule-\(c)"
            }
        }
        var cycleId: String {
            switch self {
            case .rename(let c), .describe(let c), .reschedule(let c): c
            }
        }
    }

    var sheet: Sheet?
    var draftName = ""
    var draftDescription = ""
    /// First and last day (inclusive) shown in the reschedule sheet.
    var draftStart = Date()
    var draftEnd = Date()
    /// The team whose "auto-add started issues" switch is waiting for an answer about loose issues.
    var askAutoAdd: String?
    var feeds: [String: CycleCalendarFeed] = [:]
    var feedError: [String: String] = [:]
    /// The team whose "New address" button is waiting for a confirmation.
    var confirmRotate: String?
    /// The team whose first-start date picker is open.
    var firstStartOpen: String?
    /// iOS: the cycle details sheet (the Mac shows the sidebar instead).
    var detailsOpen = false

    static let sidebarKey = "tangent.cycleSidebar"
    /// The details sidebar on a cycle's page (⌘I).
    var sidebar: Bool {
        didSet { UserDefaults.standard.set(sidebar, forKey: Self.sidebarKey) }
    }

    init() {
        sidebar = UserDefaults.standard.object(forKey: Self.sidebarKey) as? Bool ?? true
    }

    func open(_ s: Sheet, _ ws: Workspace) {
        guard let c = ws.cycles[s.cycleId], c.archivedAt == nil else { return }
        let cal = ws.cycleCalendar(team: c.teamId)
        draftName = c.name ?? ""
        draftDescription = c.description ?? ""
        draftStart = c.startsAt
        draftEnd = cal.date(byAdding: .day, value: -1, to: cal.startOfDay(for: c.endsAt)) ?? c.endsAt
        sheet = s
    }

    /// The sheet's Save button.
    func save(_ ws: Workspace) {
        guard let s = sheet, let c = ws.cycles[s.cycleId], c.archivedAt == nil else { sheet = nil; return }
        switch s {
        case .rename:
            if draftName != (c.name ?? "") { ws.renameCycle(c.id, draftName.trimmingCharacters(in: .whitespacesAndNewlines)) }
        case .describe:
            if draftDescription != (c.description ?? "") { ws.setCycleDescription(c.id, draftDescription) }
        case .reschedule:
            let cal = ws.cycleCalendar(team: c.teamId)
            let start = cal.startOfDay(for: draftStart)
            let end = cal.date(byAdding: .day, value: 1, to: cal.startOfDay(for: draftEnd)) ?? draftEnd
            let movesStart = c.startsAt > Date() && start != c.startsAt
            ws.rescheduleCycle(c.id, start: movesStart ? start : nil, end: end != c.endsAt ? end : nil)
        }
        sheet = nil
    }

    /// Settings › Cycles › Auto-add started issues.
    func setAutoAddStarted(_ ws: Workspace, team: String, _ on: Bool) {
        if on, !ws.looseStartedIssues(team: team).isEmpty { askAutoAdd = team; return }
        ws.setCycleAutoAddStarted(team: team, on)
    }

    /// The answer to "what about started issues that have no cycle": "cycle" or "backlog".
    func answerAutoAdd(_ ws: Workspace, _ choice: String) {
        guard let team = askAutoAdd else { return }
        ws.setCycleAutoAddStarted(team: team, true, existing: choice)
        askAutoAdd = nil
    }

    func loadFeed(_ config: ServerConfig?, team: String, rotate: Bool = false) async {
        guard let config else { feedError[team] = "Not connected to a server."; return }
        do {
            feeds[team] = rotate ? try await CycleCalendarAPI.rotate(config, team: team) : try await CycleCalendarAPI.feed(config, team: team)
            feedError[team] = nil
        } catch {
            feedError[team] = (error as? Membership.Failure)?.message ?? "Couldn't load the calendar address."
        }
    }

    /// The three ways a cycle's menu offers to subscribe to the team's cycles (CYC-16).
    enum Subscribe: String, CaseIterable { case google, copy, download }

    /// What a "Subscribe to calendar" item acts on: the page Google Calendar opens with, the
    /// address copied, or the .ics file. Loads the person's address first when needed.
    func subscription(_ kind: Subscribe, _ config: ServerConfig?, team: String) async -> String? {
        if feeds[team] == nil { await loadFeed(config, team: team) }
        guard let f = feeds[team] else { return nil }
        switch kind {
        case .google: return f.google
        case .copy: return f.url
        case .download: return f.downloadURL
        }
    }
}

// MARK: Small pieces

@MainActor enum CycleText {
    /// "Dec 7 – Dec 13" in the team's zone (the end is exclusive, so the last day shows).
    static func range(_ c: Cycle, _ ws: Workspace) -> String {
        let f = DateFormatter()
        f.setLocalizedDateFormatFromTemplate("MMM d")
        f.timeZone = ws.cycleCalendar(team: c.teamId).timeZone
        return "\(f.string(from: c.startsAt)) – \(f.string(from: c.endsAt.addingTimeInterval(-1)))"
    }

    static func day(_ d: Date, _ tz: TimeZone) -> String {
        let f = DateFormatter()
        f.setLocalizedDateFormatFromTemplate("EEE MMM d")
        f.timeZone = tz
        return f.string(from: d)
    }

    static func percent(_ v: Double) -> String { "\(Int((v * 100).rounded()))%" }

    static func short(_ v: Double, _ unit: CycleProgress.Unit) -> String {
        let n = v.rounded() == v ? String(Int(v)) : String(format: "%.1f", v)
        return unit == .points ? "\(n) \(v == 1 ? "pt" : "pts")" : n
    }

    static func basis(_ b: CycleCapacity.Basis) -> String {
        switch b {
        case .velocity(let n): "Average finished in the last \(n == 1 ? "cycle" : "\(n) cycles")"
        case .teamSize(let n): "No finished cycles yet: \(n) member\(n == 1 ? "" : "s"), one per person per week"
        }
    }
}

enum CycleColor {
    static let scope = Color.cText3
    static let started = Color(hexString: "#F0BF00")
    static let completed = Color.cAccent
    static let over = Color(hexString: "#FC7840")
}

/// A 270° dial: planned work against capacity. Orange once the plan is over capacity.
struct CapacityDial: View {
    let capacity: CycleCapacity
    var size: CGFloat = 16
    var line: CGFloat = 2

    var body: some View {
        let load = capacity.load.isFinite ? capacity.load : 1
        let tint = capacity.fits ? CycleColor.completed : CycleColor.over
        ZStack {
            Circle().trim(from: 0, to: 0.75).stroke(Color.cBorderStrong, style: StrokeStyle(lineWidth: line, lineCap: .round))
            Circle().trim(from: 0, to: 0.75 * max(0.001, min(1, load)))
                .stroke(tint, style: StrokeStyle(lineWidth: line, lineCap: .round))
        }
        .rotationEffect(.degrees(135))
        .frame(width: size, height: size)
        .accessibilityLabel("Capacity \(CycleText.percent(min(load, 9.99)))")
    }
}

/// Between two cycles: a cooldown, an adjusted cooldown or a pause.
struct CycleGapRow: View {
    let gap: CycleGap

    var body: some View {
        HStack(spacing: 10) {
            Rectangle().fill(Color.clear).frame(width: 15, height: 1)
                .overlay(Rectangle().stroke(style: StrokeStyle(lineWidth: 1, dash: [2, 2])).foregroundStyle(Color.cText3.opacity(0.6)))
            Text(gap.title).font(.inter(12)).foregroundStyle(Color.cText3)
            if case .adjusted = gap { Text("rescheduled").font(.inter(12)).foregroundStyle(Color.cText3.opacity(0.7)) }
            Spacer()
        }
        .padding(.horizontal, Tokens.pageEdge).frame(height: 28)
        .background(Color.cGroupHeader.opacity(0.45))
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.leading, Tokens.pageEdge) }
        .help(help)
    }

    private var help: String {
        switch gap {
        case .cooldown: "The team's cooldown between cycles"
        case .adjusted: "A cooldown of another length than the team's setting, after a reschedule"
        case .paused: "No cycle runs here: the next cycle was moved later"
        }
    }
}

/// The context menu of a cycle row: rename, describe, reschedule, start now, end today, and
/// subscribing to the team's cycle calendar.
struct CycleActionsMenu: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openURL) private var openURL
    let cycle: Cycle

    var body: some View {
        let ws = app.workspace
        let now = Date()
        let ui = CycleUI.shared
        Button("Rename…") { ui.open(.rename(cycle.id), ws) }
        Button("Edit description…") { ui.open(.describe(cycle.id), ws) }
        // A sub-team's dates follow its parent's cycles (CYC-22): they move there.
        if let parent = CycleActions.scheduleParent(ws, cycle.teamId) {
            if cycle.completedAt == nil {
                Divider()
                Text("Dates follow \(parent.name)'s cycles")
            }
        } else if cycle.completedAt == nil {
            Button(cycle.isActive(at: now) ? "Change end date…" : "Reschedule…") { ui.open(.reschedule(cycle.id), ws) }
        }
        if CycleActions.canStartNow(ws, cycle, now: now) {
            Divider()
            Button("Start now") { CycleActions.startNow(ws, cycle.id) }
        }
        if cycle.isActive(at: now), CycleActions.scheduleParent(ws, cycle.teamId) == nil {
            Divider()
            Button("End today") { CycleActions.endToday(ws, cycle.id) }
        }
        Divider()
        Menu("Subscribe to calendar") {
            Button("Google Calendar") { subscribe(.google) }
            Button("Copy calendar address") { subscribe(.copy) }
            Button("Download .ics file") { subscribe(.download) }
        }
    }

    private func subscribe(_ kind: CycleUI.Subscribe) {
        let config = app.sync.config
        let team = cycle.teamId
        Task {
            guard let target = await CycleUI.shared.subscription(kind, config, team: team) else { return }
            if kind == .copy {
                #if os(macOS)
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(target, forType: .string)
                #else
                UIPasteboard.general.string = target
                #endif
            } else if let url = URL(string: target) {
                openURL(url)
            }
        }
    }
}

@MainActor enum CycleActions {
    /// Only the cycle right after the running one (or the first upcoming one) can start early.
    static func canStartNow(_ ws: Workspace, _ c: Cycle, now: Date = Date()) -> Bool {
        guard c.isUpcoming(at: now), ws.teams[c.teamId]?.cyclesEnabled == true, scheduleParent(ws, c.teamId) == nil else { return false }
        return ws.cycles(team: c.teamId).filter { $0.isUpcoming(at: now) }.min { $0.startsAt < $1.startsAt }?.id == c.id
    }

    /// The parent team whose cycle schedule a sub-team follows (CYC-22), when it runs cycles.
    static func scheduleParent(_ ws: Workspace, _ teamId: String) -> Team? {
        guard let p = ws.teams[teamId]?.parentTeamId.flatMap({ ws.teams[$0] }), p.cyclesEnabled else { return nil }
        return p
    }

    static func startNow(_ ws: Workspace, _ id: String) { ws.startCycleNow(id) }
    static func endToday(_ ws: Workspace, _ id: String) { ws.endCycleToday(id) }
}

// MARK: Cycles page

struct CycleControls: View {
    @Environment(\.openSettings) private var openSettings
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let team = ws.teams[teamId]
        if team?.cyclesEnabled == true {
            let parent = CycleActions.scheduleParent(ws, teamId)
            Menu {
                if parent == nil {
                    ForEach(Array(CycleLimits.durationWeeks), id: \.self) { w in
                        Button("\(w) week\(w == 1 ? "" : "s")") { ws.updateTeam(teamId, ["cycle_duration_weeks": .number(Double(w))]) }
                    }
                    Divider()
                }
                Button("Cycle settings…") {
                    app.settingsScrollTarget = "cycles"
                    if let openSettings { openSettings(.team(teamId)) } else { app.go(.settings(.team(teamId))) }
                }
                if parent == nil {
                    Button("Turn off cycles", role: .destructive) { ws.updateTeam(teamId, ["cycles_enabled": .bool(false)]) }
                }
            } label: { RoundFace(glyph: "settings") }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .help("Cycle settings")
        } else if !ws.cycles(team: teamId).isEmpty {
            BarButton(title: "Turn on cycles", glyph: "rotate-ccw") { ws.updateTeam(teamId, ["cycles_enabled": .bool(true)]) }
        }
    }
}

/// A team without cycles: how long one is, and one button that starts them.
struct CycleStart: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let team = ws.teams[teamId]
        let parent = team?.parentTeamId.flatMap { ws.teams[$0] }
        let may = team.map { TeamRules.mayEdit(ws, team: $0, area: .settings) } ?? false
        if let parent {
            PageEmpty(glyph: "rotate-ccw", title: "\(team?.name ?? "This team") follows \(parent.name)’s cycles",
                      detail: "They start here as soon as \(parent.name) has cycles.", art: .cycles, actionTitle: "Open \(parent.name)’s cycles") { app.go(.cycles(parent.id)) }
        } else if !may {
            PageEmpty(glyph: "rotate-ccw", title: "\(team?.name ?? "This team") has no cycles yet",
                      detail: "A cycle is a fixed stretch of work, such as two weeks. A team owner can start them.", art: .cycles)
        } else {
            let weeks = team?.cycleDurationWeeks ?? 2
            PageEmpty(glyph: "rotate-ccw", title: "Work in cycles",
                      detail: "A cycle is a fixed stretch of work. Pick a length: the first one starts on \(startDay(team)), new ones follow by themselves, and unfinished issues move along.",
                      art: .cycles,
                      secondaryTitle: team?.showsCycles == true ? "Hide cycles" : nil,
                      secondaryAction: { ws.updateTeam(teamId, ["cycles_enabled": .bool(false)]); app.go(.team(teamId)) },
                      footer: AnyView(SideTabs(kinds: [1, 2, 3, 4], title: { $0 == 1 ? "1 week" : "\($0) weeks" },
                                               picked: Binding(get: { weeks }, set: { ws.updateTeam(teamId, ["cycle_duration_weeks": .number(Double($0))]) }))),
                      actionTitle: "Start cycles") { ws.updateTeam(teamId, ["cycles_enabled": .bool(true)]) }
        }
    }

    private func startDay(_ team: Team?) -> String {
        let names = Calendar(identifier: .gregorian).weekdaySymbols
        let day = team?.cycleStartDay ?? 1
        return names.indices.contains(day) ? names[day] : names[1]
    }
}

struct CyclesPage: View {
    @Environment(AppModel.self) private var app
    @Environment(\.openDestination) private var openDestination
    let teamId: String
    /// Phone width: rows stack the dates and metric under the name.
    var compact = false

    var body: some View {
        let ws = app.workspace
        let team = ws.teams[teamId]
        let now = Date()
        let all = ws.cycles(team: teamId).sorted { $0.startsAt < $1.startsAt }
        let upcoming = all.filter { $0.isUpcoming(at: now) }
        #if !os(macOS)
        let current = all.filter { $0.isActive(at: now) }
        let past = all.filter { $0.isPast(at: now) && !$0.isActive(at: now) }.reversed()
        #endif
        let gaps = ws.cycleGaps(team: teamId)
        // The gap before each cycle (gaps are keyed by the earlier cycle).
        let before: [String: CycleGap] = Dictionary(uniqueKeysWithValues: zip(all, all.dropFirst()).compactMap { a, b in gaps[a.id].map { (b.id, $0) } })
        @Bindable var ui = CycleUI.shared
        VStack(spacing: 0) {
            #if !os(macOS)
            PageBar {
                Text(subtitle(team)).font(.inter(13)).foregroundStyle(Color.cText3)
            } trailing: { CycleControls(teamId: teamId) }
            #endif
            if team?.cyclesEnabled != true && all.isEmpty {
                CycleStart(teamId: teamId)
            } else {
                ScrollView {
                    #if os(macOS)
                    LazyVStack(spacing: 0) {
                        ForEach(all.reversed()) { c in
                            timeline(c, next: c.id == upcoming.first?.id, now: now)
                            if let gap = before[c.id] { CycleGapRow(gap: gap) }
                        }
                    }
                    .padding(.bottom, 24)
                    #else
                    // One flat list with ids unique per section: a cycle that moves from
                    // Upcoming to Current to Past must not reuse the row it had elsewhere.
                    LazyVStack(spacing: 0) {
                        ForEach(Self.items(current: current, upcoming: upcoming, past: Array(past), before: before)) { item in
                            switch item {
                            case .header(let title, let n): PageSectionHeader(title: title, count: n, band: true)
                            case .gap(_, let g): CycleGapRow(gap: g)
                            case .row(_, let c): row(c, now: now)
                            }
                        }
                    }
                    #endif
                }
            }
        }
        .sheet(item: $ui.sheet) { s in CycleEditSheet(sheet: s, compact: compact) }
    }

    #if os(macOS)
    private func timeline(_ c: Cycle, next: Bool, now: Date) -> some View {
        let ws = app.workspace
        let active = c.isActive(at: now)
        let upcoming = c.isUpcoming(at: now)
        let label = active ? "Current" : upcoming ? (next ? "Upcoming" : "Planned") : "Completed"
        let zone = ws.cycleCalendar(team: teamId).timeZone
        let progress = ws.finalProgress(c.id)
        return HStack(spacing: 0) {
            ZStack(alignment: .bottom) {
                Rectangle().fill(active ? Color.cAccent : Color.cBorder).frame(width: 1)
                Circle().fill(active ? Color.cAccent : upcoming ? Color.cPanel : Color.cText3)
                    .overlay(Circle().stroke(Color.cBorderStrong, lineWidth: 1)).frame(width: 8, height: 8).offset(y: 4)
                VStack(alignment: .trailing, spacing: 0) {
                    Text(c.startsAt, format: .dateTime.month(.abbreviated))
                    Text(c.startsAt, format: .dateTime.day())
                }
                    .environment(\.timeZone, zone).font(.inter(12)).foregroundStyle(Color.cText3)
                    .frame(width: 32).multilineTextAlignment(.trailing).offset(x: -33, y: 14)
            }
            .frame(width: 90, alignment: .trailing).padding(.trailing, 36)
            VStack(spacing: 0) {
                Button { open(c) } label: {
                    HStack(spacing: 14) {
                        ProgressRing(fraction: progress?.completedFraction ?? 0)
                        Text(c.displayName).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).layoutPriority(1)
                        if let detail = c.description { Text(detail).foregroundStyle(Color.cText3) }
                        Spacer(minLength: 4)
                        Text(label).padding(.horizontal, 6).frame(height: 20)
                            .background(Color.cGroupHeader, in: RoundedRectangle(cornerRadius: 4))
                        metric(c, now: now)
                        if let p = progress { Text("\(CycleText.short(p.scope, p.unit)) scope") }
                    }
                    .lineLimit(1).font(.inter(12.5)).foregroundStyle(Color.cText2)
                    .padding(.trailing, 32).frame(height: active ? 60 : 70).contentShape(Rectangle())
                }
                .buttonStyle(.plain).help(CycleText.range(c, ws))
                if active, let graph = ws.cycleGraph(c.id), let p = progress {
                    HStack(spacing: 24) {
                        CycleChart(graph: graph, now: now, timeZone: zone, height: 198)
                        VStack(spacing: 0) {
                            timelineValue("Scope", p.scope, p.unit, CycleColor.scope)
                            Divider()
                            timelineValue("Started", p.started, p.unit, CycleColor.started)
                            Divider()
                            timelineValue("Completed", p.completed, p.unit, CycleColor.completed)
                        }.frame(width: 204)
                    }.padding(.trailing, 32).padding(.bottom, 30)
                }
            }
            .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
        }
        .contextMenu { CycleActionsMenu(cycle: c) }
    }

    private func timelineValue(_ title: String, _ value: Double, _ unit: CycleProgress.Unit, _ color: Color) -> some View {
        HStack(spacing: 10) {
            Rectangle().fill(color).frame(width: 6, height: 6)
            Text(title)
            Spacer()
            Text(CycleText.short(value, unit)).monospacedDigit()
        }
        .font(.inter(12.5)).foregroundStyle(Color.cText2).frame(height: 44)
    }
    #endif

    enum Item: Identifiable {
        case header(String, Int), gap(String, CycleGap), row(String, Cycle)
        var id: String {
            switch self {
            case .header(let t, _): "h-\(t)"
            case .gap(let k, _): "g-\(k)"
            case .row(let k, _): "r-\(k)"
            }
        }
    }

    static func items(current: [Cycle], upcoming: [Cycle], past: [Cycle], before: [String: CycleGap]) -> [Item] {
        var out: [Item] = []
        if !current.isEmpty {
            out.append(.header("Current", current.count))
            out += current.map { .row("current-\($0.id)", $0) }
        }
        if !upcoming.isEmpty {
            out.append(.header("Upcoming", upcoming.count))
            for c in upcoming {
                if let g = before[c.id] { out.append(.gap("upcoming-\(c.id)", g)) }
                out.append(.row("upcoming-\(c.id)", c))
            }
        }
        if !past.isEmpty {
            out.append(.header("Past", past.count))
            for c in past {
                out.append(.row("past-\(c.id)", c))
                if let g = before[c.id], past.contains(where: { $0.startsAt < c.startsAt }) { out.append(.gap("past-\(c.id)", g)) }
            }
        }
        return out
    }

    private func subtitle(_ team: Team?) -> String {
        guard let team, team.cyclesEnabled else { return "No cycles" }
        let w = team.cycleDurationWeeks
        let cool = team.cycleCooldownWeeks
        let follows = CycleActions.scheduleParent(app.workspace, team.id).map { " · on \($0.name)'s schedule" } ?? ""
        return "\(w)-week cycles" + (cool > 0 ? " · \(cool)-week cooldown" : "") + follows
    }

    private func open(_ c: Cycle) {
        if let openDestination { openDestination(.cycle(c.id)) } else { app.go(.cycle(c.id)) }
    }

    @ViewBuilder private func row(_ c: Cycle, now: Date) -> some View {
        if compact { compactRow(c, now: now) } else { wideRow(c, now: now) }
    }

    private func compactRow(_ c: Cycle, now: Date) -> some View {
        let ws = app.workspace
        return PageRow(height: Tokens.rowHeight, action: { open(c) }) {
            Glyph(name: "rotate-ccw", size: 15).foregroundStyle(c.isActive(at: now) ? Color.cAccent : Color.cText3)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 8) {
                    Text(c.displayName).font(.inter(14.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    if c.isActive(at: now) {
                        Text("Current").font(.inter(11.5, .medium)).foregroundStyle(Color.cAccent)
                            .padding(.horizontal, 7).frame(height: 20).background(Color.cAccent.opacity(0.12), in: Capsule())
                    }
                }
                if let d = c.description, !d.isEmpty {
                    Text(d).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
                }
                HStack(spacing: 10) {
                    Text(CycleText.range(c, ws)).font(.inter(12.5)).foregroundStyle(Color.cText3).monospacedDigit()
                    metric(c, now: now)
                }
            }
            .padding(.vertical, 8)
            Spacer(minLength: 0)
        }
        .contextMenu { CycleActionsMenu(cycle: c) }
    }

    private func wideRow(_ c: Cycle, now: Date) -> some View {
        let ws = app.workspace
        return PageRow(height: Tokens.rowHeight, action: { open(c) }) {
            Glyph(name: "rotate-ccw", size: 15).foregroundStyle(c.isActive(at: now) ? Color.cAccent : Color.cText3)
            Text(c.displayName).font(.inter(13.5, .medium)).foregroundStyle(Color.cText)
            if c.isActive(at: now) {
                Text("Current").font(.inter(11.5, .medium)).foregroundStyle(Color.cAccent)
                    .padding(.horizontal, 7).frame(height: 20).background(Color.cAccent.opacity(0.12), in: Capsule())
            }
            if let d = c.description, !d.isEmpty {
                Text(d).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            Spacer()
            Text(CycleText.range(c, ws)).font(.inter(12.5)).foregroundStyle(Color.cText3).monospacedDigit()
            metric(c, now: now).frame(width: 150, alignment: .leading)
        }
        .contextMenu { CycleActionsMenu(cycle: c) }
    }

    @ViewBuilder private func metric(_ c: Cycle, now: Date) -> some View {
        let ws = app.workspace
        if c.isUpcoming(at: now), let cap = ws.cycleCapacity(c.id, now: now) {
            HStack(spacing: 6) {
                CapacityDial(capacity: cap)
                Text("\(CycleText.short(cap.planned, cap.unit)) of \(CycleText.short(cap.capacity, cap.unit))")
                    .font(.inter(12.5)).foregroundStyle(cap.fits ? Color.cText2 : CycleColor.over).monospacedDigit()
            }
            .help("Planned \(CycleProgress.amount(cap.planned, cap.unit)), capacity \(CycleProgress.amount(cap.capacity, cap.unit)). \(CycleText.basis(cap.basis))")
        } else if c.isActive(at: now), let p = ws.cycleProgress(c.id) {
            HStack(spacing: 6) {
                ProgressRing(fraction: p.completedFraction)
                Text(p.scope == 0 ? "No issues" : "\(CycleText.percent(p.completedFraction)) of \(CycleText.short(p.scope, p.unit))")
                    .font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit()
            }
        } else if let p = ws.finalProgress(c.id) {
            HStack(spacing: 6) {
                ProgressRing(fraction: p.score ?? 0, color: CycleColor.completed)
                Text(p.score.map { "Score \(CycleText.percent($0))" } ?? "No issues")
                    .font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit()
            }
            .help("Success score: completed work counts fully, started work a quarter")
        }
    }
}

// MARK: Cycle page

/// Above a cycle's issue list: its dates, progress and the details sidebar toggle.
struct CycleSummary: View {
    @Environment(AppModel.self) private var app
    let cycleId: String
    /// Phone width: dates on one line, the numbers on the next; details open as a sheet.
    var compact = false

    var body: some View {
        let ws = app.workspace
        if let c = ws.cycles[cycleId], let p = ws.cycleProgress(cycleId) {
            let progress = ws.finalProgress(cycleId) ?? p
            if let archived = c.archivedAt {
                HStack(spacing: 8) {
                    Glyph(name: "archive", size: 14)
                    Text("Archived \(DateText.relative(archived)). Restore this cycle to edit it.")
                        .font(.inter(12.5)).fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 4)
                    if TeamRules.manages(ws, team: c.teamId) {
                        Button("Restore") { ws.restoreCycle(cycleId) }.controlSize(.small)
                    }
                }
                .foregroundStyle(Color.cText2)
                .padding(.horizontal, compact ? 16 : Tokens.panelInset).padding(.vertical, 8)
                .background(Color.cSidebarSelected)
            }
            if compact {
                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 10) {
                        Text(CycleText.range(c, ws)).font(.inter(12.5)).foregroundStyle(Color.cText2)
                        if c.isActive() {
                            let left = max(0, Int(ceil(c.endsAt.timeIntervalSinceNow / 86_400)))
                            Text("\(left) day\(left == 1 ? "" : "s") left").font(.inter(12.5)).foregroundStyle(Color.cText3)
                        }
                        Spacer()
                        ProgressRing(fraction: progress.completedFraction, size: 16)
                    }
                    HStack(spacing: 12) {
                        stat("Scope", CycleText.short(progress.scope, progress.unit))
                        stat("Started", CycleText.short(progress.started, progress.unit))
                        stat("Completed", CycleText.short(progress.completed, progress.unit))
                        Spacer()
                    }
                }
                .padding(.horizontal, 16).padding(.vertical, 8)
            }
            // Desktop: the dates and figures are in the view bar (`CycleBarDetails`,
            // `CycleBarFigures`); only the archived notice above stays under it.
        }
    }

    private func stat(_ label: String, _ value: String) -> some View {
        HStack(spacing: 4) {
            Text(label).font(.inter(12.5)).foregroundStyle(Color.cText3)
            Text(value).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).monospacedDigit()
        }
    }
}

/// A cycle's dates and days left, at the start of its view bar (macOS/Chrome.swift `ViewBar`).
struct CycleBarDetails: View {
    @Environment(AppModel.self) private var app
    let cycleId: String

    var body: some View {
        let ws = app.workspace
        if let c = ws.cycles[cycleId] {
            HStack(spacing: 10) {
                Text(CycleText.range(c, ws)).font(.inter(12.5)).foregroundStyle(Color.cText2)
                if c.isActive() {
                    let left = max(0, Int(ceil(c.endsAt.timeIntervalSinceNow / 86_400)))
                    Text("\(left) day\(left == 1 ? "" : "s") left").font(.inter(12.5)).foregroundStyle(Color.cText3)
                }
            }
            .padding(.leading, 4).lineLimit(1)
        }
    }
}

/// A cycle's scope, started and completed figures, its progress and the details toggle (⌘I),
/// before the list controls in its view bar.
struct CycleBarFigures: View {
    @Environment(AppModel.self) private var app
    let cycleId: String

    var body: some View {
        let ws = app.workspace
        if let p = ws.cycleProgress(cycleId) {
            let progress = ws.finalProgress(cycleId) ?? p
            HStack(spacing: 12) {
                stat("Scope", CycleText.short(progress.scope, progress.unit))
                stat("Started", CycleText.short(progress.started, progress.unit))
                stat("Completed", CycleText.short(progress.completed, progress.unit))
                ProgressRing(fraction: progress.completedFraction, size: 16)
                Button { CycleUI.shared.sidebar.toggle() } label: {
                    Glyph(name: "panel-right", size: 14).foregroundStyle(CycleUI.shared.sidebar ? Color.cText : Color.cText3)
                        .frame(width: 24, height: 24).contentShape(Rectangle())
                }
                .buttonStyle(.plain).help("Cycle details (⌘I)")
            }
            .lineLimit(1).padding(.trailing, 6)
        }
    }

    private func stat(_ label: String, _ value: String) -> some View {
        HStack(spacing: 4) {
            Text(label).font(.inter(12.5)).foregroundStyle(Color.cText3)
            Text(value).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).monospacedDigit()
        }
    }
}

/// Beside a cycle's issues: the success score, scope/started/completed, the progress graph,
/// capacity for a cycle that has not started, and the description.
struct CycleSidebar: View {
    @Environment(AppModel.self) private var app
    let cycleId: String
    /// iOS: shown full width in a sheet instead of beside the list.
    var compact = false

    var body: some View {
        let ws = app.workspace
        let now = Date()
        if let c = ws.cycles[cycleId], let p = ws.finalProgress(cycleId) {
            let tz = ws.cycleCalendar(team: c.teamId).timeZone
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(c.displayName).font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                        Text("\(CycleText.range(c, ws)) · \(status(c, now: now))").font(.inter(12.5)).foregroundStyle(Color.cText3)
                        if let d = c.description, !d.isEmpty {
                            Text(d).font(.inter(13)).foregroundStyle(Color.cText2).padding(.top, 6)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                    if !c.isUpcoming(at: now) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(p.score.map(CycleText.percent) ?? "–").font(.inter(26, .semibold)).foregroundStyle(Color.cText).monospacedDigit()
                            Text("Success score").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                        }
                        .help("Completed work counts fully, started work a quarter, out of the whole scope")
                    }
                    VStack(spacing: 0) {
                        legend("Scope", CycleColor.scope, CycleProgress.amount(p.scope, p.unit), nil)
                        legend("Started", CycleColor.started, CycleProgress.amount(p.started, p.unit), p.scope > 0 ? p.started / p.scope : nil)
                        legend("Completed", CycleColor.completed, CycleProgress.amount(p.completed, p.unit), p.scope > 0 ? p.completedFraction : nil)
                    }
                    if let g = ws.cycleGraph(cycleId, now: now), !c.isUpcoming(at: now) {
                        CycleChart(graph: g, now: now, timeZone: tz)
                        Text(g.frozen ? (c.completedAt == nil ? "Frozen when the cycle was archived." : "Frozen when the cycle closed.") : "Recorded each day; today is live.")
                            .font(.inter(11.5)).foregroundStyle(Color.cText3)
                    }
                    if let cap = ws.cycleCapacity(cycleId, now: now) {
                        HStack(alignment: .center, spacing: 12) {
                            CapacityDial(capacity: cap, size: 34, line: 3.5)
                            VStack(alignment: .leading, spacing: 2) {
                                Text("\(CycleText.short(cap.planned, cap.unit)) planned of \(CycleText.short(cap.capacity, cap.unit))")
                                    .font(.inter(13, .medium)).foregroundStyle(cap.fits ? Color.cText : CycleColor.over).monospacedDigit()
                                Text(CycleText.basis(cap.basis)).font(.inter(11.5)).foregroundStyle(Color.cText3)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                    }
                    #if os(macOS)
                    CycleResources(cycleId: cycleId)  // the cycle's documents and links (TeamHomeViews.swift, CYC-23)
                    #endif
                }
                .padding(16)
            }
            .frame(width: compact ? nil : 300)
            .frame(maxWidth: compact ? .infinity : nil, maxHeight: .infinity, alignment: .top)
            .overlay(alignment: .leading) { if !compact { Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline) } }
        }
    }

    private func status(_ c: Cycle, now: Date) -> String {
        if c.archivedAt != nil { return "Archived" }
        if c.completedAt != nil || c.isPast(at: now) { return "Completed" }
        if c.isActive(at: now) {
            let left = max(0, Int(ceil(c.endsAt.timeIntervalSince(now) / 86_400)))
            return "\(left) day\(left == 1 ? "" : "s") left"
        }
        return "Upcoming"
    }

    private func legend(_ title: String, _ color: Color, _ amount: String, _ fraction: Double?) -> some View {
        HStack(spacing: 8) {
            RoundedRectangle(cornerRadius: 1.5).fill(color).frame(width: 8, height: 8)
            Text(title).font(.inter(12.5)).foregroundStyle(Color.cText2)
            Spacer()
            Text(amount).font(.inter(12.5, .medium)).foregroundStyle(Color.cText).monospacedDigit()
            Text(fraction.map(CycleText.percent) ?? "").font(.inter(12.5)).foregroundStyle(Color.cText3).monospacedDigit()
                .frame(width: 44, alignment: .trailing)
        }
        .frame(height: 26)
    }
}

/// The progress graph: scope, started and completed per recorded day, and a dashed line from
/// nothing done at the start to the whole scope at the end.
struct CycleChart: View {
    let graph: CycleGraph
    let now: Date
    let timeZone: TimeZone
    var height: CGFloat = 150

    private struct Mark: Identifiable {
        let id: String
        let series: String
        let date: Date
        let value: Double
    }

    var body: some View {
        let marks = Self.series(graph, now: now).flatMap { p in
            [Mark(id: "s\(p.date)", series: "Scope", date: p.date, value: p.scope),
             Mark(id: "t\(p.date)", series: "Started", date: p.date, value: p.started + p.completed),
             Mark(id: "c\(p.date)", series: "Completed", date: p.date, value: p.completed)]
        }
        let top = max(1, (graph.points.map(\.scope).max() ?? 1) * 1.1)
        Chart {
            LineMark(x: .value("Day", graph.start), y: .value("Ideal", 0), series: .value("Series", "Ideal"))
                .foregroundStyle(Color.cText3.opacity(0.6))
                .lineStyle(StrokeStyle(lineWidth: 1, dash: [3, 3]))
            LineMark(x: .value("Day", graph.end), y: .value("Ideal", graph.points.last?.scope ?? 0), series: .value("Series", "Ideal"))
                .foregroundStyle(Color.cText3.opacity(0.6))
                .lineStyle(StrokeStyle(lineWidth: 1, dash: [3, 3]))
            ForEach(marks.filter { $0.series == "Completed" }) { m in
                AreaMark(x: .value("Day", m.date), y: .value("Amount", m.value))
                    .foregroundStyle(CycleColor.completed.opacity(0.12))
            }
            ForEach(marks) { m in
                LineMark(x: .value("Day", m.date), y: .value("Amount", m.value), series: .value("Series", m.series))
                    .foregroundStyle(color(m.series))
                    .lineStyle(StrokeStyle(lineWidth: 1.6))
            }
            if !graph.frozen, now > graph.start, now < graph.end {
                RuleMark(x: .value("Today", now))
                    .foregroundStyle(Color.cText3.opacity(0.4))
                    .lineStyle(StrokeStyle(lineWidth: 1))
            }
        }
        .chartXScale(domain: graph.start...graph.end)
        .chartYScale(domain: 0...top)
        .chartLegend(.hidden)
        .chartXAxis {
            AxisMarks(values: [graph.start]) { _ in
                AxisValueLabel(anchor: .topLeading) {
                    Text(CycleText.day(graph.start, timeZone)).font(.inter(10.5)).foregroundStyle(Color.cText3)
                }
            }
            AxisMarks(values: [graph.end]) { _ in
                AxisValueLabel(anchor: .topTrailing) {
                    Text(CycleText.day(graph.end.addingTimeInterval(-1), timeZone)).font(.inter(10.5)).foregroundStyle(Color.cText3)
                }
            }
        }
        .chartYAxis {
            AxisMarks(position: .leading, values: .automatic(desiredCount: 3)) { _ in
                AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5)).foregroundStyle(Color.cSeparator)
                AxisValueLabel().font(.inter(10.5)).foregroundStyle(Color.cText3)
            }
        }
        .frame(height: height)
        .accessibilityLabel("Cycle progress graph")
    }

    /// Each recorded day is the state at the end of that day; the line starts from nothing at
    /// the cycle's start and, while the cycle runs, ends at the current moment.
    static func series(_ g: CycleGraph, now: Date) -> [CyclePoint] {
        guard let first = g.points.first else { return [] }
        var out = [CyclePoint(date: g.start, scope: first.scope, started: 0, completed: 0)]
        for (i, p) in g.points.enumerated() {
            let live = !g.frozen && i == g.points.count - 1
            let at = live ? min(now, g.end) : min(g.end, p.date.addingTimeInterval(86_400))
            out.append(CyclePoint(date: max(at, g.start.addingTimeInterval(60)), scope: p.scope, started: p.started, completed: p.completed))
        }
        return out
    }

    private func color(_ series: String) -> Color {
        switch series {
        case "Started": CycleColor.started
        case "Completed": CycleColor.completed
        default: CycleColor.scope
        }
    }
}

// MARK: Sheets

struct CycleEditSheet: View {
    @Environment(AppModel.self) private var app
    let sheet: CycleUI.Sheet
    var compact = false

    var body: some View {
        let ws = app.workspace
        @Bindable var ui = CycleUI.shared
        let c = ws.cycles[sheet.cycleId]
        VStack(alignment: .leading, spacing: 14) {
            Text(title(c)).font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            switch sheet {
            case .rename:
                TextField("Cycle \(c?.number ?? 1)", text: $ui.draftName)
                    .textFieldStyle(.roundedBorder).font(.inter(13))
                Text("Leave empty for \"Cycle \(c?.number ?? 1)\". A plain number renumbers this cycle and the ones after it.")
                    .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            case .describe:
                TextEditor(text: $ui.draftDescription)
                    .font(.inter(13)).frame(height: 110)
                    .scrollContentBackground(.hidden)
                    .padding(6)
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
                    .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            case .reschedule:
                if let c {
                    let cal = ws.cycleCalendar(team: c.teamId)
                    let started = !c.isUpcoming()
                    VStack(alignment: .leading, spacing: 10) {
                        DatePicker("First day", selection: $ui.draftStart, displayedComponents: .date)
                            .disabled(started)
                        DatePicker("Last day", selection: $ui.draftEnd, in: ui.draftStart..., displayedComponents: .date)
                    }
                    .font(.inter(13))
                    .environment(\.timeZone, cal.timeZone)
                    .environment(\.calendar, cal)
                    Text(started
                         ? "A running cycle keeps its start. Moving its end shifts the cycles after it."
                         : "Cycles start and end at midnight, \(ws.teams[c.teamId]?.timezone ?? cal.timeZone.identifier). Moving the end shifts the cycles after it; a later start leaves a gap.")
                        .font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                }
            }
            HStack {
                Spacer()
                Button("Cancel") { ui.sheet = nil }.keyboardShortcut(.cancelAction)
                Button("Save") { ui.save(ws) }.keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(width: compact ? nil : 400)
        .frame(maxWidth: compact ? .infinity : nil, alignment: .topLeading)
        #if os(iOS)
        .presentationDetents([.medium, .large])
        #endif
    }

    private func title(_ c: Cycle?) -> String {
        let name = c?.displayName ?? "cycle"
        switch sheet {
        case .rename: return "Rename \(name)"
        case .describe: return "Describe \(name)"
        case .reschedule: return c.map { !$0.isUpcoming() } == true ? "Change the end of \(name)" : "Reschedule \(name)"
        }
    }
}

// MARK: Settings

/// Settings › team › Cycles: timing, the first start date, auto-add rules, late credit and
/// the calendar feed.
struct CycleSettingsSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        if let team = ws.teams[teamId] {
            // A sub-team's schedule is its parent's (CYC-22); its automations and calendar stay its own.
            timing(team, ws).disabled(team.parentTeamId != nil)
            if team.cyclesEnabled {
                automation(team, ws)
                calendar(team)
            }
        }
    }

    @ViewBuilder private func timing(_ team: Team, _ ws: Workspace) -> some View {
        let parent = team.parentTeamId.flatMap { ws.teams[$0] }
        let follows = parent.map { " This team follows \($0.name)'s cycle schedule: change it there." } ?? ""
        SettingsSection(title: "Cycles", detail: "Repeating time-boxes that start and end at midnight in the team's time zone (\(team.timezone)). Unfinished issues move to the next cycle when one ends." + follows) {
            SettingsRow(label: "Enable cycles", last: !team.cyclesEnabled) {
                Toggle("Enable cycles", isOn: Binding(get: { team.cyclesEnabled }, set: { ws.updateTeam(teamId, ["cycles_enabled": .bool($0)]) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            if team.cyclesEnabled {
                SettingsRow(label: "Duration") {
                    picker(team.cycleDurationWeeks, CycleLimits.durationWeeks, "cycle_duration_weeks", ws) { "\($0) week\($0 == 1 ? "" : "s")" }
                }
                SettingsRow(label: "Starts on") {
                    Picker("", selection: Binding(get: { team.cycleStartDay }, set: { ws.updateTeam(teamId, ["cycle_start_day": .number(Double($0))]) })) {
                        ForEach(0..<7, id: \.self) { Text(Calendar(identifier: .gregorian).weekdaySymbols[$0]).tag($0) }
                    }.labelsHidden().frame(width: 150)
                }
                SettingsRow(label: "First cycle starts", detail: "No cycle starts before this day. Empty: the next start day.") {
                    FirstStartControl(team: team)
                }
                SettingsRow(label: "Cooldown between cycles") {
                    picker(team.cycleCooldownWeeks, CycleLimits.cooldownWeeks, "cycle_cooldown_weeks", ws) { $0 == 0 ? "None" : "\($0) week\($0 == 1 ? "" : "s")" }
                }
                SettingsRow(label: "Upcoming cycles to create", last: true) {
                    picker(team.upcomingCycleCount, CycleLimits.upcoming, "upcoming_cycle_count", ws) { "\($0)" }
                }
            }
        }
        .id("cycles")
    }

    private func picker(_ value: Int, _ range: ClosedRange<Int>, _ field: String, _ ws: Workspace, _ label: @escaping (Int) -> String) -> some View {
        Picker("", selection: Binding(get: { value }, set: { ws.updateTeam(teamId, [field: .number(Double($0))]) })) {
            ForEach(Array(range), id: \.self) { Text(label($0)).tag($0) }
        }
        .labelsHidden().frame(width: 150)
    }

    @ViewBuilder private func automation(_ team: Team, _ ws: Workspace) -> some View {
        @Bindable var ui = CycleUI.shared
        let loose = ws.looseStartedIssues(team: teamId).count
        SettingsSection(title: "Cycle automation", detail: "Issues that have no cycle can join one on their own as work happens.") {
            SettingsRow(label: "Add started issues", detail: "A started issue joins the current cycle, or the next one between cycles.") {
                Toggle("Add started issues", isOn: Binding(get: { team.cycleAutoAddStarted }, set: { ui.setAutoAddStarted(ws, team: teamId, $0) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            SettingsRow(label: "Add completed issues", detail: "A completed issue joins the current cycle, or the one that just ended.") {
                Toggle("Add completed issues", isOn: Binding(get: { team.cycleAutoAddCompleted }, set: { ws.updateTeam(teamId, ["cycle_auto_add_completed": .bool($0)]) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            SettingsRow(label: "Credit late work to the ended cycle", detail: "Work finished during a cooldown counts for the cycle that just ended.", last: true) {
                Toggle("Credit late work to the ended cycle", isOn: Binding(get: { team.cycleLateCredit }, set: { ws.updateTeam(teamId, ["cycle_late_credit": .bool($0)]) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
        }
        .confirmationDialog("\(loose) started issue\(loose == 1 ? " has" : "s have") no cycle",
                            isPresented: Binding(get: { ui.askAutoAdd == teamId }, set: { if !$0, ui.askAutoAdd == teamId { ui.askAutoAdd = nil } }),
                            titleVisibility: .visible) {
            Button("Add them to the current cycle") { ui.answerAutoAdd(ws, "cycle") }
            Button("Move them to the backlog") { ui.answerAutoAdd(ws, "backlog") }
            Button("Cancel", role: .cancel) { ui.askAutoAdd = nil }
        } message: {
            Text("From now on started issues join a cycle. Choose what happens to the ones already started.")
        }
    }

    @ViewBuilder private func calendar(_ team: Team) -> some View {
        @Bindable var ui = CycleUI.shared
        let feed = ui.feeds[teamId]
        SettingsSection(title: "Cycle calendar", detail: "Subscribe to the team's cycles in a calendar app. The address is yours alone and private: anyone with it can read cycle names and dates. It stops working if you leave the team; other people's addresses are not affected.") {
            SettingsRow(label: "Address", detail: ui.feedError[teamId]) {
                if let feed {
                    Text(feed.url).font(.system(size: 11.5, design: .monospaced)).foregroundStyle(Color.cText2)
                        .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                        .padding(.horizontal, 9).frame(width: 300, height: 28, alignment: .leading)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                } else if ui.feedError[teamId] == nil {
                    ProgressView().controlSize(.small)
                }
            }
            SettingsRow(label: "Subscribe", last: true) {
                HStack(spacing: 8) {
                    if let feed, let webcal = URL(string: feed.webcal), let google = URL(string: feed.google) {
                        Link(destination: webcal) { linkFace("Calendar app", glyph: "calendar") }
                        Link(destination: google) { linkFace("Google Calendar", glyph: "link") }
                    }
                    if let feed, let file = URL(string: feed.downloadURL) {
                        Link(destination: file) { linkFace("Download .ics", glyph: "download") }
                            .help("Save the cycles as a one-off .ics file")
                    }
                    Button { ui.confirmRotate = teamId } label: { linkFace("New address", glyph: "rotate-ccw") }
                        .buttonStyle(.plain).help("Replace your address: calendars using the old one stop updating")
                }
            }
        }
        .id("cycle-calendar")
        .confirmationDialog("Replace your calendar address?",
                            isPresented: Binding(get: { ui.confirmRotate == teamId }, set: { if !$0, ui.confirmRotate == teamId { ui.confirmRotate = nil } }),
                            titleVisibility: .visible) {
            Button("Replace address", role: .destructive) {
                ui.confirmRotate = nil
                Task { await ui.loadFeed(app.sync.config, team: teamId, rotate: true) }
            }
            Button("Cancel", role: .cancel) { ui.confirmRotate = nil }
        } message: {
            Text("Calendars subscribed to your current address stop updating. Other people's addresses keep working.")
        }
        .task(id: teamId) { if ui.feeds[teamId] == nil { await ui.loadFeed(app.sync.config, team: teamId) } }
    }

    private func linkFace(_ title: String, glyph: String) -> some View {
        HStack(spacing: 5) {
            Glyph(name: glyph, size: 13)
            Text(title).font(.inter(12.5, .medium))
        }
        .foregroundStyle(Color.cText2)
        .padding(.horizontal, 9).frame(height: 26)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }
}

/// The first start date: a day chip with a calendar, or "Next start day".
private struct FirstStartControl: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        let cal = ws.cycleCalendar(team: team.id)
        let current = team.cycleFirstStart.flatMap { Self.parse($0, cal) }
        let ui = CycleUI.shared
        let open = Binding(get: { ui.firstStartOpen == team.id }, set: { ui.firstStartOpen = $0 ? team.id : nil })
        Button { open.wrappedValue.toggle() } label: {
            HStack(spacing: 6) {
                Glyph(name: "calendar", size: 13)
                Text(current.map { CycleText.day($0, cal.timeZone) } ?? "Next start day").font(.inter(12.5, .medium))
            }
            .foregroundStyle(current == nil ? Color.cText3 : Color.cText2)
            .padding(.horizontal, 9).frame(width: 150, height: 26, alignment: .leading)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .panelPopover(isPresented: open) {
            VStack(alignment: .leading, spacing: 8) {
                DatePicker("", selection: Binding(
                    get: { current ?? Date() },
                    set: { ws.updateTeam(team.id, ["cycle_first_start": .string(ws.cycleDay($0, team: team.id))]) }
                ), displayedComponents: .date)
                .datePickerStyle(.graphical).labelsHidden()
                .environment(\.timeZone, cal.timeZone).environment(\.calendar, cal)
                if current != nil {
                    Button("Clear first start date") { ws.updateTeam(team.id, ["cycle_first_start": .null]); open.wrappedValue = false }.font(.inter(12.5))
                }
            }
            .padding(12)
        }
    }

    static func parse(_ day: String, _ cal: Calendar) -> Date? {
        let p = day.split(separator: "-").compactMap { Int($0) }
        guard p.count == 3 else { return nil }
        return cal.date(from: DateComponents(year: p[0], month: p[1], day: p[2]))
    }
}
