import Charts
import SwiftUI
import TangentKit

// How much agents did over time, above what they did (AgentActivityViews.swift). The server counts
// by the same rule as the list; periods, buckets and wording: TangentKit/AgentActivityGraph.swift.

@MainActor @Observable
final class AgentActivityGraphUI {
    enum Trouble: Equatable { case oldServer, failed }

    /// What a graph shows: whose account, which agent, what the filter takes, which period.
    private struct Asked: Hashable { var account: String; var agent: String?; var filter: AgentFilter; var period: AgentActivityPeriod }

    static let shared = AgentActivityGraphUI()

    private(set) var graph: AgentActivityGraph?
    private(set) var trouble: Trouble?
    /// The one chosen here, unless the page's filter has one: then the graph shows what the list does.
    var period: AgentActivityPeriod { filter.period ?? own }
    private var own = AgentActivityPeriod.standard
    private var filter = AgentFilter()
    /// The bucket under the pointer or the finger.
    var picked: Int?
    /// The line whose name the pointer is on (`Line.who`).
    var lit: String?
    /// Where the choice of a period of one's own is open (`place`). On iPhone the page with
    /// everyone's graph stays below an agent's.
    var choosing: String?
    private var shown: Asked?
    /// Whose period this is.
    @ObservationIgnored private var viewer: String?
    @ObservationIgnored private var read: (at: Date, revision: Int)?

    /// The graph is there, but still the one of the period chosen before.
    var isBehind: Bool { graph != nil && (shown?.period != period || shown?.filter != filter) }
    /// The period of the graph shown ends now.
    var isUpToNow: Bool { if case .custom(_, .some) = shown?.period ?? period { false } else { true } }

    static func place(_ agent: String?) -> String { agent ?? "everyone" }

    /// The time the graph's numbers are for: less than the period when there was too much to count.
    func phrase(_ graph: AgentActivityGraph?) -> String {
        guard !isBehind, let graph, let since = graph.countedFrom else { return period.phrase() }
        return AgentActivityPeriod.custom(from: since, to: isUpToNow ? nil : graph.to).phrase()
    }

    /// The graph, when it is this agent's (or everyone's).
    func graph(of agent: String?) -> AgentActivityGraph? { shown?.agent == agent ? graph : nil }

    func choose(_ new: AgentActivityPeriod) {
        guard new != period else { return }
        (own, picked) = (new, nil)
        if let viewer, !AppModel.automated { UserDefaults.standard.set(new.stored, forKey: Self.key(viewer)) }
    }

    /// The period this person chose last on this device.
    func recall(_ app: AppModel) {
        let me = Self.account(app)
        guard me != viewer else { return }
        viewer = me
        (graph, shown, trouble, picked) = (nil, nil, nil, nil)
        own = (AppModel.automated ? nil : AgentActivityPeriod(stored: UserDefaults.standard.string(forKey: Self.key(me)))) ?? .standard
        // One that began long ago and goes on until now has become too long.
        if case .custom(let from, let to) = own, AgentActivityPeriod.trouble(from: from, to: to) != nil { own = .standard }
    }

    func load(_ app: AppModel, agent: String?, filter: AgentFilter) async {
        recall(app)
        self.filter = filter
        let asked = Asked(account: Self.account(app), agent: agent, filter: filter, period: period)
        // Another agent's lines say nothing here; another period's may stay until the new ones come.
        if let shown, shown.agent != agent || shown.account != asked.account { (graph, self.shown, trouble, picked) = (nil, nil, nil, nil) }
        let revision = app.workspace.revision
        do {
            let new = try await app.sync.agentActivityGraph(asked.period, agent: agent, filter: filter)
            guard !Task.isCancelled, asked.period == period, asked.filter == self.filter, asked.account == Self.account(app) else { return }
            if shown != asked || new.starts.first != graph?.starts.first || new.starts.count != graph?.starts.count { picked = nil }
            (graph, shown, trouble) = (new, asked, nil)
        } catch is CancellationError {
            return
        } catch let e as URLError where e.code == .cancelled {
            return
        } catch {
            guard !Task.isCancelled, asked.period == period, asked.account == Self.account(app) else { return }
            trouble = error is AgentActivityUnsupported ? .oldServer : .failed
        }
        read = (Date(), revision)
    }

    /// Whether it is time to count again (`AgentActivityPeriod.isDue`).
    func isDue(_ app: AppModel, agent: String?) -> Bool {
        guard let read, shown == nil || shown?.agent == agent else { return true }
        let waited = Date().timeIntervalSince(read.at)
        if trouble != nil { return waited >= 30 }
        return period.isDue(waited: waited, changed: app.workspace.revision != read.revision)
    }

    private static func account(_ app: AppModel) -> String { "\(app.accounts.activeId ?? "")|\(app.workspace.meId ?? "")" }
    private static func key(_ account: String) -> String { "tangent.agentActivity.period.\(account)" }
}

/// The graph with its period, for all agents or one (`AgentActivityEntry.who`).
struct AgentActivityGraphSection: View {
    @Environment(AppModel.self) private var app
    @Environment(\.scenePhase) private var phase
    let agent: String?
    let filter: AgentFilter
    /// When the agents, or this one, last did something: said when the period has nothing.
    var latest: Date?

    private struct Watching: Hashable { var agent: String?; var filter: AgentFilter; var period: AgentActivityPeriod; var account: String?; var on: Bool }

    var body: some View {
        let ui = AgentActivityGraphUI.shared
        let graph = ui.graph(of: agent)
        let place = AgentActivityGraphUI.place(agent)
        VStack(alignment: .leading, spacing: 0) {
            if ui.trouble == .oldServer {
                note("This server can't show the graph yet. It needs an update first.")
            } else {
                ViewThatFits(in: .horizontal) {
                    HStack(alignment: .center, spacing: 16) {
                        headline(ui, graph).fixedSize()
                        Spacer(minLength: 0)
                        if filter.period == nil { AgentActivityPeriodSwitch(place: place) }
                    }
                    VStack(alignment: .leading, spacing: 10) {
                        headline(ui, graph).fixedSize(horizontal: false, vertical: true)
                        if filter.period == nil { AgentActivityPeriodSwitch(place: place) }
                    }
                }
                // Once, and not on the button: of the layouts above only one is on screen.
                .panelPopover(isPresented: Binding(get: { ui.choosing == place }, set: { if !$0, ui.choosing == place { ui.choosing = nil } }),
                         at: .bottomTrailing) { AgentActivityPeriodForm(period: ui.period) }
                plot(ui, graph).padding(.top, 14)
                if let graph, agent == nil, !graph.agents.isEmpty {
                    AgentActivityLegend(graph: graph).padding(.top, 12).opacity(ui.isBehind ? 0.4 : 1)
                }
                if let since = graph?.countedFrom {
                    note("There is too much in this period to count at once. The graph starts at \(since.formatted(date: .abbreviated, time: .shortened)).")
                }
                if ui.trouble == .failed, graph != nil { note("Couldn't update the graph. Trying again shortly.") }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .task(id: Watching(agent: agent, filter: filter, period: ui.period, account: app.accounts.activeId, on: phase != .background)) {
            guard phase != .background else { return }
            await ui.load(app, agent: agent, filter: filter)
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(1))
                guard !Task.isCancelled else { return }
                if ui.isDue(app, agent: agent) { await ui.load(app, agent: agent, filter: filter) }
            }
        }
    }

    /// "142 actions in the last 3 hours"
    private func headline(_ ui: AgentActivityGraphUI, _ graph: AgentActivityGraph?) -> some View {
        let known = ui.isBehind ? nil : graph
        let count = known.map { AgentActivityGraph.actions($0.total) } ?? "Actions"
        return (Text(count).font(.inter(14, .semibold)).foregroundStyle(Color.cText)
            + Text(" " + ui.phrase(graph)).font(.inter(14)).foregroundStyle(Color.cText2))
            .monospacedDigit()
            .accessibilityAddTraits(.isHeader)
    }

    @ViewBuilder private func plot(_ ui: AgentActivityGraphUI, _ graph: AgentActivityGraph?) -> some View {
        if let graph {
            AgentActivityChart(graph: graph, agent: agent, upToNow: ui.isUpToNow)
                .opacity(ui.isBehind ? 0.4 : 1)
                .overlay { if graph.total == 0, !ui.isBehind { nothing } }
        } else if ui.trouble == .failed {
            VStack(alignment: .leading, spacing: 10) {
                Text("Couldn't load the graph. Check your connection, then try again.").font(.inter(13)).foregroundStyle(Color.cText2)
                    .fixedSize(horizontal: false, vertical: true)
                BarButton(title: "Try again") { Task { await ui.load(app, agent: agent, filter: filter) } }
            }
            .frame(maxWidth: .infinity, minHeight: AgentActivityChart.height, alignment: .leading)
        } else {
            ProgressView().controlSize(.small).frame(maxWidth: .infinity).frame(height: AgentActivityChart.height)
        }
    }

    private var nothing: some View {
        VStack(spacing: 4) {
            Text(agent == nil ? "No agent did anything in this time" : "It did nothing in this time").font(.inter(13, .medium)).foregroundStyle(Color.cText)
            if let latest { Text("Last active \(latest.formatted(date: .abbreviated, time: .shortened))").font(.inter(12.5)).foregroundStyle(Color.cText2) }
        }
        .multilineTextAlignment(.center)
        .padding(.horizontal, 12).padding(.vertical, 8)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 8))
        .allowsHitTesting(false)
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true).padding(.top, 10)
    }
}

// MARK: - Period

/// The presets side by side, and a period of one's own.
private struct AgentActivityPeriodSwitch: View {
    let place: String

    var body: some View {
        let ui = AgentActivityGraphUI.shared
        FlowLayoutIfNeeded {
            ForEach(AgentActivityPeriod.presets, id: \.self) { p in
                segment(p.stored, on: ui.period == p, says: "Show what was done " + p.phrase()) { ui.choose(p) }
            }
            segment("Custom", on: ui.period.isCustom, says: "Choose a start and an end") { ui.choosing = place }
        }
        .padding(2)
        .background(Color.cGroupHeader, in: RoundedRectangle(cornerRadius: 7))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Period")
    }

    private func segment(_ title: String, on: Bool, says: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title).font(.inter(12.5, .medium)).foregroundStyle(on ? Color.cText : Color.cText2).monospacedDigit().lineLimit(1).fixedSize()
                .padding(.horizontal, Self.inset).padding(.vertical, Self.rise)
                .background(on ? Color.cPanelRaised : .clear, in: RoundedRectangle(cornerRadius: 5))
                .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(on ? Color.cBorder : .clear, lineWidth: 1))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(says)
        .accessibilityLabel(says)
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    // Room for a finger on iPhone.
    #if os(macOS)
    private static let inset: CGFloat = 9
    private static let rise: CGFloat = 4
    #else
    private static let inset: CGFloat = 10
    private static let rise: CGFloat = 8
    #endif
}

/// One row, or more when large text leaves no room for it.
private struct FlowLayoutIfNeeded<Content: View>: View {
    @ViewBuilder let content: Content

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 2) { content }
            FlowLayout(spacing: 2) { content }
        }
    }
}

/// A start, and an end or up to now.
private struct AgentActivityPeriodForm: View {
    @State private var from: Date
    @State private var to: Date
    @State private var untilNow: Bool

    init(period: AgentActivityPeriod) {
        let now = Date()
        if case .custom(let from, let to) = period {
            _from = State(initialValue: from)
            _to = State(initialValue: to ?? now)
            _untilNow = State(initialValue: to == nil)
        } else {
            _from = State(initialValue: Calendar.current.startOfDay(for: now))
            _to = State(initialValue: now)
            _untilNow = State(initialValue: true)
        }
    }

    var body: some View {
        let ui = AgentActivityGraphUI.shared
        let trouble = AgentActivityPeriod.trouble(from: from, to: untilNow ? nil : to)
        VStack(alignment: .leading, spacing: 14) {
            Text("Show activity").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            DatePicker(selection: $from, in: ...Date(), displayedComponents: [.date, .hourAndMinute]) { label("From") }
            Toggle(isOn: $untilNow) { label("Until now") }
            if !untilNow {
                DatePicker(selection: $to, in: ...Date(), displayedComponents: [.date, .hourAndMinute]) { label("To") }
            }
            if let trouble { Text(trouble).font(.inter(12.5)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true) }
            HStack(spacing: 8) {
                Spacer(minLength: 0)
                BarButton(title: "Cancel") { ui.choosing = nil }.keyboardShortcut(.cancelAction)
                BarButton(title: "Show", prominent: true) {
                    ui.choose(.custom(from: from, to: untilNow ? nil : to))
                    ui.choosing = nil
                }
                .keyboardShortcut(.defaultAction)
                .disabled(trouble != nil)
            }
        }
        .padding(18).frame(width: 320)
        .presentationCompactAdaptation(.popover)
    }

    private func label(_ text: String) -> some View { Text(text).font(.inter(13)).foregroundStyle(Color.cText) }
}

// MARK: - Chart

/// How an agent's line looks here and beside its name.
private struct AgentLineLook {
    var color: Color
    var dash: [CGFloat]

    var stroke: StrokeStyle { StrokeStyle(lineWidth: 1.8, lineCap: dash.isEmpty ? .round : .butt, lineJoin: .round, dash: dash) }

    static var others: AgentLineLook { AgentLineLook(color: .cText3, dash: [1.5, 3]) }
    /// Agents choose their own colours: lines that look alike differ in their dashes.
    private static let dashes: [[CGFloat]] = [[], [6, 3], [10, 3, 2, 3], [14, 4], [4, 5]]

    @MainActor static func all(_ graph: AgentActivityGraph, _ ws: Workspace) -> [String: AgentLineLook] {
        let theme = AccountRuntime.theme
        let own = graph.agents.map { ws.author($0.actorId, agent: $0.agentId)?.color ?? "#6B6F76" }
        let light = own.map { AgentLineColor.shown($0, on: theme.light[.panel]) }
        let dark = own.map { AgentLineColor.shown($0, on: theme.dark[.panel]) }
        let dash = AgentLineColor.dashes(light: light, dark: dark)
        var out: [String: AgentLineLook] = [:]
        for (i, line) in graph.agents.enumerated() {
            out[line.who] = AgentLineLook(color: Color(PlatformColor.dynamic(light[i], dark[i])), dash: dashes[min(dash[i], dashes.count - 1)])
        }
        return out
    }
}

private struct AgentActivityChart: View {
    @Environment(AppModel.self) private var app
    let graph: AgentActivityGraph
    let agent: String?
    let upToNow: Bool
    @State private var width: CGFloat = 0

    static let height: CGFloat = 168
    private static let others = "others"

    /// A piece of one line: its whole buckets, or the step to one that isn't over.
    private struct Stroke: Identifiable {
        let id: String
        let who: String
        let look: AgentLineLook
        let points: [Point]
        let faded: Bool
    }

    private struct Point: Identifiable {
        let id: Int
        let at: Date
        let count: Int
    }

    var body: some View {
        let ui = AgentActivityGraphUI.shared
        let looks = AgentLineLook.all(graph, app.workspace)
        let strokes = self.strokes(looks)
        let ticks = AgentActivityGraph.ticks(graph.highest)
        let marks = graph.marks(most: max(3, min(7, Int(width / 78))))
        let picked = ui.picked.flatMap { graph.counted.contains($0) ? $0 : nil }
        Chart {
            if agent != nil { ForEach(strokes) { area($0) } }
            ForEach(strokes) { line($0) }
            if let picked { pointer(picked, looks) }
        }
        .chartXScale(domain: graph.from...max(graph.to, graph.from.addingTimeInterval(1)))
        .chartYScale(domain: 0...Double(ticks.last ?? 1))
        .chartLegend(.hidden)
        .chartXAxis {
            AxisMarks(values: marks.map(\.at)) { v in
                AxisValueLabel(anchor: .top) {
                    if let at = v.as(Date.self), let mark = marks.first(where: { $0.at == at }) {
                        Text(Self.text(mark)).font(.inter(10.5)).foregroundStyle(Color.cText3).monospacedDigit()
                    }
                }
            }
        }
        .chartYAxis {
            AxisMarks(position: .leading, values: ticks) { _ in
                AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5)).foregroundStyle(Color.cSeparator)
                AxisValueLabel().font(.inter(10.5)).foregroundStyle(Color.cText3)
            }
        }
        .modifier(AgentActivityPointing(graph: graph))
        .frame(height: Self.height)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Graph of \(agent == nil ? "agent activity" : "its activity") \(ui.phrase(graph))")
        .accessibilityValue(ui.picked == nil ? graph.summary(name) : graph.spoken(picked ?? graph.counted.upperBound, upToNow: upToNow, name))
        .accessibilityHint("Adjust to go through it step by step.")
        .accessibilityAdjustableAction { direction in
            let at = picked ?? graph.counted.upperBound + 1
            let next = direction == .increment ? at + 1 : at - 1
            ui.picked = min(max(next, graph.counted.lowerBound), graph.counted.upperBound)
        }
    }

    private static func text(_ mark: AgentActivityGraph.Mark) -> String {
        mark.isDay ? DateText.short(mark.says) : mark.says.formatted(.dateTime.hour().minute())
    }

    private func name(_ line: AgentActivityGraph.Line) -> String { app.workspace.author(line.actorId, agent: line.agentId)?.name ?? "An agent" }

    // MARK: Lines

    private func strokes(_ looks: [String: AgentLineLook]) -> [Stroke] {
        // The most active agent is drawn last, over the others.
        var out: [Stroke] = []
        if let o = graph.others { out += pieces(Self.others, o.counts, .others) }
        for l in graph.agents.reversed() { out += pieces(l.who, l.counts, looks[l.who] ?? .others) }
        return out
    }

    private func pieces(_ who: String, _ counts: [Int?], _ look: AgentLineLook) -> [Stroke] {
        func points(_ range: ClosedRange<Int>) -> [Point] { range.compactMap { i in counts[i].map { Point(id: i, at: graph.middle(i), count: $0) } } }
        let all = graph.counted
        guard let whole = graph.whole else { return [Stroke(id: who, who: who, look: look, points: points(all), faded: true)] }
        var out = [Stroke(id: who, who: who, look: look, points: points(whole), faded: false)]
        if all.lowerBound < whole.lowerBound { out.append(Stroke(id: who + " first", who: who, look: look, points: points(all.lowerBound...whole.lowerBound), faded: true)) }
        if all.upperBound > whole.upperBound { out.append(Stroke(id: who + " last", who: who, look: look, points: points(whole.upperBound...all.upperBound), faded: true)) }
        return out
    }

    private func opacity(_ s: Stroke) -> Double {
        let lit = AgentActivityGraphUI.shared.lit
        return (s.faded ? 0.45 : 1) * (lit == nil || lit == s.who ? 1 : 0.18)
    }

    @ChartContentBuilder private func line(_ s: Stroke) -> some ChartContent {
        ForEach(s.points) { p in
            LineMark(x: .value("Time", p.at), y: .value("Actions", Double(p.count)), series: .value("Line", s.id))
                .foregroundStyle(s.look.color.opacity(opacity(s)))
                .lineStyle(s.look.stroke)
        }
        // One bucket alone makes no line.
        if s.points.count == 1, let p = s.points.first {
            PointMark(x: .value("Time", p.at), y: .value("Actions", Double(p.count)))
                .foregroundStyle(s.look.color.opacity(opacity(s))).symbolSize(24)
        }
    }

    private func area(_ s: Stroke) -> some ChartContent {
        ForEach(s.points) { p in
            AreaMark(x: .value("Time", p.at), y: .value("Actions", Double(p.count)), series: .value("Line", s.id), stacking: .unstacked)
                .foregroundStyle(s.look.color.opacity(s.faded ? 0.05 : 0.12))
        }
    }

    // MARK: The bucket pointed at

    @ChartContentBuilder private func pointer(_ bucket: Int, _ looks: [String: AgentLineLook]) -> some ChartContent {
        let at = graph.middle(bucket)
        let row = graph.row(bucket)
        RuleMark(x: .value("Time", at))
            .foregroundStyle(Color.cText3.opacity(0.5))
            .lineStyle(StrokeStyle(lineWidth: 1))
            .annotation(position: isLate(at) ? .leading : .trailing, alignment: .top, spacing: 6,
                        overflowResolution: AnnotationOverflowResolution(x: .fit(to: .chart), y: .disabled)) {
                AgentActivityReadout(graph: graph, bucket: bucket, upToNow: upToNow, single: agent != nil, looks: looks, name: name)
            }
        ForEach(row.lines, id: \.line.who) { r in
            PointMark(x: .value("Time", at), y: .value("Actions", Double(r.count)))
                .foregroundStyle((looks[r.line.who] ?? .others).color).symbolSize(34)
        }
    }

    private func isLate(_ at: Date) -> Bool { at.timeIntervalSince(graph.from) > graph.to.timeIntervalSince(graph.from) / 2 }
}

/// Picks the bucket under the pointer, or under a finger without keeping the page from scrolling.
private struct AgentActivityPointing: ViewModifier {
    let graph: AgentActivityGraph

    func body(content: Content) -> some View {
        #if os(macOS)
        content.chartOverlay { proxy in
            GeometryReader { geo in
                Rectangle().fill(.clear).contentShape(Rectangle())
                    .onContinuousHover { phase in
                        let ui = AgentActivityGraphUI.shared
                        switch phase {
                        case .active(let point):
                            guard let frame = proxy.plotFrame.map({ geo[$0] }),
                                  let date: Date = proxy.value(atX: point.x - frame.origin.x) else { return }
                            let bucket = graph.bucket(at: date)
                            if ui.picked != bucket { ui.picked = bucket }
                        case .ended:
                            ui.picked = nil
                        }
                    }
            }
        }
        #else
        content.chartXSelection(value: Binding<Date?>(
            get: { AgentActivityGraphUI.shared.picked.flatMap { graph.counted.contains($0) ? graph.middle($0) : nil } },
            set: { date in
                let bucket = date.map { graph.bucket(at: $0) }
                if AgentActivityGraphUI.shared.picked != bucket { AgentActivityGraphUI.shared.picked = bucket }
            }
        ))
        #endif
    }
}

/// The time of a bucket and who did how much in it.
private struct AgentActivityReadout: View {
    let graph: AgentActivityGraph
    let bucket: Int
    let upToNow: Bool
    let single: Bool
    let looks: [String: AgentLineLook]
    let name: (AgentActivityGraph.Line) -> String

    var body: some View {
        let row = graph.row(bucket)
        VStack(alignment: .leading, spacing: 4) {
            Text(graph.title(bucket, upToNow: upToNow)).font(.inter(12, .medium)).foregroundStyle(Color.cText).monospacedDigit()
                .fixedSize(horizontal: false, vertical: true)
            if single {
                Text(AgentActivityGraph.actions(row.lines.first?.count ?? 0)).font(.inter(12)).foregroundStyle(Color.cText2).monospacedDigit()
            } else if row.lines.isEmpty, row.others == 0 {
                Text("No activity").font(.inter(12)).foregroundStyle(Color.cText2)
            } else {
                ForEach(row.lines, id: \.line.who) { r in
                    line(looks[r.line.who] ?? .others, name(r.line), r.count)
                }
                if let others = graph.others, row.others > 0 { line(.others, others.title, row.others) }
            }
        }
        .padding(.horizontal, 10).padding(.vertical, 8)
        .frame(width: 176, alignment: .leading)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
        .allowsHitTesting(false)
    }

    private func line(_ look: AgentLineLook, _ name: String, _ count: Int) -> some View {
        HStack(spacing: 7) {
            AgentLineSample(look: look)
            Text(name).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
            Spacer(minLength: 6)
            Text("\(count)").font(.inter(12, .medium)).foregroundStyle(Color.cText).monospacedDigit()
        }
    }
}

// MARK: - Names

/// Whose line is whose. A name opens that agent's page.
private struct AgentActivityLegend: View {
    @Environment(AppModel.self) private var app
    let graph: AgentActivityGraph

    var body: some View {
        let looks = AgentLineLook.all(graph, app.workspace)
        FlowLayout(spacing: 6) {
            ForEach(graph.agents, id: \.who) { l in
                let name = app.workspace.author(l.actorId, agent: l.agentId)?.name ?? "An agent"
                Button { app.go(.agentActivity(l.who)) } label: { item(looks[l.who] ?? .others, name, l.total) }
                    .buttonStyle(.plain)
                    .onHover { light(l.who, $0) }
                    .help("Show only \(name)")
                    .accessibilityLabel("\(name), \(AgentActivityGraph.actions(l.total)). Show only this agent")
            }
            if let others = graph.others {
                item(.others, others.title, others.total)
                    .onHover { light("others", $0) }
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel("\(others.title), \(AgentActivityGraph.actions(others.total))")
            }
        }
        .onDisappear { AgentActivityGraphUI.shared.lit = nil }
    }

    private func light(_ who: String, _ on: Bool) {
        let ui = AgentActivityGraphUI.shared
        if on { ui.lit = who } else if ui.lit == who { ui.lit = nil }
    }

    private func item(_ look: AgentLineLook, _ name: String, _ total: Int) -> some View {
        HStack(spacing: 7) {
            AgentLineSample(look: look)
            Text(name).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1)
            Text("\(total)").font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit()
        }
        .padding(.vertical, 4).padding(.trailing, 12)
        .contentShape(Rectangle())
    }
}

/// A short piece of a line, dashed as in the graph.
private struct AgentLineSample: View {
    let look: AgentLineLook

    var body: some View {
        Path { p in
            p.move(to: CGPoint(x: 1, y: 4))
            p.addLine(to: CGPoint(x: 17, y: 4))
        }
        .stroke(look.color, style: look.stroke)
        .frame(width: 18, height: 8)
        .accessibilityHidden(true)
    }
}
