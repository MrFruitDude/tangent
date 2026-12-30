import Charts
import SwiftUI
import TangentKit

// Progress in the sidebar of a project or initiative: scope, started and completed now, the graph
// with its prediction, target and hover values, and the breakdown under it. The numbers come from
// `ProjectGraph.swift`; `ProjectGraphData` (ProjectPageViews.swift) holds them for one page.

/// A project's Progress card.
struct ProjectProgressPanel: View {
    @Environment(AppModel.self) private var app
    let projectId: String

    var body: some View {
        let ws = app.workspace
        let data = ProjectGraphData(ws, projectId: projectId)
        VStack(alignment: .leading, spacing: 10) {
            ProgressFigures(data: data, empty: "Progress shows here once the project has issues.")
            if data.line.last.map({ $0.scope > 0 }) == true { ProgressBreakdownList(projectId: projectId) }
        }
        .task(id: "\(projectId)|\(ws.graphStamp(ws.issues(inProject: projectId)))") {
            // Typing saves often.
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled else { return }
            await ProjectPageUI.shared.load(projectId, app)
        }
    }
}

/// The three figures, the graph and what it means in a sentence.
struct ProgressFigures: View {
    let data: ProjectGraphData
    let empty: String

    var body: some View {
        if let last = data.line.last, last.scope > 0 {
            VStack(alignment: .leading, spacing: 10) {
                HStack(alignment: .top, spacing: 0) {
                    figure("Scope", ProjectGraphColor.scope, last.scope, nil)
                    figure("Started", ProjectGraphColor.started, last.started, last.started / last.scope)
                    figure("Completed", ProjectGraphColor.completed, last.completed, last.completed / last.scope)
                }
                ProjectProgressChart(data: data)
                note(last)
            }
        } else {
            Text(empty).font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
        }
    }

    private func figure(_ title: String, _ color: Color, _ value: Double, _ fraction: Double?) -> some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 5) {
                Circle().fill(color).frame(width: 6, height: 6)
                Text(title).font(.inter(12)).foregroundStyle(Color.cText2)
            }
            HStack(spacing: 5) {
                Text(ProjectGraphData.number(value)).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                if let fraction { Text("\(Int((fraction * 100).rounded()))%").font(.inter(12)).foregroundStyle(Color.cText3) }
            }
            .monospacedDigit().padding(.leading, 11)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder private func note(_ last: ProjectWeek) -> some View {
        if let p = data.prediction {
            let late = data.target.map { p.likely > $0.addingTimeInterval(86_400) }
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text("Likely done around \(ProjectGraphData.shortDate(p.likely))").foregroundStyle(Color.cText)
                    if let late { Text(late ? "after the target" : "in time").foregroundStyle(late ? ProjectGraphColor.late : Color.cText3) }
                }
                .font(.inter(12.5, .medium))
                Text("\(ProjectGraphData.shortDate(p.optimistic)) to \(ProjectGraphData.shortDate(p.pessimistic)) at the pace of the last \(p.weeks) weeks")
                    .font(.inter(11.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityElement(children: .combine)
        } else if last.completed >= last.scope {
            Text("Everything in scope is done.").font(.inter(12)).foregroundStyle(Color.cText3)
        }
    }
}

enum ProjectGraphColor {
    static let scope = Color.cText3
    static let started = Color(hexString: "#F0BF00")
    static let completed = Color.cAccent
    static let late = Color(hexString: "#FC7840")
}

extension ProjectGraphData {
    static func number(_ v: Double) -> String { v == v.rounded() ? String(Int(v)) : String(format: "%.1f", v) }
}

/// Scope, started and completed over time, the range the work may finish in, the target date, and
/// the values under the pointer.
struct ProjectProgressChart: View {
    let data: ProjectGraphData

    private struct Mark: Identifiable {
        let id: Int
        let series: String
        let date: Date
        let value: Double
    }

    var body: some View {
        let line = data.line
        let ui = ProjectPageUI.shared
        let axis = ProjectGraphAxis(start: line.first?.start ?? data.now, now: data.now, target: data.target, prediction: data.prediction)
        let top = max(1, (line.map(\.scope).max() ?? 1) * 1.12)
        // The opening point shares its start with the first day: the day's values win.
        let hovered = ui.hover[data.hoverId].flatMap { h in line.last { $0.start == h } }
        let last = line.last
        let marks = ["Scope", "Started", "Completed"].enumerated().flatMap { s, series in
            line.enumerated().map { i, p in
                Mark(id: s * 10_000 + i, series: series, date: p.at, value: s == 0 ? p.scope : s == 1 ? p.started : p.completed)
            }
        }
        Chart {
            ForEach(marks.filter { $0.series == "Completed" }) { m in
                AreaMark(x: .value("Date", m.date), y: .value("Amount", m.value))
                    .foregroundStyle(LinearGradient(colors: [ProjectGraphColor.completed.opacity(0.22), ProjectGraphColor.completed.opacity(0.02)], startPoint: .top, endPoint: .bottom))
                    .interpolationMethod(.monotone)
            }
            if let p = data.prediction, let last {
                let fan = ProjectFan(p, axis: axis, now: data.now, completed: last.completed, scope: last.scope).edges
                ForEach(fan, id: \.at) { e in
                    AreaMark(x: .value("Date", e.at), yStart: .value("Amount", e.low), yEnd: .value("Amount", e.high), series: .value("Series", "Range"))
                        .foregroundStyle(ProjectGraphColor.completed.opacity(0.1))
                }
                ForEach(fan, id: \.at) { e in
                    LineMark(x: .value("Date", e.at), y: .value("Amount", e.high), series: .value("Series", "Fast"))
                        .foregroundStyle(ProjectGraphColor.completed.opacity(0.45)).lineStyle(StrokeStyle(lineWidth: 1))
                }
                ForEach(fan, id: \.at) { e in
                    LineMark(x: .value("Date", e.at), y: .value("Amount", e.low), series: .value("Series", "Slow"))
                        .foregroundStyle(ProjectGraphColor.completed.opacity(0.45)).lineStyle(StrokeStyle(lineWidth: 1))
                }
            }
            ForEach(marks) { m in
                LineMark(x: .value("Date", m.date), y: .value("Amount", m.value), series: .value("Series", m.series))
                    .foregroundStyle(color(m.series))
                    .lineStyle(StrokeStyle(lineWidth: 1.6, lineCap: .round, lineJoin: .round))
                    .interpolationMethod(.monotone)
            }
            // Where things stand now, also when one day is all there is.
            if let last {
                PointMark(x: .value("Date", last.at), y: .value("Amount", last.started)).foregroundStyle(ProjectGraphColor.started).symbolSize(20)
                PointMark(x: .value("Date", last.at), y: .value("Amount", last.completed)).foregroundStyle(ProjectGraphColor.completed).symbolSize(20)
            }
            if let t = data.target, !axis.targetBeyond {
                RuleMark(x: .value("Target", t)).foregroundStyle(ProjectGraphColor.late.opacity(0.9)).lineStyle(StrokeStyle(lineWidth: 1))
            }
            if let h = hovered {
                RuleMark(x: .value("Hover", h.at))
                    .foregroundStyle(Color.cText3.opacity(0.6)).lineStyle(StrokeStyle(lineWidth: 1, dash: [2, 2]))
                    .annotation(position: h.at > axis.start.addingTimeInterval(axis.end.timeIntervalSince(axis.start) / 2) ? .leading : .trailing, alignment: .top, spacing: 6) {
                        HoverCard(point: h, data: data)
                    }
            }
        }
        .chartXScale(domain: axis.start...max(axis.end, axis.start.addingTimeInterval(60)))
        .chartYScale(domain: 0...top)
        .chartLegend(.hidden)
        .chartXAxis(.hidden)
        .chartYAxis {
            AxisMarks(position: .leading, values: [0]) { _ in AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5)).foregroundStyle(Color.cBorder) }
        }
        .chartOverlay { proxy in
            GeometryReader { geo in
                Rectangle().fill(.clear).contentShape(Rectangle())
                    .onContinuousHover { phase in
                        switch phase {
                        case .active(let point):
                            guard let frame = proxy.plotFrame.map({ geo[$0] }), let date: Date = proxy.value(atX: point.x - frame.origin.x) else { return }
                            let near = line.min { abs($0.at.timeIntervalSince(date)) < abs($1.at.timeIntervalSince(date)) }
                            if ui.hover[data.hoverId] != near?.start { ui.hover[data.hoverId] = near?.start }
                        case .ended: ui.hover[data.hoverId] = nil
                        }
                    }
            }
        }
        .frame(height: 118)
        .overlay(alignment: .bottom) { dates(axis).offset(y: 18) }
        .padding(.bottom, 18)
        .accessibilityLabel("Progress graph")
    }

    /// The first day, today and the last day shown, or the target when it is further away.
    private func dates(_ axis: ProjectGraphAxis) -> some View {
        let share = axis.historyShare(now: data.now)
        let ahead = data.target != nil || data.prediction != nil
        return ZStack {
            HStack {
                Text(ProjectGraphData.shortDate(axis.start))
                Spacer()
                if !ahead { Text("Today") }
                else if let t = data.target { Text(axis.targetBeyond ? "Target \(ProjectGraphData.shortDate(t)) →" : ProjectGraphData.shortDate(t)) }
                else { Text(ProjectGraphData.shortDate(axis.end)) }
            }
            if ahead, share > 0.25, share < 0.72 {
                GeometryReader { g in Text("Today").fixedSize().position(x: g.size.width * share, y: g.size.height / 2) }
            }
        }
        .font(.inter(10.5)).foregroundStyle(Color.cText3).frame(height: 14)
    }

    private func color(_ series: String) -> Color {
        switch series {
        case "Started": ProjectGraphColor.started
        case "Completed": ProjectGraphColor.completed
        default: ProjectGraphColor.scope
        }
    }
}

/// The values under the pointer.
private struct HoverCard: View {
    let point: ProjectWeek
    let data: ProjectGraphData

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(ProjectGraphData.shortDate(point.at.addingTimeInterval(-1))).font(.inter(11, .medium)).foregroundStyle(Color.cText)
            line("Scope", ProjectGraphColor.scope, point.scope)
            line("Started", ProjectGraphColor.started, point.started)
            line("Completed", ProjectGraphColor.completed, point.completed)
        }
        .padding(8)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
        .fixedSize()
    }

    private func line(_ title: String, _ color: Color, _ v: Double) -> some View {
        HStack(spacing: 6) {
            Circle().fill(color).frame(width: 6, height: 6)
            Text(title).font(.inter(11)).foregroundStyle(Color.cText2)
            Spacer(minLength: 10)
            Text(data.amount(v)).font(.inter(11, .medium)).foregroundStyle(Color.cText).monospacedDigit()
        }
    }
}

/// Tabs over a card's breakdown: equal widths, the open one filled.
struct SideTabs<Kind: Hashable>: View {
    let kinds: [Kind]
    let title: (Kind) -> String
    @Binding var picked: Kind

    var body: some View {
        HStack(spacing: 2) {
            ForEach(kinds, id: \.self) { kind in
                Button { picked = kind } label: {
                    Text(title(kind)).font(.inter(12, .medium)).foregroundStyle(picked == kind ? Color.cText : Color.cText3)
                        .frame(maxWidth: .infinity).frame(height: 24)
                        .background(picked == kind ? Color.cSidebarSelected : .clear, in: Capsule())
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain).accessibilityAddTraits(picked == kind ? .isSelected : [])
            }
        }
    }
}

/// Completion per assignee, label or cycle; a row opens the Issues tab filtered to it.
struct ProgressBreakdownList: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    @State private var all = false

    var body: some View {
        let ws = app.workspace
        @Bindable var ui = ProjectPageUI.shared
        let shares = ws.progressBreakdown(project: projectId, by: ui.breakdown)
        let shown = ShortList.shown(shares.count, limit: 6, all: all)
        VStack(alignment: .leading, spacing: 2) {
            SideTabs(kinds: ProgressBreakdown.allCases, title: \.title, picked: $ui.breakdown).padding(.vertical, 4)
            ForEach(shares.prefix(shown)) { s in
                Button { app.showProjectIssues(projectId, ui.breakdown, s.key) } label: {
                    HStack(spacing: 8) {
                        lead(s, ws)
                        Text(Self.title(s, ui.breakdown, ws)).font(.inter(12.5)).foregroundStyle(s.key == nil ? Color.cText2 : Color.cText).lineLimit(1)
                        Spacer(minLength: 6)
                        ProgressRing(fraction: s.fraction, size: 12)
                        Text("\(Int((s.fraction * 100).rounded()))% of \(ProjectGraphData.number(s.total))").font(.inter(12)).foregroundStyle(Color.cText2).monospacedDigit()
                    }
                    .padding(.horizontal, 6).frame(height: 30)
                    .contentShape(Rectangle())
                }
                .buttonStyle(HoverRowStyle())
                .help("Show these issues")
            }
            ShowAllButton(total: shares.count, shown: shown, all: $all)
        }
        .onChange(of: ui.breakdown) { all = false }
    }

    @ViewBuilder private func lead(_ s: ProgressShare, _ ws: Workspace) -> some View {
        switch ProjectPageUI.shared.breakdown {
        // An installed agent can be assigned too, and then looks like one.
        case .assignees: AuthorAvatar(userId: s.key, size: 16)
        case .labels: Circle().fill(s.key.flatMap { ws.labels[$0] }.map { Color(hexString: $0.color) } ?? Color.cText3.opacity(0.4)).frame(width: 9, height: 9).frame(width: 16)
        case .cycles: Glyph(name: "rotate-ccw", size: 13).foregroundStyle(Color.cText3).frame(width: 16)
        }
    }

    static func title(_ s: ProgressShare, _ kind: ProgressBreakdown, _ ws: Workspace) -> String {
        switch kind {
        case .assignees: s.key.flatMap { ws.users[$0]?.name } ?? "No assignee"
        case .labels: s.key.flatMap { ws.labels[$0] }.map(ws.labelPath) ?? "No label"
        case .cycles: s.key.flatMap { ws.cycles[$0]?.displayName } ?? "No cycle"
        }
    }
}

/// "Show all 77" under a folded list, and "Show less" once it is open.
struct ShowAllButton: View {
    let total: Int
    let shown: Int
    @Binding var all: Bool

    var body: some View {
        if shown < total || all {
            Button { all.toggle() } label: {
                Text(all ? "Show less" : "Show all \(total)").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                    .padding(.horizontal, 8).frame(height: 28).contentShape(Rectangle())
            }
            .buttonStyle(HoverRowStyle())
        }
    }
}
