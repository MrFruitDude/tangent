import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#endif

// The Projects page's timeline layout (VIEW-28..31): one bar per project from its start to its
// target date, on a scale of weeks, months, quarters or years that scrolls sideways, with the
// bar details the view picks, a line for today, and a team's cycles as bands behind the bars.
// The scale's maths is TimelineScale (TangentKit/ProjectViewOptions.swift).

struct ProjectTimeline: View {
    @Environment(AppModel.self) private var app
    let projects: [Project]
    @State private var position = ScrollPosition(idType: String.self)

    private let nameWidth: CGFloat = 250
    private let rowHeight: CGFloat = 40
    private let groupHeight: CGFloat = 32
    /// Larger units, smaller units, and a row for the cycles when they are shown.
    private var headerHeight: CGFloat { app.projectUI.cycleTeamId == nil ? 46 : 64 }

    /// A line of the timeline: a group header or a project.
    enum Row: Identifiable {
        case group(ProjectGroup)
        case project(Project, groupId: String)
        var id: String {
            switch self {
            case .group(let g): "g:\(g.id)"
            case .project(let p, let g): "p:\(g):\(p.id)"
            }
        }
    }

    static var calendar: Calendar {
        var c = Calendar(identifier: .gregorian)
        c.timeZone = .current
        c.firstWeekday = 2
        return c
    }

    /// The scale for `projects` at `zoom` (shared with the automation readout).
    @MainActor
    static func scale(_ projects: [Project], _ ws: Workspace, zoom: TimelineZoom, today: Date = Date()) -> TimelineScale {
        let cal = calendar
        let fiscal = ws.info?.fiscalYearStartMonth ?? 1
        let probe = TimelineScale(zoom: zoom, from: today, to: today, calendar: cal, fiscalStart: fiscal)
        var days: [Date] = []
        for p in projects {
            days += [probe.day(p.startDate), probe.day(p.targetDate)].compactMap { $0 }
            days += ws.milestones(of: p.id).compactMap { probe.day($0.targetDate) }
        }
        return TimelineScale(zoom: zoom, covering: days, today: today, calendar: cal, fiscalStart: fiscal)
    }

    var body: some View {
        let ws = app.workspace
        let ui = app.projectUI
        let today = Date()
        let scale = Self.scale(projects, ws, zoom: ui.zoom, today: today)
        let dated = projects.filter { scale.day($0.startDate) != nil || scale.day($0.targetDate) != nil }
        let undated = projects.filter { scale.day($0.startDate) == nil && scale.day($0.targetDate) == nil }
        let rows: [Row] = ui.grouping == .none
            ? dated.map { .project($0, groupId: "all") }
            : ws.projectGroups(dated, by: ui.grouping, labelGroupId: ui.labelGroupId).filter { !$0.projects.isEmpty }.flatMap { g in [Row.group(g)] + g.projects.map { Row.project($0, groupId: g.id) } }
        let ys = offsets(rows)
        let bodyHeight = ys.last.map { $0 + rowHeight } ?? 0
        let height = headerHeight + max(bodyHeight, rowHeight)
        let bands = scale.bands(ws.timelineCycles(team: ui.cycleTeamId), now: today)

        VStack(spacing: 0) {
            TimelineToolbar(scale: scale) { d in scroll(to: d, scale) }
            ScrollView(.vertical) {
                HStack(alignment: .top, spacing: 0) {
                    // Names stay put while the chart scrolls sideways.
                    ZStack(alignment: .topLeading) {
                        Color.clear.frame(width: nameWidth, height: height)
                        ForEach(Array(rows.enumerated()), id: \.element.id) { i, row in
                            nameCell(row).frame(width: nameWidth, height: rowHeightOf(row)).offset(y: headerHeight + ys[i])
                        }
                    }
                    .overlay(alignment: .trailing) { Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline) }
                    ScrollView(.horizontal) {
                        chart(scale: scale, rows: rows, ys: ys, height: height, bands: bands, today: today)
                    }
                    .scrollPosition($position)
                    .onScrollGeometryChange(for: CGRect.self) { $0.visibleRect } action: { _, r in
                        ui.timelineOffset = r.minX
                        ui.timelineVisibleWidth = r.width
                        ui.timelineFirstDay = scale.date(atX: Double(r.minX))
                    }
                }
                if !undated.isEmpty {
                    PageSectionHeader(title: "No dates", count: undated.count, band: true)
                    ForEach(undated) { ProjectListRow(project: $0) }
                }
            }
        }
        .onAppear { scroll(to: today, scale, lead: 120) }
        .onChange(of: ui.zoom) { old, _ in
            // The day in the middle stays in the middle.
            let before = Self.scale(projects, ws, zoom: old, today: today)
            let middle = before.date(atX: Double(ui.timelineOffset + ui.timelineVisibleWidth / 2))
            scroll(to: middle, Self.scale(projects, ws, zoom: ui.zoom, today: today), lead: ui.timelineVisibleWidth / 2)
        }
        .onChange(of: ui.timelineScrollTo) {
            guard let d = ui.timelineScrollTo else { return }
            scroll(to: d, scale, lead: 0)
            ui.timelineScrollTo = nil
        }
    }

    static func textWidth(_ s: String, _ font: PlatformFont) -> CGFloat {
        ceil((s as NSString).size(withAttributes: [.font: font]).width)
    }

    private func scroll(to d: Date, _ scale: TimelineScale, lead: CGFloat = 120) {
        position.scrollTo(x: max(0, CGFloat(scale.x(d)) - lead))
    }

    private func rowHeightOf(_ r: Row) -> CGFloat {
        if case .group = r { return groupHeight }
        return rowHeight
    }

    private func offsets(_ rows: [Row]) -> [CGFloat] {
        var y: CGFloat = 0
        return rows.map { r in
            defer { y += rowHeightOf(r) }
            return y
        }
    }

    // MARK: Chart

    @ViewBuilder
    private func chart(scale: TimelineScale, rows: [Row], ys: [CGFloat], height: CGFloat, bands: [TimelineScale.Band], today: Date) -> some View {
        let width = CGFloat(scale.width)
        ZStack(alignment: .topLeading) {
            Color.clear.frame(width: width, height: height)
            // Cycles behind everything (VIEW-31).
            ForEach(bands, id: \.cycleId) { b in
                Rectangle().fill(Color.cAccent.opacity(b.current ? 0.10 : 0.05))
                    .overlay(alignment: .leading) { Rectangle().fill(Color.cAccent.opacity(0.25)).frame(width: 1) }
                    .frame(width: CGFloat(b.width), height: height - headerHeight)
                    .offset(x: CGFloat(b.x), y: headerHeight)
            }
            // Group header bands.
            ForEach(Array(rows.enumerated()), id: \.element.id) { i, row in
                if case .group = row {
                    Rectangle().fill(Color.cGroupHeader.opacity(0.7)).frame(width: width, height: groupHeight).offset(y: headerHeight + ys[i])
                }
            }
            // The header: larger units labelled on top, smaller ones below.
            Rectangle().fill(Color.cPanel).frame(width: width, height: headerHeight)
            let ticks = scale.ticks()
            let majors = ticks.filter(\.major).map(\.x)
            ForEach(ticks, id: \.self) { t in
                Rectangle().fill(t.major ? Color.cBorderStrong : Color.cSeparator.opacity(0.6))
                    .frame(width: t.major ? 1 : Tokens.hairline, height: t.major ? height : height - 24)
                    .offset(x: CGFloat(t.x), y: t.major ? 0 : 24)
                    .opacity(t.major ? 1 : 0.9)
                // A unit's label stays in view while the unit does ("December 2026", not "er 2026").
                let x = t.major
                    ? TimelineScale.stickyLabelX(tickX: t.x, nextTickX: majors.first { $0 > t.x }, visibleMinX: Double(app.projectUI.timelineOffset),
                                                 labelWidth: Double(Self.textWidth(t.label, Typeface.platform(12, .medium))))
                    : t.x + 3
                Text(t.label).font(.inter(t.major ? 12 : 11, t.major ? .medium : .regular))
                    .foregroundStyle(t.major ? Color.cText2 : Color.cText3).fixedSize()
                    .padding(.horizontal, t.major ? 3 : 0).background(t.major ? Color.cPanel : .clear)
                    .offset(x: CGFloat(x) - (t.major ? 3 : 0), y: t.major ? 6 : 27)
            }
            // The cycles' row of the header: a chip per cycle, its number alone when narrow.
            ForEach(bands, id: \.cycleId) { b in
                let w = CGFloat(b.width)
                if w >= 14 {
                    Text(w >= 56 ? b.label : b.label.split(separator: " ").last.map(String.init) ?? b.label)
                        .font(.inter(10.5, b.current ? .semibold : .medium)).foregroundStyle(b.current ? Color.cAccent : Color.cText2).lineLimit(1)
                        .frame(width: w - 3, height: 16)
                        .background(Color.cAccent.opacity(b.current ? 0.16 : 0.07), in: RoundedRectangle(cornerRadius: 4))
                        .offset(x: CGFloat(b.x) + 1.5, y: 44)
                }
            }
            Rectangle().fill(Color.cSeparator).frame(width: width, height: Tokens.hairline).offset(y: headerHeight)
            // Today.
            let tx = CGFloat(scale.x(today))
            Rectangle().fill(Color.cAccent).frame(width: 1.5, height: height - 40).offset(x: tx - 0.75, y: 40)
            // The badge sits beside a header label it would cover (TimelineScale.todayBadgeX).
            let badgeWidth = Self.textWidth("Today", Typeface.platform(10.5, .semibold)) + 10
            let minorLabels = scale.ticks().filter { !$0.major }.map { (x: $0.x + 3, width: Double(Self.textWidth($0.label, Typeface.platform(11)))) }
            Text("Today").font(.inter(10.5, .semibold)).foregroundStyle(.white)
                .padding(.horizontal, 5).frame(height: 16).background(Color.cAccentFill, in: Capsule()).fixedSize()
                .offset(x: CGFloat(TimelineScale.todayBadgeX(todayX: Double(tx), badgeWidth: Double(badgeWidth), labels: minorLabels)), y: 25)
            // Each project's row: right-click adds a milestone at the day under the pointer (PROJ-45).
            ForEach(Array(rows.enumerated()), id: \.element.id) { i, row in
                if case .project(let p, _) = row {
                    TimelineRowTarget(project: p, scale: scale, width: width, height: rowHeight)
                        .offset(y: headerHeight + ys[i])
                }
            }
            let frames = Self.barFrames(rows: rows, ys: ys, scale: scale, top: headerHeight, rowHeight: rowHeight)
            let interaction = TimelineInteraction.shared
            // Dependencies (PROJ-30) under the bars, so a bar, its link circle and its
            // milestones always win the pointer where a line passes them.
            if app.projectUI.timelineProperties.contains(.dependencies) {
                TimelineDependencyLayer(frames: frames, size: CGSize(width: width, height: height))
            }
            // Bars. One drag per bar decides from where it starts (TimelineHit): the link circle
            // draws a dependency, a diamond moves milestones, the rest moves the dates.
            ForEach(Array(rows.enumerated()), id: \.element.id) { i, row in
                if case .project(let p, _) = row, let span = scale.bar(start: p.startDate, target: p.targetDate) {
                    let w = max(CGFloat(span.width), 14)
                    let dragDX = interaction.barDrag.flatMap { $0.moving.contains(p.id) ? $0.dx : nil } ?? 0
                    // A bar that starts left of the visible part keeps its label pinned to the
                    // visible edge, reaching past the bar's end when the visible part is short.
                    let place = TimelineScale.labelPlacement(barX: span.x, barWidth: Double(w), visibleMinX: Double(app.projectUI.timelineOffset),
                                                             labelWidth: Double(TimelineBar.labelWidth(p, props: Set(app.projectUI.timelineProperties))))
                    let origin = CGPoint(x: CGFloat(span.x) + dragDX, y: headerHeight + ys[i] + 7)
                    TimelineBar(project: p, width: w, height: rowHeight - 14, scale: scale, labelShift: CGFloat(place.shift),
                                labelOverflow: CGFloat(place.shift > 0 ? place.overflow : 0), origin: origin,
                                onLinkEnd: { point in
                                    let target = frames.first { $0.key != p.id && $0.value.insetBy(dx: -4, dy: -6).contains(point) }?.key
                                    TimelineActions.linkDropped(app.workspace, from: p.id, to: target)
                                })
                        .opacity(interaction.barDrag?.id == p.id ? 0.85 : 1)
                        .offset(x: origin.x, y: origin.y)
                }
            }
            // A link while it is drawn, over everything.
            if let from = interaction.linkFrom, let a = frames[from] {
                TimelineDependencyLayer.path(CGPoint(x: a.maxX, y: a.midY), interaction.linkPoint)
                    .stroke(Color.cAccent, style: StrokeStyle(lineWidth: 1.5, dash: [4, 3])).allowsHitTesting(false)
            }
        }
        .frame(width: width, height: height, alignment: .topLeading)
        .coordinateSpace(name: Self.space)
        .onChange(of: Self.barFrames(rows: rows, ys: ys, scale: scale, top: headerHeight, rowHeight: rowHeight), initial: true) { _, f in
            TimelineInteraction.shared.frames = f
        }
    }

    static let space = "timeline-chart"

    /// Each project's bar, in chart coordinates (the first row it appears in).
    static func barFrames(rows: [Row], ys: [CGFloat], scale: TimelineScale, top: CGFloat, rowHeight: CGFloat) -> [String: CGRect] {
        var out: [String: CGRect] = [:]
        for (i, row) in rows.enumerated() {
            guard case .project(let p, _) = row, out[p.id] == nil, let span = scale.bar(start: p.startDate, target: p.targetDate) else { continue }
            out[p.id] = CGRect(x: CGFloat(span.x), y: top + ys[i] + 7, width: max(CGFloat(span.width), 14), height: rowHeight - 14)
        }
        return out
    }

    @ViewBuilder private func nameCell(_ row: Row) -> some View {
        switch row {
        case .group(let g):
            HStack(spacing: 8) {
                ProjectGroupIcon(group: g, grouping: app.projectUI.grouping)
                Text(g.title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2).lineLimit(1)
                Text("\(g.projects.count)").font(.inter(12.5)).foregroundStyle(Color.cText3)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, Tokens.panelInset + 4).frame(maxHeight: .infinity)
            .background(Color.cGroupHeader.opacity(0.7))
        case .project(let p, _):
            Button { app.go(.project(p.id)) } label: {
                HStack(spacing: 8) {
                    ProjectIcon(project: p, size: 14)
                    Text(p.name).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    Spacer(minLength: 0)
                }
                .padding(.horizontal, Tokens.panelInset + 4).frame(maxHeight: .infinity).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        }
    }
}

/// One project's bar: its colour, filled to its progress, with the details the view picks
/// (VIEW-30) inside the bar and after it.
struct TimelineBar: View {
    @Environment(AppModel.self) private var app
    let project: Project
    let width: CGFloat
    let height: CGFloat
    let scale: TimelineScale
    var labelShift: CGFloat = 0
    /// How far a pinned label reaches past the bar's end.
    var labelOverflow: CGFloat = 0
    /// The bar's top-left corner in chart coordinates (where drags are measured).
    var origin: CGPoint = .zero
    /// A link drawn from the bar's end was let go here (chart coordinates).
    var onLinkEnd: ((CGPoint) -> Void)? = nil
    @State private var hover = false
    /// What the drag in progress does, decided where it started.
    @State private var dragging: TimelineHit?

    /// The bar's milestones on the timeline (those with a date the scale shows).
    private func dated(_ ws: Workspace) -> [Milestone] { ws.milestones(of: project.id).filter { scale.day($0.targetDate) != nil } }

    /// The bar's shape for TimelineHit: its size, the link circle, and each diamond's centre.
    private func geometry(_ ws: Workspace, props: Set<TimelineProperty>) -> TimelineBarGeometry {
        Self.geometry(project, ws, scale: scale, props: props, width: width, height: height, linkHandle: onLinkEnd != nil)
    }

    @MainActor
    static func geometry(_ p: Project, _ ws: Workspace, scale: TimelineScale, props: Set<TimelineProperty>, width: CGFloat, height: CGFloat, linkHandle: Bool = true) -> TimelineBarGeometry {
        let x0 = scale.bar(start: p.startDate, target: p.targetDate)?.x ?? 0
        let ms = props.contains(.milestones)
            ? ws.milestones(of: p.id).compactMap { m in scale.day(m.targetDate).map { (id: m.id, x: scale.x($0) - x0) } } : []
        return TimelineBarGeometry(width: Double(width), height: Double(height), milestones: ms, linkHandle: linkHandle)
    }

    /// The label's width: lead, status and priority icons, then the name.
    static func labelWidth(_ p: Project, props: Set<TimelineProperty>) -> CGFloat {
        var parts: [CGFloat] = []
        if props.contains(.lead) { parts.append(16) }
        if props.contains(.status) { parts.append(13) }
        if props.contains(.priority), p.priority != .none { parts.append(13) }
        parts.append(ProjectTimeline.textWidth(p.name, Typeface.platform(12, .medium)))
        return parts.reduce(0, +) + CGFloat(parts.count - 1) * 6 + 12
    }

    var body: some View {
        let p = project
        let ws = app.workspace
        let props = Set(app.projectUI.timelineProperties)
        let color = Color(hexString: p.color)
        let fraction = props.contains(.progress) ? ws.progress(of: p.id) : 0
        // The label never sits under a milestone diamond: it ends before one, or starts after
        // it (TangentKit `TimelineScale.labelRoom`).
        let barX0 = scale.bar(start: p.startDate, target: p.targetDate)?.x ?? 0
        let diamonds = props.contains(.milestones) ? dated(ws).compactMap { m in scale.day(m.targetDate).map { scale.x($0) - barX0 } } : []
        let room = TimelineScale.labelRoom(start: Double(labelShift), width: Double(Self.labelWidth(p, props: props)), diamonds: diamonds)
        ZStack(alignment: .topLeading) {
            Button { app.go(.project(p.id)) } label: {
                ZStack(alignment: .leading) {
                    RoundedRectangle(cornerRadius: 6).fill(color.opacity(0.16))
                    RoundedRectangle(cornerRadius: 6).fill(color.opacity(0.34)).frame(width: width * fraction)
                    RoundedRectangle(cornerRadius: 6).strokeBorder(color.opacity(0.6), lineWidth: 1)
                    HStack(spacing: 6) {
                        if props.contains(.lead) { Avatar(user: p.leadId.flatMap { ws.users[$0] }, size: 16) }
                        if props.contains(.status) { ProjectStatusIcon(status: p.status, size: 13, color: ws.statusDef(of: p)?.color) }
                        if props.contains(.priority), p.priority != .none { PriorityIcon(priority: p.priority, size: 13) }
                        Text(p.name).font(.inter(12, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                    }
                    .padding(.horizontal, 6)
                    .frame(width: room.truncated ? CGFloat(room.width) : nil, alignment: .leading)
                    .fixedSize(horizontal: !room.truncated, vertical: true)
                    .offset(x: CGFloat(room.start))
                    .frame(width: max(width + labelOverflow, 1), alignment: .leading).clipped()
                }
                .frame(width: width, height: height, alignment: .leading)
            }
            .buttonStyle(.plain)
            .help("\(p.name): \(p.startDate ?? "no start") → \(p.targetDate ?? "no target")")
            .onHover { hover = $0 }
            // The end of the bar: drag from the circle onto another bar to make this project block it.
            if onLinkEnd != nil {
                let ti = TimelineInteraction.shared
                Circle().fill(Color.cPanel).overlay(Circle().strokeBorder(Color.cAccent, lineWidth: 1.5))
                    .frame(width: 10, height: 10).padding(4).contentShape(Circle())
                    .opacity(hover || ti.linkFrom == p.id ? 1 : 0.001)  // never 0: the zone stays hit-testable
                    .onHover { if $0 { hover = true } }
                    .help("Drag onto another project to make \(p.name) block it")
                    .offset(x: width - 9, y: height / 2 - 9)
            }
            // After the bar: health, members and the percentage.
            HStack(spacing: 6) {
                if props.contains(.health) {
                    let h = ProjectHealthState(p)
                    HealthIcon(state: h)
                    Text(h.short).font(.inter(11.5)).foregroundStyle(Color.cText2).fixedSize()
                }
                if props.contains(.members), !p.memberIds.isEmpty {
                    HStack(spacing: -5) {
                        ForEach(p.memberIds.prefix(4), id: \.self) { Avatar(user: ws.users[$0], size: 16).overlay(Circle().strokeBorder(Color.cPanel, lineWidth: 1.5)) }
                    }
                }
                if props.contains(.progress) {
                    Text("\(Int((fraction * 100).rounded()))%").font(.inter(11.5)).foregroundStyle(Color.cText3).monospacedDigit().fixedSize()
                }
            }
            .frame(height: height)
            .offset(x: width + labelOverflow + 8)
            // Milestones on the bar; the one in focus in the accent colour.
            if props.contains(.milestones) {
                let focus = ws.focusMilestone(of: p.id)?.id
                let x0 = scale.bar(start: p.startDate, target: p.targetDate)?.x ?? 0
                let ti = TimelineInteraction.shared
                ForEach(dated(ws)) { m in
                    let pct = ws.milestonePercent(m.id)
                    let dx = ti.milestoneDrag.flatMap { $0.ids.contains(m.id) ? $0.dx : nil } ?? 0
                    let selected = ti.selectedMilestones.contains(m.id)
                    MilestoneGlyph(fraction: Double(pct) / 100, size: 13, focus: m.id == focus)
                        .padding(2).background(selected ? Color.cAccent.opacity(0.18) : Color.cPanel, in: Circle())
                        .overlay(Circle().strokeBorder(Color.cAccent, lineWidth: selected ? 1.5 : 0))
                        .contentShape(Circle())
                        .help("\(m.name) · \(m.targetDate ?? "") · \(pct)%\(m.id == focus ? " · in focus" : ""). Drag to reschedule (⇧: all of this project's); ⇧- or ⌘-click to select, ⌘⌫ deletes the selected.")
                        .contextMenu {
                            Button(selected ? "Deselect" : "Select") { ti.selectedMilestones.formSymmetricDifference([m.id]) }
                            let targets = selected ? Array(ti.selectedMilestones) : [m.id]
                            Button(targets.count > 1 ? "Delete \(targets.count) milestones" : "Delete milestone", role: .destructive) {
                                TimelineActions.milestonesDeleted(ws, ids: targets)
                            }
                        }
                        .onTapGesture {
                            if TimelineInteraction.extendSelection { ti.selectedMilestones = MilestoneSelection.click(ti.selectedMilestones, m.id, extend: true); return }
                            app.go(.project(p.id))
                        }
                        .offset(x: CGFloat(scale.x(scale.day(m.targetDate)!) - x0) - 8.5 + dx, y: height / 2 - 8.5)
                }
            }
        }
        .highPriorityGesture(drag(ws, geometry(ws, props: props)))
    }

    /// The bar's one drag. Where it starts decides what it does (TimelineBarGeometry.hit), so the
    /// link circle and the diamonds are never taken over by the bar's own move.
    private func drag(_ ws: Workspace, _ g: TimelineBarGeometry) -> some Gesture {
        let ti = TimelineInteraction.shared
        let p = project
        return DragGesture(minimumDistance: 3, coordinateSpace: .named(ProjectTimeline.space))
            .onChanged { v in
                if dragging == nil {
                    let hit = g.hit(CGPoint(x: v.startLocation.x - origin.x, y: v.startLocation.y - origin.y))
                    dragging = hit
                    switch hit {
                    case .bar:
                        let moving = Set(ws.rescheduleMoves(p.id, byDays: 1, mode: TimelineInteraction.mode()).map(\.projectId))
                        ti.barDrag = (p.id, moving.union([p.id]), 0)
                    case .milestone(let id):
                        if let m = ws.milestones[id] { ti.milestoneDrag = (Set(TimelineActions.milestoneDragSet(ws, m, shift: TimelineInteraction.shiftHeld)), 0) }
                    case .link:
                        ti.linkFrom = p.id
                    case .none:
                        break
                    }
                    ti.lastHit = "\(hit)"
                }
                switch dragging {
                case .bar: ti.barDrag?.dx = v.translation.width
                case .milestone: ti.milestoneDrag?.dx = v.translation.width
                case .link: ti.linkPoint = v.location
                default: break
                }
            }
            .onEnded { v in
                defer { dragging = nil }
                switch dragging {
                case .bar:
                    ti.barDrag = nil
                    TimelineActions.barDropped(ws, p.id, days: TimelineActions.days(v.translation.width, scale), mode: TimelineInteraction.mode())
                case .milestone(let id):
                    let ids = Array(ti.milestoneDrag?.ids ?? [id])
                    ti.milestoneDrag = nil
                    TimelineActions.milestonesDropped(ws, ids: ids, days: TimelineActions.days(v.translation.width, scale))
                case .link:
                    ti.linkFrom = nil
                    onLinkEnd?(v.location)
                default: break
                }
            }
    }
}

/// Above the timeline: the zoom levels, a Today button, and the cycles shown behind the bars.
struct TimelineToolbar: View {
    @Environment(AppModel.self) private var app
    let scale: TimelineScale
    let scrollTo: (Date) -> Void

    var body: some View {
        let ui = app.projectUI
        let ws = app.workspace
        HStack(spacing: 8) {
            if let t = ui.cycleTeamId.flatMap({ ws.teams[$0] }) {
                Chip { Glyph(name: "rotate-ccw", size: 12); Text("\(t.name) cycles") }
            }
            Spacer()
            Menu {
                Picker("Cycles", selection: Binding(get: { ui.cycleTeamId }, set: { ui.cycleTeamId = $0 })) {
                    Text("No cycles").tag(String?.none)
                    ForEach(ws.sortedTeams.filter { !ws.cycles(team: $0.id).isEmpty }) { t in Text(t.name).tag(Optional(t.id)) }
                }
                Divider()
                ForEach(TimelineProperty.allCases, id: \.self) { p in
                    Toggle(p.title, isOn: Binding(get: { ui.timelineProperties.contains(p) }, set: { _ in ui.toggle(p) }))
                }
            } label: { RoundFace(glyph: "sliders-horizontal", on: ui.cycleTeamId != nil) }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .help("Bar details and cycles")
            BarButton(title: "Today") { scrollTo(Date()) }
            HStack(spacing: 2) {
                ForEach(TimelineZoom.allCases, id: \.self) { z in
                    Button { ui.zoom = z } label: {
                        Text(z.title).font(.inter(12, .medium)).foregroundStyle(ui.zoom == z ? Color.cText : Color.cText3)
                            .padding(.horizontal, 9).frame(height: 24)
                            .background(ui.zoom == z ? Color.cPanelRaised : .clear, in: RoundedRectangle(cornerRadius: 5))
                            .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(ui.zoom == z ? Color.cBorder : .clear, lineWidth: 1))
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(2)
            .background(Color.cGroupHeader, in: RoundedRectangle(cornerRadius: 7))
        }
        .padding(.horizontal, Tokens.panelInset + 4).frame(height: 40)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

/// A project's row on the timeline, behind its bar: remembers the day under the pointer so the
/// context menu can add a milestone there (PROJ-45).
struct TimelineRowTarget: View {
    @Environment(AppModel.self) private var app
    let project: Project
    let scale: TimelineScale
    let width: CGFloat
    let height: CGFloat

    var body: some View {
        let ti = TimelineInteraction.shared
        let day = ti.hoverDay[project.id]
        Color.clear.contentShape(Rectangle())
            .frame(width: width, height: height)
            .onContinuousHover { phase in
                if case .active(let pt) = phase { ti.hoverDay[project.id] = ProjectTimeline.dayString(scale.date(atX: Double(pt.x))) }
            }
            .contextMenu {
                Button(day.map { "Add milestone on \($0)" } ?? "Add milestone") {
                    TimelineActions.milestoneAdded(app.workspace, project.id, day: day ?? ProjectTimeline.dayString(Date()))
                }
            }
    }
}

extension ProjectTimeline {
    static func dayString(_ d: Date) -> String {
        let c = calendar.dateComponents([.year, .month, .day], from: d)
        return String(format: "%04d-%02d-%02d", c.year ?? 0, c.month ?? 0, c.day ?? 0)
    }
}

extension TimelineActions {
    /// "Add milestone on <day>" from a project's row.
    @discardableResult
    static func milestoneAdded(_ ws: Workspace, _ projectId: String, day: String, name: String = "New milestone") -> String {
        let id = ws.addMilestone(projectId: projectId, on: day, name: name)
        TimelineInteraction.shared.last = "milestone added on \(day)"
        return id
    }
}
