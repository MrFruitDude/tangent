import Charts
import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
import UniformTypeIdentifiers
#endif

// The Insights panel (INS-01 to INS-11): ⇧⌘I beside a custom view, a team's issues, a
// project's issues or a cycle charts the issues the view's filters select (TangentKit
// `Insights.swift`). Bars for count and effort, dots with percentile lines for times, a
// burn-up for "Time (weekly/monthly)"; a table under the chart that cross-highlights with it.
// Clicking a bar, a row, a column or a cell narrows the list until cleared; clicking a dot
// opens its issue. The panel expands to fill the window, exports its data as CSV, and copies
// a link that reopens the view with the same insight.

@MainActor
@Observable
final class InsightsUI {
    static let shared = InsightsUI()

    var open = false
    var fullScreen = false
    /// A new spec starts clean: no pick, no hover left over from the last chart.
    var spec = InsightSpec() {
        didSet { if spec != oldValue { clearPick(); hoverSlice = nil; hoverSegment = nil; hoverPoint = nil } }
    }
    /// The list's temporary narrowing, and the list it was made on (TangentKit
    /// `InsightPickState`: leaving that list clears it).
    private(set) var pickState = InsightPickState()
    var pick: InsightPick? { pickState.pick }
    var pickSlice: String? { pickState.slice }
    var pickSegment: String? { pickState.segment }
    /// Cross-highlighting between chart and table.
    var hoverSlice: String?
    var hoverSegment: String?
    var hoverPoint: String?
    /// Status history from the server, for burn-ups and time in triage.
    var history: StateHistory = [:]
    var loadingHistory = false
    var notice: String?
    @ObservationIgnored private var cache: (key: Int, result: InsightResult)?
    @ObservationIgnored private var loadedKey: Int?

    /// Custom views, a team's issues, a project's issues and a cycle.
    static func supports(_ app: AppModel) -> Bool {
        guard app.openIssueId == nil else { return false }
        switch app.destination {
        case .view: return !app.showsProjectView
        case .team, .cycle: return true
        case .project: return app.projectTab == .issues
        default: return false
        }
    }

    /// The list a pick belongs to: another list never inherits it.
    static func place(_ app: AppModel) -> String { "\(app.destination)|\(app.projectViewId ?? "")|\(app.scope)" }

    func toggle(_ app: AppModel) {
        open.toggle()
        if !open { close() }
    }

    func close() {
        open = false
        fullScreen = false
        clearPick()
        hoverSlice = nil; hoverSegment = nil; hoverPoint = nil
    }

    func activePick(_ app: AppModel) -> InsightPick? { pickState.active(at: Self.place(app)) }

    func setPick(slice: String?, segment: String?, _ result: InsightResult, _ app: AppModel) {
        // Clicking what is already picked clears it.
        let had = pickState.pick != nil
        pickState.toggle(slice: slice, segment: segment, in: result, at: Self.place(app))
        if pickState.pick != nil || !had {
            app.selection = []
            app.focusedIssueId = nil
        }
    }

    func clearPick() { pickState.clear() }

    /// The app went to another list or page: a pick made elsewhere is dropped (AppModel calls this).
    func navigated(_ app: AppModel) { pickState.navigated(to: Self.place(app)) }

    /// A percentile chip or line was clicked: zoom the y-axis to it, or back out.
    func toggleZoom(_ percentile: Int) { spec.zoom = spec.zoom == percentile ? nil : percentile }

    func isPicked(slice: String?, segment: String?) -> Bool { pickState.isPicked(slice: slice, segment: segment) }

    var needsHistory: Bool { spec.kind == .burnUp || spec.measure == .triageTime }

    func dataset(_ app: AppModel) -> [Issue] {
        app.workspace.insightIssues(app.filter, view: app.effectiveViewFilter, spec: spec)
    }

    func result(_ app: AppModel) -> InsightResult {
        var h = Hasher()
        h.combine(app.workspace.revision); h.combine(app.filter); h.combine(app.effectiveViewFilter); h.combine(spec)
        h.combine(history.count); h.combine(loadingHistory); h.combine(FuzzyDate.fiscalStartMonth)
        let key = h.finalize()
        if let cache, cache.key == key { return cache.result }
        let r = app.workspace.insights(dataset(app), spec: spec, teamId: app.filter.teamId, history: history)
        cache = (key, r)
        return r
    }

    /// Fetch the status history the chart needs, once per change of the dataset or workspace.
    func loadHistoryIfNeeded(_ app: AppModel) async {
        guard needsHistory else { return }
        let ids = dataset(app).map(\.id)
        var h = Hasher(); h.combine(app.workspace.revision); h.combine(ids)
        let key = h.finalize()
        guard key != loadedKey else { return }
        loadingHistory = true
        defer { loadingHistory = false }
        do {
            let fetched = try await app.sync.insightStateHistory(ids)
            history.merge(fetched) { _, new in new }
            loadedKey = key
            notice = nil
        } catch {
            notice = "Status history unavailable; burn-up uses each issue's dates."
        }
    }

    /// The link to this list with the insight in it (INS-10).
    func link(_ app: AppModel) -> String? {
        app.currentListLink.map { ViewLink.withInsight($0, spec) }
    }

    @discardableResult
    func copyLink(_ app: AppModel) -> String? {
        guard let l = link(app) else { return nil }
        app.copy(l)
        notice = "Link copied"
        Task { @MainActor in
            try? await Task.sleep(nanoseconds: 2_500_000_000)
            if self.notice == "Link copied" { self.notice = nil }
        }
        return l
    }

    func csv(_ app: AppModel) -> Data { Data(result(app).csv(app.workspace).utf8) }

    #if os(macOS)
    func saveCSV(_ app: AppModel) {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = spec.fileName
        panel.allowedContentTypes = [.commaSeparatedText]
        let data = csv(app)
        panel.begin { response in
            guard response == .OK, let url = panel.url else { return }
            try? data.write(to: url)
        }
    }
    #endif

    /// A dot was clicked: its issue opens.
    func openDot(_ issueId: String, _ app: AppModel) {
        hoverPoint = nil
        fullScreen = false
        app.open(issueId)
    }
}

// MARK: - Panel

struct InsightsPanel: View {
    @Environment(AppModel.self) private var app
    var full = false

    var body: some View {
        let ui = InsightsUI.shared
        let r = ui.result(app)
        VStack(spacing: 0) {
            header(r)
            Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    controls
                    if r.kind == .scatter { PercentileChips(result: r) }
                    if r.issueCount == 0 || (r.kind == .scatter && r.points.isEmpty) {
                        Text(r.issueCount == 0 ? "No issues match this view's filters." : "None of these issues has a \(r.spec.measure.title.lowercased()) yet.")
                            .font(.inter(13)).foregroundStyle(Color.cText3)
                            .frame(maxWidth: .infinity, minHeight: 160)
                    } else {
                        InsightChart(result: r).frame(height: full ? 340 : 220)
                        InsightLegend(result: r)
                        if let p = ui.activePick(app) { pickLine(p) }
                        InsightTable(result: r)
                    }
                    if let n = ui.notice { Text(n).font(.inter(11.5)).foregroundStyle(Color.cText3) }
                }
                .padding(16)
            }
        }
        .frame(width: full ? nil : 440)
        .frame(maxWidth: full ? .infinity : nil, maxHeight: .infinity, alignment: .top)
        .background(Color.cPanel)
        .overlay(alignment: .leading) { if !full { Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline) } }
        .task(id: historyKey) { await ui.loadHistoryIfNeeded(app) }
    }

    private var historyKey: String {
        let ui = InsightsUI.shared
        return ui.needsHistory ? "\(app.workspace.revision)|\(app.filter.hashValue)|\(app.effectiveViewFilter.hashValue)|\(ui.spec.hashValue)" : "none"
    }

    private func header(_ r: InsightResult) -> some View {
        let ui = InsightsUI.shared
        return HStack(spacing: 6) {
            Glyph(name: "chart-no-axes-column", size: 14).foregroundStyle(Color.cText2)
            Text("Insights").font(.inter(13, .semibold)).foregroundStyle(Color.cText)
            Text("\(r.issueCount) \(r.issueCount == 1 ? "issue" : "issues")").font(.inter(12.5)).foregroundStyle(Color.cText3)
            if ui.loadingHistory { ProgressView().controlSize(.mini) }
            Spacer()
            AddToDashboardMenu(spec: ui.spec)  // DashboardViews.swift (INS-12)
            iconButton("link", help: "Copy link to this insight") { ui.copyLink(app) }
            #if os(macOS)
            iconButton("download", help: "Download data as CSV") { ui.saveCSV(app) }
            #endif
            iconButton(full ? "minimize-2" : "maximize-2", help: full ? "Exit full screen (Esc)" : "Full screen") { ui.fullScreen.toggle() }
            iconButton("x", help: "Close (⇧⌘I)") { ui.close() }
        }
        .padding(.horizontal, 14)
        .frame(height: Tokens.headerHeight)
    }

    private func iconButton(_ glyph: String, help: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Glyph(name: glyph, size: 13).foregroundStyle(Color.cText2).frame(width: 26, height: 26).contentShape(Rectangle())
        }
        .buttonStyle(.plain).help(help)
    }

    private var controls: some View {
        @Bindable var ui = InsightsUI.shared
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                control("Measure", ui.spec.measure.title) {
                    Picker("Measure", selection: $ui.spec.measure) {
                        ForEach(InsightMeasure.allCases, id: \.self) { m in Text(m.title).tag(m) }
                    }
                    .pickerStyle(.inline).labelsHidden()
                }
                control("Slice", ui.spec.slice.title) {
                    Picker("Slice", selection: $ui.spec.slice) {
                        ForEach(InsightDimension.slices, id: \.self) { d in Text(d.title).tag(d) }
                    }
                    .pickerStyle(.inline).labelsHidden()
                }
                control("Segment", ui.spec.slice.isBurnUp && ui.spec.segment != .status ? "Status type" : ui.spec.segment.title) {
                    Picker("Segment", selection: $ui.spec.segment) {
                        ForEach(InsightDimension.segments, id: \.self) { d in Text(d.title).tag(d) }
                    }
                    .pickerStyle(.inline).labelsHidden()
                }
                Spacer(minLength: 0)
                Menu {
                    Toggle("Show archived issues", isOn: $ui.spec.includeArchived)
                    Toggle("Show unprioritized issues", isOn: $ui.spec.includeUnprioritized)
                } label: {
                    Glyph(name: "sliders-horizontal", size: 13).foregroundStyle(Color.cText2).frame(width: 26, height: 26)
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize().help("Options")
            }
        }
    }

    private func control<Content: View>(_ title: String, _ value: String, @ViewBuilder content: () -> Content) -> some View {
        Menu { content() } label: {
            VStack(alignment: .leading, spacing: 1) {
                Text(title).font(.inter(10.5, .medium)).foregroundStyle(Color.cText3)
                HStack(spacing: 3) {
                    Text(value).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1)
                    Glyph(name: "chevron-down", size: 10).foregroundStyle(Color.cText3)
                }
            }
            .padding(.horizontal, 8).padding(.vertical, 4)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }

    private func pickLine(_ p: InsightPick) -> some View {
        HStack(spacing: 6) {
            Glyph(name: "list-filter", size: 12).foregroundStyle(Color.cAccent)
            Text("List shows \(p.issueIds.count) \(p.issueIds.count == 1 ? "issue" : "issues") · \(p.title)").font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
            Spacer()
            Button("Clear") { InsightsUI.shared.clearPick() }.buttonStyle(.plain).font(.inter(12, .medium)).foregroundStyle(Color.cAccent)
        }
        .padding(.horizontal, 10).frame(height: 28)
        .background(Color.cAccent.opacity(0.08), in: RoundedRectangle(cornerRadius: 6))
    }
}

/// Above the list while an insight narrows it.
struct InsightPickBar: View {
    @Environment(AppModel.self) private var app
    let pick: InsightPick
    var body: some View {
        HStack(spacing: 6) {
            Glyph(name: "chart-no-axes-column", size: 12).foregroundStyle(Color.cAccent)
            Text("Insight: \(pick.title)").font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
            Text("· \(pick.issueIds.count) \(pick.issueIds.count == 1 ? "issue" : "issues")").font(.inter(12.5)).foregroundStyle(Color.cText3)
            Button { InsightsUI.shared.clearPick() } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3) }.buttonStyle(.plain).help("Show every issue again")
            Spacer()
        }
        .padding(.horizontal, Tokens.panelInset).frame(height: 30)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

// MARK: - Colours

enum InsightColors {
    /// Tangent's own series colours, for segments without a colour of their own.
    static let palette = ["#6E79D6", "#26B5CE", "#4CB782", "#F2C94C", "#F2994A", "#EB5757", "#BB87FC", "#8A8F98", "#0F7488", "#D25E9E"]

    static func color(_ g: InsightGroup, _ index: Int, single: Bool) -> Color {
        if single { return Color.cAccent }
        if let c = g.color, !c.isEmpty { return Color(hexString: c) }
        return Color(hexString: palette[index % palette.count])
    }

    static func scale(_ r: InsightResult) -> (domain: [String], range: [Color]) {
        let single = r.spec.segment == .none && r.kind != .burnUp
        return (r.segments.map(\.id), r.segments.enumerated().map { color($1, $0, single: single) })
    }
}

// MARK: - Chart

struct InsightChart: View {
    @Environment(AppModel.self) private var app
    let result: InsightResult

    private struct Bar: Identifiable {
        var id: String { slice + "|" + segment }
        let slice: String
        let segment: String
        let value: Double
    }

    var body: some View {
        switch result.kind {
        case .bars: bars
        case .scatter: scatter
        case .burnUp: burnUp
        }
    }

    private var title: [String: String] {
        Dictionary((result.slices + result.segments).map { ($0.id, $0.title) }, uniquingKeysWith: { a, _ in a })
    }

    // MARK: Bars (INS-03, INS-05, INS-06)

    private var barData: [Bar] {
        result.slices.flatMap { s in
            result.segments.compactMap { g in
                result.cell(s.id, g.id).map { Bar(slice: s.id, segment: g.id, value: $0.value) }
            }
        }
    }

    private var bars: some View {
        let ui = InsightsUI.shared
        let scale = InsightColors.scale(result)
        let titles = title
        return Chart(barData) { b in
            BarMark(x: .value("Slice", b.slice), y: .value(result.spec.measure.title, b.value))
                .foregroundStyle(by: .value("Segment", b.segment))
                .opacity(barOpacity(b, ui))
                .cornerRadius(2)
        }
        .chartForegroundStyleScale(domain: scale.domain, range: scale.range)
        .chartXScale(domain: result.slices.map(\.id))
        .chartLegend(.hidden)
        .chartXAxis {
            AxisMarks { v in
                AxisValueLabel {
                    Text(v.as(String.self).flatMap { titles[$0] } ?? "").font(.inter(10.5)).foregroundStyle(Color.cText3).lineLimit(1)
                }
            }
        }
        .chartYAxis { yAxis }
        .chartOverlay { proxy in
            GeometryReader { geo in
                Rectangle().fill(.clear).contentShape(Rectangle())
                    .onContinuousHover { phase in
                        switch phase {
                        case .active(let p):
                            let hit = barHit(proxy, geo, p)
                            ui.hoverSlice = hit?.slice; ui.hoverSegment = hit?.segment
                        case .ended: ui.hoverSlice = nil; ui.hoverSegment = nil
                        }
                    }
                    .onTapGesture { p in
                        if let hit = barHit(proxy, geo, p) { ui.setPick(slice: hit.slice, segment: result.spec.segment == .none ? nil : hit.segment, result, app) }
                    }
            }
        }
        .overlay(alignment: tooltipSide(ui.hoverSlice)) { if let s = ui.hoverSlice { BarTooltip(result: result, slice: s, segment: ui.hoverSegment).padding(.leading, 30) } }
    }

    /// The tooltip sits over the half of the chart away from the hovered bar.
    private func tooltipSide(_ slice: String?) -> Alignment {
        guard let slice, let i = result.slices.firstIndex(where: { $0.id == slice }) else { return .topTrailing }
        return Double(i) + 0.5 > Double(result.slices.count) / 2 ? .topLeading : .topTrailing
    }

    private func barOpacity(_ b: Bar, _ ui: InsightsUI) -> Double {
        if let s = ui.pickSlice, ui.pick != nil {
            return s == b.slice && (ui.pickSegment == nil || ui.pickSegment == b.segment) ? 1 : 0.3
        }
        if let s = ui.hoverSlice { return s == b.slice ? 1 : 0.4 }
        if let g = ui.hoverSegment { return g == b.segment ? 1 : 0.4 }
        return 1
    }

    /// The bar (and its segment, by the stacked height) under a point.
    private func barHit(_ proxy: ChartProxy, _ geo: GeometryProxy, _ p: CGPoint) -> (slice: String, segment: String)? {
        guard let frame = proxy.plotFrame.map({ geo[$0] }), frame.contains(p) else { return nil }
        guard let slice = proxy.value(atX: p.x - frame.minX, as: String.self), let y = proxy.value(atY: p.y - frame.minY, as: Double.self) else { return nil }
        var acc = 0.0
        var last: String?
        for g in result.segments {
            guard let v = result.cell(slice, g.id)?.value, v > 0 else { continue }
            last = g.id
            acc += v
            if y <= acc { return (slice, g.id) }
        }
        if let last, y <= acc * 1.05 { return (slice, last) }
        return nil
    }

    private var yAxis: some AxisContent {
        AxisMarks(position: .leading, values: .automatic(desiredCount: 4)) { _ in
            AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5)).foregroundStyle(Color.cSeparator)
            AxisValueLabel().font(.inter(10.5)).foregroundStyle(Color.cText3)
        }
    }

    // MARK: Scatter (INS-04, INS-07)

    private var dateAxis: Bool { result.spec.slice == .none || result.spec.slice.isDate }

    private var scatter: some View {
        let ui = InsightsUI.shared
        let scale = InsightColors.scale(result)
        let top = max(result.yDomainTop / 86_400 * 1.08, 0.01)
        let titles = title
        return Chart {
            ForEach(result.points) { p in
                if dateAxis {
                    PointMark(x: .value("Date", p.date), y: .value("Days", p.value / 86_400))
                        .foregroundStyle(by: .value("Segment", p.segment))
                        .symbolSize(ui.hoverPoint == p.issueId ? 130 : 64)
                        .opacity(pointOpacity(p, ui))
                } else {
                    PointMark(x: .value("Slice", p.slice), y: .value("Days", p.value / 86_400))
                        .foregroundStyle(by: .value("Segment", p.segment))
                        .symbolSize(ui.hoverPoint == p.issueId ? 130 : 64)
                        .opacity(pointOpacity(p, ui))
                }
            }
            // One line per distinct value; percentiles that coincide share a label ("P50 P75 · 2d").
            ForEach(percentileLines, id: \.value) { line in
                RuleMark(y: .value("Percentile", line.value / 86_400))
                    .foregroundStyle(Color.cText3.opacity(line.zoomed ? 0.9 : 0.55))
                    .lineStyle(StrokeStyle(lineWidth: 1, dash: [4, 3]))
                    .annotation(position: .top, alignment: .trailing, spacing: 1) {
                        Text("\(line.names) · \(Insights.duration(line.value))").font(.inter(9.5, .medium)).foregroundStyle(Color.cText3)
                    }
            }
        }
        .chartForegroundStyleScale(domain: scale.domain, range: scale.range)
        .chartYScale(domain: 0...top)
        .chartPlotStyle { $0.clipped() }
        .chartLegend(.hidden)
        .chartXAxis {
            if dateAxis {
                AxisMarks(values: .automatic(desiredCount: 4)) { _ in
                    AxisValueLabel(format: .dateTime.month(.abbreviated).day()).font(.inter(10.5)).foregroundStyle(Color.cText3)
                }
            } else {
                AxisMarks { v in
                    AxisValueLabel { Text(v.as(String.self).flatMap { titles[$0] } ?? "").font(.inter(10.5)).foregroundStyle(Color.cText3).lineLimit(1) }
                }
            }
        }
        .chartYAxis {
            AxisMarks(position: .leading, values: .automatic(desiredCount: 4)) { v in
                AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5)).foregroundStyle(Color.cSeparator)
                AxisValueLabel { Text(v.as(Double.self).map { Insights.duration($0 * 86_400) } ?? "").font(.inter(10.5)).foregroundStyle(Color.cText3) }
            }
        }
        .chartOverlay { proxy in
            GeometryReader { geo in
                Rectangle().fill(.clear).contentShape(Rectangle())
                    .onContinuousHover { phase in
                        switch phase {
                        case .active(let p): ui.hoverPoint = nearestPoint(proxy, geo, p)?.issueId
                        case .ended: ui.hoverPoint = nil
                        }
                    }
                    .onTapGesture { p in
                        if let hit = nearestPoint(proxy, geo, p) { ui.openDot(hit.issueId, app) }
                        // Clicking a percentile line zooms the y-axis to it (again: back out).
                        else if let pct = nearestLine(proxy, geo, p) { ui.toggleZoom(pct) }
                    }
            }
        }
        .overlay(alignment: .topTrailing) {
            if let id = ui.hoverPoint, let p = result.points.first(where: { $0.issueId == id }), let issue = app.workspace.issues[id] {
                let h = result.dotHover(p.issueId)
                TooltipCard {
                    Text("\(app.workspace.identifier(issue)) \(issue.title)").font(.inter(12, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    Text("\(result.spec.measure.title): \(h?.value ?? Insights.duration(p.value))").font(.inter(11.5)).foregroundStyle(Color.cText2)
                    if let sl = h?.slice { Text("\(sl.dimension): \(sl.value)").font(.inter(11.5)).foregroundStyle(Color.cText2).lineLimit(1) }
                    if let sg = h?.segment { Text("\(sg.dimension): \(sg.value)").font(.inter(11.5)).foregroundStyle(Color.cText2).lineLimit(1) }
                    Text("Click to open").font(.inter(11)).foregroundStyle(Color.cText3)
                }
            }
        }
    }

    private var percentileLines: [(value: Double, names: String, zoomed: Bool)] {
        var out: [(value: Double, names: String, zoomed: Bool)] = []
        for pct in InsightSpec.percentiles {
            guard let v = result.percentiles[pct], v <= result.yDomainTop * 1.0001 else { continue }
            if let i = out.firstIndex(where: { abs($0.value - v) < 1 }) {
                out[i].names += " P\(pct)"; out[i].zoomed = out[i].zoomed || result.spec.zoom == pct
            } else {
                out.append((v, "P\(pct)", result.spec.zoom == pct))
            }
        }
        return out
    }

    private func pointOpacity(_ p: InsightPoint, _ ui: InsightsUI) -> Double {
        if let s = ui.hoverSlice { return s == p.slice ? 1 : 0.25 }
        if let g = ui.hoverSegment { return g == p.segment ? 1 : 0.25 }
        return 1
    }

    /// The percentile line within 5pt of a point (the lowest percentile when lines coincide).
    private func nearestLine(_ proxy: ChartProxy, _ geo: GeometryProxy, _ loc: CGPoint) -> Int? {
        guard let frame = proxy.plotFrame.map({ geo[$0] }) else { return nil }
        for pct in InsightSpec.percentiles {
            guard let v = result.percentiles[pct], let y = proxy.position(forY: v / 86_400) else { continue }
            if abs(frame.minY + y - loc.y) < 5 { return pct }
        }
        return nil
    }

    /// The dot nearest a point, within 12pt.
    private func nearestPoint(_ proxy: ChartProxy, _ geo: GeometryProxy, _ loc: CGPoint) -> InsightPoint? {
        guard let frame = proxy.plotFrame.map({ geo[$0] }) else { return nil }
        var best: (InsightPoint, CGFloat)?
        for p in result.points {
            let x: CGFloat? = dateAxis ? proxy.position(forX: p.date) : proxy.position(forX: p.slice)
            guard let x, let y = proxy.position(forY: p.value / 86_400) else { continue }
            let d = hypot(frame.minX + x - loc.x, frame.minY + y - loc.y)
            if d < 12, d < (best?.1 ?? .infinity) { best = (p, d) }
        }
        return best?.0
    }

    // MARK: Burn-up (INS-08)

    private var burnUp: some View {
        let ui = InsightsUI.shared
        let scale = InsightColors.scale(result)
        // Each bucket is measured at its end (the current one now), from nothing at the first bucket's start.
        let now = Date()
        let measured = result.slices.enumerated().map { i, s in (s, i + 1 < result.slices.count ? (result.slices[i + 1].date ?? now) : now) }
        let start: [(date: Date, segment: String, value: Double)] = result.slices.first.map { f in result.segments.map { (f.date ?? now, $0.id, 0.0) } } ?? []
        let data: [(date: Date, segment: String, value: Double)] = start + measured.flatMap { s, t in
            result.segments.map { g in (t, g.id, result.cell(s.id, g.id)?.value ?? 0) }
        }
        return Chart {
            ForEach(Array(data.enumerated()), id: \.offset) { _, d in
                AreaMark(x: .value("Date", d.date), y: .value(result.spec.measure.title, d.value), stacking: .standard)
                    .foregroundStyle(by: .value("Status", d.segment))
                    .opacity(ui.hoverSegment == nil || ui.hoverSegment == d.segment ? 0.85 : 0.3)
                    .interpolationMethod(.linear)
            }
            if let s = ui.hoverSlice, let d = measured.first(where: { $0.0.id == s })?.1 {
                RuleMark(x: .value("Hover", d)).foregroundStyle(Color.cText3.opacity(0.6)).lineStyle(StrokeStyle(lineWidth: 1))
            }
        }
        .chartForegroundStyleScale(domain: scale.domain, range: scale.range)
        .chartLegend(.hidden)
        .chartXAxis {
            AxisMarks(values: .automatic(desiredCount: 4)) { _ in
                AxisValueLabel(format: .dateTime.month(.abbreviated).day()).font(.inter(10.5)).foregroundStyle(Color.cText3)
            }
        }
        .chartYAxis { yAxis }
        .chartOverlay { proxy in
            GeometryReader { geo in
                Rectangle().fill(.clear).contentShape(Rectangle())
                    .onContinuousHover { phase in
                        switch phase {
                        case .active(let p): ui.hoverSlice = nearestBucket(proxy, geo, p)
                        case .ended: ui.hoverSlice = nil
                        }
                    }
                    .onTapGesture { p in
                        if let s = nearestBucket(proxy, geo, p) { ui.setPick(slice: s, segment: nil, result, app) }
                    }
            }
        }
        .overlay(alignment: .topLeading) { if let s = ui.hoverSlice { BarTooltip(result: result, slice: s, segment: nil).padding(.leading, 34) } }
    }

    private func nearestBucket(_ proxy: ChartProxy, _ geo: GeometryProxy, _ p: CGPoint) -> String? {
        guard let frame = proxy.plotFrame.map({ geo[$0] }), let d = proxy.value(atX: p.x - frame.minX, as: Date.self) else { return nil }
        // Each bucket's point sits at its end: the bucket that contains the pointer.
        return result.slices.last { ($0.date ?? .distantPast) <= d }?.id ?? result.slices.first?.id
    }
}

/// A small floating card over the chart.
struct TooltipCard<Content: View>: View {
    @ViewBuilder var content: Content
    var body: some View {
        VStack(alignment: .leading, spacing: 3) { content }
            .padding(.horizontal, 10).padding(.vertical, 7)
            .frame(maxWidth: 260, alignment: .leading)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            .shadow(color: .black.opacity(0.08), radius: 6, y: 2)
            .padding(6)
            .allowsHitTesting(false)
    }
}

/// Hovering a bar or a burn-up week: its total, each segment's value and its share of the whole.
struct BarTooltip: View {
    let result: InsightResult
    let slice: String
    let segment: String?

    var body: some View {
        // Each segment: its value, its share of this bar and of every bar (TangentKit `barHover`).
        if let h = result.barHover(slice) {
            TooltipCard {
                Text(h.title).font(.inter(12, .semibold)).foregroundStyle(Color.cText).lineLimit(1)
                if !h.rows.isEmpty, h.rows.contains(where: { $0.ofBar != nil }) {
                    HStack(spacing: 6) {
                        Spacer(minLength: 8)
                        Text("Value").frame(width: 44, alignment: .trailing)
                        Text("Bar").frame(width: 36, alignment: .trailing)
                        Text("Total").frame(width: 36, alignment: .trailing)
                    }
                    .font(.inter(10.5)).foregroundStyle(Color.cText3)
                }
                ForEach(h.rows, id: \.segmentId) { row in
                    HStack(spacing: 6) {
                        Circle().fill(InsightColors.color(result.segments[row.index], row.index, single: false)).frame(width: 7, height: 7)
                        Text(row.title).font(.inter(11.5, row.segmentId == segment ? .semibold : .regular)).foregroundStyle(Color.cText2).lineLimit(1)
                        Spacer(minLength: 8)
                        Text(row.formatted).font(.inter(11.5, .medium)).foregroundStyle(Color.cText).monospacedDigit().frame(minWidth: 44, alignment: .trailing)
                        if row.ofBar != nil {
                            Text(InsightBarHover.percent(row.ofBar) ?? "").frame(width: 36, alignment: .trailing)
                            Text(InsightBarHover.percent(row.ofTotal) ?? "").frame(width: 36, alignment: .trailing)
                        }
                    }
                    .font(.inter(11.5)).foregroundStyle(Color.cText3).monospacedDigit()
                }
                HStack(spacing: 6) {
                    Text("Total").font(.inter(11.5)).foregroundStyle(Color.cText3)
                    Spacer(minLength: 8)
                    Text(h.formattedTotal).font(.inter(11.5, .semibold)).foregroundStyle(Color.cText).monospacedDigit().frame(minWidth: 44, alignment: .trailing)
                    if let share = InsightBarHover.percent(h.totalShare) {
                        if h.rows.contains(where: { $0.ofBar != nil }) { Text("").frame(width: 36) }
                        Text(share).font(.inter(11.5)).foregroundStyle(Color.cText3).monospacedDigit().frame(width: 36, alignment: .trailing)
                    }
                }
            }
        }
    }
}

/// P25 P50 P75 P95: each line's value; clicking one zooms the y-axis to it (INS-07).
struct PercentileChips: View {
    let result: InsightResult
    var body: some View {
        let ui = InsightsUI.shared
        HStack(spacing: 6) {
            Text("Percentiles").font(.inter(11.5)).foregroundStyle(Color.cText3)
            ForEach(InsightSpec.percentiles, id: \.self) { p in
                let on = result.spec.zoom == p
                Button { ui.toggleZoom(p) } label: {
                    Text("P\(p) \(result.percentiles[p].map(Insights.duration) ?? "–")").font(.inter(11.5, on ? .semibold : .regular))
                        .foregroundStyle(on ? Color.cText : Color.cText2)
                        .padding(.horizontal, 7).frame(height: 22)
                        .background(on ? Color.cSelected : Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 5))
                        .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(Color.cBorder, lineWidth: 1))
                }
                .buttonStyle(.plain).help(on ? "Show every issue" : "Zoom to the \(p)th percentile")
            }
        }
    }
}

/// The segments' colours (or, without a segment, nothing).
struct InsightLegend: View {
    let result: InsightResult
    var body: some View {
        if result.spec.segment != .none || result.kind == .burnUp {
            let ui = InsightsUI.shared
            FlowRow(spacing: 10) {
                ForEach(Array(result.segments.enumerated()), id: \.element.id) { i, g in
                    HStack(spacing: 5) {
                        Circle().fill(InsightColors.color(g, i, single: false)).frame(width: 8, height: 8)
                        Text(g.title).font(.inter(11.5)).foregroundStyle(ui.hoverSegment == g.id ? Color.cText : Color.cText2).lineLimit(1)
                    }
                    .onHover { ui.hoverSegment = $0 ? g.id : nil }
                }
            }
        }
    }
}

/// Lays children out in rows, wrapping.
struct FlowRow: Layout {
    var spacing: CGFloat = 8
    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.width ?? 400
        var x: CGFloat = 0, y: CGFloat = 0, row: CGFloat = 0
        for s in subviews {
            let size = s.sizeThatFits(.unspecified)
            if x > 0, x + size.width > width { x = 0; y += row + 4; row = 0 }
            x += size.width + spacing
            row = max(row, size.height)
        }
        return CGSize(width: width, height: y + row)
    }
    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX, y = bounds.minY, row: CGFloat = 0
        for s in subviews {
            let size = s.sizeThatFits(.unspecified)
            if x > bounds.minX, x + size.width > bounds.maxX { x = bounds.minX; y += row + 4; row = 0 }
            s.place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
            x += size.width + spacing
            row = max(row, size.height)
        }
    }
}

// MARK: - Table (INS-09)

struct InsightTable: View {
    @Environment(AppModel.self) private var app
    let result: InsightResult
    @State private var available: CGFloat = 408
    @State private var geo = BoardScrollGeometry()

    var body: some View {
        let showSegments = result.spec.segment != .none || result.kind == .burnUp
        let columns = showSegments ? result.segments : []
        let sliceHeader = result.kind == .burnUp ? (result.spec.slice == .burnUpMonth ? "Month" : "Week") : result.spec.slice == .none ? "" : result.spec.slice.title
        // Without segment columns the table fills its card (the slice column takes the rest).
        // With them the columns share the card's width (TangentKit `InsightTableLayout`): four
        // priorities and the Total fit a 408 pt card, where "Low" and the Total used to be cut.
        // Only more segments than fit scroll sideways, with a fade at the edge that hides some.
        let fill = columns.isEmpty
        // Once the table scrolls anyway, each segment column is as wide as its widest header.
        let headerFont = Typeface.platform(11.5, .medium)
        let label = columns.map { Double(ProjectTimeline.textWidth($0.title, headerFont)) }.max() ?? 44
        let w = InsightTableLayout.widths(available: Double(available), segments: columns.count, label: label)
        Group {
            if fill || !w.scrolls { grid(columns, sliceHeader, fill: fill, widths: w) }
            else {
                ScrollView(.horizontal) { grid(columns, sliceHeader, fill: false, widths: w) }
                    .scrollIndicators(.visible)
                    .onScrollGeometryChange(for: BoardScrollGeometry.self) { g in
                        BoardScrollGeometry(offset: g.contentOffset.x, content: g.contentSize.width, container: g.containerSize.width)
                    } action: { _, now in geo = now }
                    .overlay(alignment: .trailing) {
                        if BoardScroll.hidden(offset: geo.offset, content: geo.content, container: geo.container).trailing {
                            EdgeFade(surface: Color.cPanelRaised).clipShape(UnevenRoundedRectangle(bottomTrailingRadius: 8, topTrailingRadius: 8))
                        }
                    }
                    .overlay(alignment: .leading) {
                        if BoardScroll.hidden(offset: geo.offset, content: geo.content, container: geo.container).leading {
                            EdgeFade(surface: Color.cPanelRaised, edge: .leading).clipShape(UnevenRoundedRectangle(topLeadingRadius: 8, bottomLeadingRadius: 8))
                        }
                    }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { available = $0 }
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    @ViewBuilder private func grid(_ columns: [InsightGroup], _ sliceHeader: String, fill: Bool, widths w: InsightTableLayout.Widths) -> some View {
        let ui = InsightsUI.shared
        // Filling the card, the slice column takes what is left past 128 pt.
        let sliceW = fill ? 128 : CGFloat(w.slice), segW = CGFloat(w.segment), totalW = CGFloat(w.total)
            Grid(alignment: .leading, horizontalSpacing: 0, verticalSpacing: 0) {
                GridRow {
                    headerCell(sliceHeader, width: sliceW, alignment: .leading, fill: fill)
                    ForEach(columns) { g in
                        Button { ui.setPick(slice: nil, segment: g.id, result, app) } label: {
                            headerCell(g.title, width: segW, alignment: .trailing)
                                .background(ui.hoverSegment == g.id || ui.isPicked(slice: nil, segment: g.id) ? Color.cHover : .clear)
                        }
                        .buttonStyle(.plain).onHover { ui.hoverSegment = $0 ? g.id : nil }.help("Show these issues")
                    }
                    headerCell(result.kind == .scatter ? "Median" : "Total", width: totalW, alignment: .trailing)
                }
                Divider().gridCellColumns(columns.count + 2)
                ForEach(result.slices) { s in
                    GridRow {
                        Button { ui.setPick(slice: s.id, segment: nil, result, app) } label: {
                            Text(s.title).font(.inter(12)).foregroundStyle(Color.cText).lineLimit(1)
                                .frame(minWidth: sliceW, maxWidth: fill ? .infinity : sliceW, minHeight: 28, maxHeight: 28, alignment: .leading).padding(.leading, 8).contentShape(Rectangle())
                        }
                        .buttonStyle(.plain).help("Show these issues")
                        ForEach(columns) { g in
                            let c = result.cell(s.id, g.id)
                            Button { ui.setPick(slice: s.id, segment: g.id, result, app) } label: {
                                Text(c.map { result.format($0.value) } ?? "–").font(.inter(12)).monospacedDigit()
                                    .foregroundStyle(c == nil ? Color.cText3 : Color.cText2)
                                    .frame(width: segW, height: 28, alignment: .trailing).padding(.trailing, 8)
                                    .background(ui.isPicked(slice: s.id, segment: g.id) || (ui.hoverSegment == g.id && ui.hoverSlice == s.id) ? Color.cSelected : .clear)
                                    .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain).disabled(c == nil)
                        }
                        Text(result.format(result.sliceTotal(s.id).value)).font(.inter(12, .medium)).monospacedDigit().foregroundStyle(Color.cText)
                            .frame(width: totalW, height: 28, alignment: .trailing).padding(.trailing, 8)
                    }
                    .background(ui.hoverSlice == s.id || ui.isPicked(slice: s.id, segment: nil) ? Color.cHover : .clear)
                    .onHover { inside in
                        if inside { ui.hoverSlice = s.id } else if ui.hoverSlice == s.id { ui.hoverSlice = nil }
                    }
                }
            }
    }

    private func headerCell(_ text: String, width: CGFloat, alignment: Alignment, fill: Bool = false) -> some View {
        Text(text).font(.inter(11.5, .medium)).foregroundStyle(Color.cText3).lineLimit(1)
            .frame(minWidth: width, maxWidth: fill ? .infinity : width, minHeight: 28, maxHeight: 28, alignment: alignment)
            .padding(alignment == .leading ? .leading : .trailing, 8)
            .contentShape(Rectangle())
    }
}
