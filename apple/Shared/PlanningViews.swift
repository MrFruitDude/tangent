import SwiftUI
import TangentKit

// Pages for cycles, projects, saved views and the inbox, shared by the Mac and iOS apps.

// MARK: Small pieces

/// A thin ring showing how much of something is done.
struct ProgressRing: View {
    let fraction: Double
    var color: Color = .cAccent
    var size: CGFloat = 14

    var body: some View {
        ZStack {
            Circle().stroke(Color.cBorderStrong, lineWidth: 1.6)
            Circle().trim(from: 0, to: max(0.001, min(1, fraction)))
                .stroke(color, style: StrokeStyle(lineWidth: 1.6, lineCap: .round))
                .rotationEffect(.degrees(-90))
        }
        .frame(width: size, height: size)
    }
}

/// A page's own toolbar row, under the header: a title area on the left, actions on the right.
/// Its content starts on the page lists' 20 pt edge (`PageRow.contentLeading`), so "2-week
/// cycles" or a customer's request count sits over the band titles and rows below (round 3).
///
/// `tabs`: the bar leads with tab pills, which keep the view bar's 8 pt inset (their own padding
/// puts their labels near the 20 pt edge), as on every issue list's view bar.
struct PageBar<Leading: View, Trailing: View>: View {
    var tabs = false
    @ViewBuilder var leading: Leading
    @ViewBuilder var trailing: Trailing

    var body: some View {
        HStack(spacing: 6) {
            leading
            Spacer(minLength: 8)
            trailing
        }
        .padding(.leading, tabs ? Tokens.panelInset : Tokens.pageEdge).padding(.trailing, 10)
        .frame(height: Tokens.headerHeight)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

/// A plain text button with a glyph, for page bars: outlined. `prominent` (filled accent) is
/// for an empty state's action and a sheet's or form's confirm only; create buttons in bars stay
/// outlined (round 2).
struct BarButton: View {
    let title: String
    var glyph: String? = nil
    var prominent = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                if let glyph { Glyph(name: glyph, size: 14) }
                Text(title).font(.inter(13, .medium))
            }
        }
        .buttonStyle(BarButtonStyle(prominent: prominent))
    }
}

/// The look of `BarButton`, also for other buttons that want it (`.buttonStyle(BarButtonStyle())`).
/// One disabled look for both kinds: the raised fill and border with the label in ink 3, which
/// stays at least 3:1 (`SharedLook.disabledText`). Call sites never dim it again.
struct BarButtonStyle: ButtonStyle {
    var prominent = false
    var height: CGFloat = 28
    var radius: CGFloat = 7
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        let filled = prominent && enabled
        configuration.label
            .foregroundStyle(filled ? Color.white : enabled ? Color.cText2 : Color.cText3)
            .padding(.horizontal, 10).frame(height: height)
            .background(filled ? Color.cAccentFill : Color.cPanelRaised, in: RoundedRectangle(cornerRadius: radius))
            .overlay(RoundedRectangle(cornerRadius: radius).strokeBorder(filled ? Color.clear : Color.cBorder, lineWidth: 1))
            .overlay(RoundedRectangle(cornerRadius: radius).fill(Color.black.opacity(configuration.isPressed && enabled ? 0.06 : 0)))
            .contentShape(Rectangle())
    }
}

/// A bare icon button (a row's move, delete): ink 2, and disabled the disabled ink (ink 3) with
/// no opacity on top. A custom style, so the system doesn't dim it a second time (round 3).
struct GlyphButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .foregroundStyle(enabled ? Color.cText2 : Color.cText3)
            .opacity(configuration.isPressed && enabled ? 0.7 : 1)
            .contentShape(Rectangle())
    }
}

/// One row of a page list (cycles, projects, views, notifications): 44 pt like the issue list,
/// its content on the group band title's leading edge, and its hover and selection fill inset
/// like the bands (round 2, `SharedLook.pageRowContentLeading`).
struct PageRow<Content: View>: View {
    var selected = false
    var height: CGFloat = Tokens.rowHeight
    /// Where the content starts from the panel edge; the inbox leaves its unread dot room.
    var leading: CGFloat = PageRow<EmptyView>.contentLeading
    let action: () -> Void
    @ViewBuilder var content: Content
    @State private var hover = false

    static var contentLeading: CGFloat { CGFloat(SharedLook.pageRowContentLeading) }

    var body: some View {
        Button(action: action) {
            HStack(spacing: 12) { content }
                .padding(.leading, leading - Tokens.panelInset).padding(.trailing, 12)
                .frame(minHeight: height)
                .background(selected ? Color.cSelected : (hover ? Color.cHover : Color.clear), in: RoundedRectangle(cornerRadius: 6))
                .padding(.horizontal, Tokens.panelInset)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { h in withAnimation(h ? nil : .easeOut(duration: 0.15)) { hover = h } }
        #if DEBUG
        // The in-app pointer of the automation (`r3 hover`): the same hover and fade as a real
        // pointer, without moving the real cursor.
        .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { frame = $0 }
        .onChange(of: DebugPointer.shared.point) { _, p in
            let h = p.map { frame.contains($0) } ?? false
            if h != hover { withAnimation(h ? nil : .easeOut(duration: 0.15)) { hover = h } }
        }
        #endif
    }
    #if DEBUG
    @State private var frame = CGRect.zero
    #endif
}

#if DEBUG
/// Where the automation's in-app pointer is, in window points from the top left (nil: outside).
@MainActor @Observable
final class DebugPointer {
    static let shared = DebugPointer()
    var point: CGPoint?
}
#endif

/// A page list's group header: the issue list's band (inset 8, radius 6, 36 high, title in
/// ink 1 on the neutral band grey). `band: false` keeps the flat strip for the few lists that
/// still want it.
struct PageSectionHeader: View {
    let title: String
    var count: Int? = nil
    var band = true
    var body: some View {
        if band {
            HStack(spacing: 8) {
                Text(title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                if let count { Text("\(count)").font(.inter(13)).foregroundStyle(Color.cText3) }
                Spacer()
            }
            .padding(.horizontal, CGFloat(SharedLook.bandTitlePadding)).frame(height: Tokens.groupBandHeight)
            .background(Color.cGroupHeader, in: RoundedRectangle(cornerRadius: 6))
            .padding(.horizontal, Tokens.panelInset).padding(.top, 2)
        } else {
            HStack(spacing: 8) {
                Text(title).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                if let count { Text("\(count)").font(.inter(12.5)).foregroundStyle(Color.cText3) }
                Spacer()
            }
            .padding(.horizontal, PageRow<EmptyView>.contentLeading).frame(height: 34)
            .background(Color.cGroupHeader)
        }
    }
}

/// The fade at an edge where content scrolls sideways out of view (Projects board, Insights
/// table): from clear to the surface the content sits on, the same width and curve everywhere.
/// The surface stays solid for the last third, so a cut column reads as hidden, not as faint.
struct EdgeFade: View {
    let surface: Color
    var edge: HorizontalEdge = .trailing
    var width: CGFloat = CGFloat(SharedLook.edgeFadeWidth)

    var body: some View {
        LinearGradient(stops: [.init(color: surface.opacity(0), location: 0), .init(color: surface.opacity(0.85), location: 0.6), .init(color: surface, location: 1)],
                       startPoint: edge == .trailing ? .leading : .trailing, endPoint: edge == .trailing ? .trailing : .leading)
            .frame(width: width)
            .allowsHitTesting(false)
    }
}

/// A thin scroll thumb that is always shown under content wider than its window (macOS overlay
/// scroll bars only appear while scrolling). Kit `BoardScroll.thumb` places it.
struct ScrollThumb: View {
    let offset: Double
    let content: Double
    let container: Double
    /// Scrolls the board to an offset: dragging the thumb, or a click on the track beside it
    /// (round 4; the thumb used to only show position).
    var scrollTo: ((Double) -> Void)? = nil
    @State private var grab: Double?
    @State private var hover = false

    var body: some View {
        GeometryReader { g in
            let track = Double(g.size.width)
            if let t = BoardScroll.thumb(offset: offset, content: content, container: container, track: track) {
                ZStack(alignment: .leading) {
                    // The track takes clicks beside the thumb; it shows only while pointed at.
                    Capsule().fill(Color.cText3.opacity(hover || grab != nil ? 0.12 : 0)).frame(height: 5)
                        .contentShape(Rectangle().inset(by: -5))
                        .onTapGesture { p in click(Double(p.x), track: track) }
                    Capsule().fill(Color.cText3.opacity(grab != nil ? 0.7 : hover ? 0.6 : 0.45))
                        .frame(width: CGFloat(t.width), height: 5)
                        .contentShape(Rectangle().inset(by: -5))
                        .offset(x: CGFloat(t.x))
                        .gesture(DragGesture(minimumDistance: 0, coordinateSpace: .global)
                            .onChanged { v in drag(Double(v.translation.width), track: track) }
                            .onEnded { _ in grab = nil })
                }
                .frame(height: 5)
                .onHover { hover = $0 }
                #if DEBUG && os(macOS)
                .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { ScrollThumbProbe.track = $0 }
                .onAppear { probe(track) }
                .onChange(of: offset) { _, _ in probe(track) }
                .onChange(of: track) { _, w in probe(w) }
                #endif
            }
        }
        .frame(height: 5)
        .allowsHitTesting(scrollTo != nil)
    }

    /// The thumb moved `dx` points since it was grabbed.
    private func drag(_ dx: Double, track: Double) {
        let start = grab ?? offset
        if grab == nil { grab = offset }
        scrollTo?(BoardScroll.offset(dragging: dx, from: start, content: content, container: container, track: track))
    }

    private func click(_ x: Double, track: Double) {
        scrollTo?(BoardScroll.page(clickAt: x, offset: offset, content: content, container: container, track: track))
    }

    #if DEBUG && os(macOS)
    /// The automation's `r4 thumb-drag` and `thumb-click` run the thumb's own handlers (SwiftUI's
    /// gestures take no in-app events in a window that isn't key).
    private func probe(_ track: Double) {
        let o = offset
        ScrollThumbProbe.thumb = { (BoardScroll.thumb(offset: o, content: content, container: container, track: track), o) }
        ScrollThumbProbe.drag = { dx, end in drag(dx, track: track); if end { grab = nil } }
        ScrollThumbProbe.click = { x in click(x, track: track) }
    }
    #endif
}

#if DEBUG && os(macOS)
/// Where the board's thumb is, for the automation's `r4 thumb` (window points from the top left).
enum ScrollThumbProbe {
    nonisolated(unsafe) static var track = CGRect.zero
    nonisolated(unsafe) static var thumb: (() -> (thumb: (x: Double, width: Double)?, offset: Double))?
    nonisolated(unsafe) static var drag: ((Double, Bool) -> Void)?
    nonisolated(unsafe) static var click: ((Double) -> Void)?
}
#endif

/// An empty page. With `art` (T020), the familiar page empty state: an 80 pt drawing above a
/// left-aligned block at most 340 pt wide, with the title, a muted paragraph and the actions
/// (the primary one filled, with its shortcut), centered on the page. Without `art`, a compact
/// glyph with centered text, for not-found and deleted pages.
struct PageEmpty: View {
    let glyph: String
    let title: String
    let detail: String
    var art: EmptyArt? = nil
    /// The primary action's key, shown in a key cap inside the button.
    var shortcut: String? = nil
    var secondaryTitle: String? = nil
    var secondaryAction: (() -> Void)? = nil
    /// Shown under the text, before the actions (triage's duty line).
    var footer: AnyView? = nil
    var actionTitle: String? = nil
    var action: (() -> Void)? = nil

    var body: some View {
        if let art { illustrated(art) } else { compact }
    }

    /// Spacing from the familiar layout: 24 pt between the drawing, the text and the actions,
    /// 8 pt between the title and the paragraph and between buttons.
    private func illustrated(_ art: EmptyArt) -> some View {
        VStack(spacing: 0) {
            Spacer(minLength: 24)
            VStack(alignment: .leading, spacing: 24) {
                EmptyArtView(art: art)
                VStack(alignment: .leading, spacing: 8) {
                    Text(title).font(.inter(15, .medium)).foregroundStyle(Color.cText)
                    if !detail.isEmpty {
                        Text(detail).font(.inter(13)).foregroundStyle(Color.cText2)
                            .lineSpacing(3).fixedSize(horizontal: false, vertical: true)
                    }
                }
                if let footer { footer }
                if actionTitle != nil || secondaryTitle != nil {
                    HStack(spacing: 8) {
                        if let actionTitle, let action {
                            Button(action: action) {
                                HStack(spacing: 6) {
                                    Text(actionTitle).font(.inter(13, .medium))
                                    if let shortcut { EmptyKeyCap(key: shortcut) }
                                }
                            }
                            .buttonStyle(BarButtonStyle(prominent: true, height: 32))
                            .help(shortcut.map { "\(actionTitle) (\($0))" } ?? actionTitle)
                            .pointTarget("automation|empty|\(actionTitle)")
                        }
                        if let secondaryTitle, let secondaryAction {
                            Button(action: secondaryAction) { Text(secondaryTitle).font(.inter(13, .medium)) }
                                .buttonStyle(BarButtonStyle(height: 32))
                                .pointTarget("automation|empty|\(secondaryTitle)")
                        }
                    }
                }
            }
            .frame(maxWidth: 340, alignment: .leading)
            .padding(.horizontal, 24)
            Spacer(minLength: 24)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var compact: some View {
        VStack(spacing: 10) {
            Spacer()
            Glyph(name: glyph, size: 28).foregroundStyle(Color.cText3)
            Text(title).font(.inter(14, .medium)).foregroundStyle(Color.cText)
            Text(detail).font(.inter(13)).foregroundStyle(Color.cText3).multilineTextAlignment(.center).frame(maxWidth: 360)
            if let actionTitle, let action {
                BarButton(title: actionTitle, prominent: true, action: action)
                    .pointTarget("automation|empty|\(actionTitle)").padding(.top, 6)
            }
            Spacer()
        }
        .frame(maxWidth: .infinity)
    }
}

extension Cycle {
    /// "Dec 1 – Dec 14".
    var dateRange: String {
        "\(DateText.short(startsAt)) – \(DateText.short(endsAt.addingTimeInterval(-1)))"
    }
}

extension Workspace {
    /// Completed and total issues (canceled ones don't count) among `list`.
    func completion(_ list: [Issue]) -> (done: Int, total: Int) {
        let counted = list.filter { states[$0.stateId]?.type != .canceled }
        return (counted.filter { states[$0.stateId]?.type == .completed }.count, counted.count)
    }
}

// MARK: Cycles

// The cycles page, a cycle's summary bar and details sidebar live in CycleViews.swift.

// MARK: Projects

extension ProjectStatus {
    var color: String {
        switch self {
        case .backlog: "#8A8F98"
        case .planned: "#A1A7B3"
        case .started: "#F2C94C"
        case .paused: "#F2994A"
        case .completed: "#6E79D6"
        case .canceled: "#8A8F98"
        }
    }
}

struct ProjectStatusIcon: View {
    let status: ProjectStatus
    var size: CGFloat = 14
    /// A custom status's own color (ProjectTaxonomyViews.swift); nil: the type's.
    var color: String? = nil
    var body: some View {
        let c = Color(hexString: color ?? status.color)
        ZStack {
            switch status {
            case .backlog: Circle().strokeBorder(c, style: StrokeStyle(lineWidth: 1.5, dash: [2, 2]))
            case .planned: Circle().strokeBorder(c, lineWidth: 1.5)
            case .started: Circle().strokeBorder(c, lineWidth: 1.5); Circle().trim(from: 0, to: 0.5).fill(c).padding(3).rotationEffect(.degrees(-90))
            case .paused: Circle().strokeBorder(c, lineWidth: 1.5); Image(systemName: "pause.fill").font(.system(size: size * 0.42)).foregroundStyle(c)
            case .completed: Circle().fill(c); Image(systemName: "checkmark").font(.system(size: size * 0.5, weight: .bold)).foregroundStyle(.white)
            case .canceled: Circle().fill(c); Image(systemName: "xmark").font(.system(size: size * 0.45, weight: .bold)).foregroundStyle(.white)
            }
        }
        .frame(width: size, height: size)
        .accessibilityLabel(status.title)
    }
}

struct ProjectStatusMenu: View {
    let status: ProjectStatus
    let onPick: (ProjectStatus) -> Void
    var body: some View {
        Menu {
            ForEach(ProjectStatus.allCases, id: \.self) { s in Button(s.title) { onPick(s) } }
        } label: {
            Chip { ProjectStatusIcon(status: status, size: 13); Text(status.title) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

/// Picks a person (project lead), with a custom empty label.
struct PersonMenu: View {
    @Environment(AppModel.self) private var app
    let userId: String?
    var empty = "Lead"
    /// Someone invited who has not joined yet, and what "Invite and assign…" names (MEM-21).
    var pendingEmail: String? = nil
    var inviteTarget: InviteAssignUI.Target? = nil
    let onPick: (String?) -> Void

    var body: some View {
        let ws = app.workspace
        let user = userId.flatMap { ws.users[$0] }
        Menu {
            Button("No \(empty.lowercased())") { onPick(nil) }
            Divider()
            ForEach(ws.sortedUsers) { u in Button(u.name) { onPick(u.id) } }
            if let inviteTarget, InviteAssignUI.mayInvite(app) {
                Divider()
                Button("Invite and assign…") { InviteAssignUI.shared.start(inviteTarget) }
            }
        } label: {
            Chip {
                if user == nil, let pendingEmail { InvitedChipLabel(email: pendingEmail) }
                else { Avatar(user: user, size: 16); Text(user?.name ?? empty) }
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .modifier(InviteAssignPresenter(target: inviteTarget))
    }
}

/// A `YYYY-MM-DD` date chip with a calendar popover.
struct DayChip: View {
    let placeholder: String
    let day: String?
    let onPick: (String?) -> Void
    @State private var open = false

    var body: some View {
        Button { open.toggle() } label: {
            Chip {
                Glyph(name: "calendar", size: 13)
                Text(day.flatMap { RelativeDate.dayFormatter.date(from: $0) }.map(DateText.short) ?? placeholder)
            }
        }
        .buttonStyle(.plain)
        .popover(isPresented: $open) {
            VStack(alignment: .leading, spacing: 8) {
                DatePicker("", selection: Binding(
                    get: { day.flatMap { RelativeDate.dayFormatter.date(from: $0) } ?? Date() },
                    set: { onPick(RelativeDate.dayFormatter.string(from: $0)) }
                ), displayedComponents: .date)
                .datePickerStyle(.graphical).labelsHidden()
                if day != nil {
                    Button("Clear \(placeholder.lowercased())") { onPick(nil); open = false }.font(.inter(12.5))
                }
            }
            .padding(12)
        }
    }
}

struct ProjectMenu: View {
    @Environment(AppModel.self) private var app
    let teamId: String
    let projectId: String?
    let onPick: (String?) -> Void

    var body: some View {
        let ws = app.workspace
        let p = projectId.flatMap { ws.projects[$0] }
        IssuePropertyMenu(.project) {
            Button("No project") { onPick(nil) }
            Divider()
            // Projects I lead, join or just created first; closed ones last (`rankedProjects`).
            let ranked = ws.rankedProjects(team: teamId)
            let open = ranked.filter { !$0.status.isClosed }
            ForEach(open) { p in Button(p.name) { onPick(p.id) } }
            let closed = ranked.filter { $0.status.isClosed }
            if !closed.isEmpty {
                Divider()
                ForEach(closed) { p in Button("\(p.name) · \(p.status.title)") { onPick(p.id) } }
            }
        } label: {
            Chip {
                if let p { ProjectStatusIcon(status: p.status, size: 13); Text(p.name).lineLimit(1) } else { Glyph(name: "box", size: 13); Text("Project").placeholderInk(true) }
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

struct CycleMenu: View {
    @Environment(AppModel.self) private var app
    let teamId: String
    let cycleId: String?
    let onPick: (String?) -> Void

    var body: some View {
        let ws = app.workspace
        let c = cycleId.flatMap { ws.cycles[$0] }
        let now = Date()
        IssuePropertyMenu(.cycle) {
            Button("No cycle") { onPick(nil) }
            Divider()
            ForEach(ws.cycles(team: teamId).filter { !$0.isPast(at: now) || $0.id == cycleId }) { c in
                Button(c.isActive(at: now) ? "\(c.displayName) (current)" : "\(c.displayName) · \(c.dateRange)") { onPick(c.id) }
            }
        } label: {
            Chip { Glyph(name: "rotate-ccw", size: 13); Text(c?.displayName ?? "Cycle").placeholderInk(c == nil) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

struct ProjectsPage: View {
    @Environment(AppModel.self) private var app
    let teamId: String?
    /// The New project dialog (ProjectTemplateViews.swift), starting from the team's default template.
    private var creating: Bool {
        get { ProjectTemplateUI.shared.creating }
        nonmutating set { if newValue { ProjectTemplateUI.shared.open(team: teamId, in: app.workspace) } else { ProjectTemplateUI.shared.creating = false } }
    }

    var body: some View {
        let ws = app.workspace
        let all = teamId.map { ws.projects(team: $0) } ?? ws.sortedProjects
        let ui = app.projectUI
        // The completed window and ordering of the view (ProjectViewsUI.swift).
        let list = ui.arranged(ui.filtered(all, in: ws, tabs: true), in: ws)
        let open = list.filter { !$0.status.isClosed }
        let closed = list.filter { $0.status.isClosed }
        VStack(spacing: 0) {
            // Saved project views as tabs, and the filter menu (ProjectPageViews.swift).
            let controls = HStack(spacing: 6) {
                ProjectListOptions(projects: all, deletedCount: ws.deletedProjects(team: teamId).count)
                LayoutSwitch(selection: Binding(get: { app.projectLayout }, set: { app.projectLayout = $0 }))
                BarButton(title: "New project", glyph: "plus") { creating = true }
            }
            if ui.showDeleted {
                PageBar {
                    Text("Recently deleted").font(.inter(13)).foregroundStyle(Color.cText3)
                } trailing: { controls }
            } else {
                // One view bar: tabs, then filter, list options, layout and New project.
                ProjectViewTabsBar(teamId: teamId, trailing: AnyView(HStack(spacing: 6) {
                    if let f = ui.latestUpdate { LatestUpdateChip(filter: f) }
                    controls
                }))
            }
            if ui.showDeleted {
                DeletedProjectsList(teamId: teamId)
            } else if list.isEmpty, let f = ui.latestUpdate {
                PageEmpty(glyph: "calendar", title: "No projects match “\(f.title)”", detail: "Pick another latest-update filter in the list options.", art: .filtered)
            } else if list.isEmpty && ui.period != nil {
                PageEmpty(glyph: "calendar", title: "No projects due in \(ui.period?.title ?? "")", detail: "Pick another target date in the list options.", art: .filtered)
            } else if list.isEmpty && !ui.filter.isEmpty {
                PageEmpty(glyph: "list-filter", title: "No projects match your filters",
                          detail: "Clear the filters to see the other projects in this view.",
                          art: .filtered, actionTitle: "Clear filters") { ui.filter = ProjectFilter() }
            } else if list.isEmpty, let id = ui.viewTab, let active = ws.views[id] {
                PageEmpty(glyph: "list-filter", title: "No projects match this view",
                          detail: "Projects will appear here when they match the filters in “\(active.name)”.",
                          art: .filtered, actionTitle: "Show all projects") { app.openProjectTab(nil) }
            } else if list.isEmpty {
                PageEmpty(glyph: "box", title: "Projects",
                          detail: "Projects group issues toward an outcome, across teams, with a lead, dates and a status. Plan one to see its progress here.",
                          art: .projects, actionTitle: "New project") { creating = true }
            } else if app.projectLayout == .board {
                ProjectBoard(projects: list)
            } else if app.projectLayout == .timeline {
                ProjectTimeline(projects: list)
            } else if ui.grouping != .none {
                ProjectGroupedList(projects: list)
            } else {
                ScrollView {
                    LazyVStack(spacing: 0) {
                        if !ui.selection.isEmpty { ProjectSelectionBar() }
                        header
                        ForEach(open) { row($0) }
                        if !closed.isEmpty {
                            PageSectionHeader(title: "Completed and canceled", count: closed.count, band: true)
                            ForEach(closed) { row($0) }
                        }
                    }
                }
            }
        }
        .onChange(of: list.map(\.id), initial: true) { _, ids in
            if !ui.selection.isEmpty { ui.selection.formIntersection(ids) }
        }
        .sheet(isPresented: Binding(get: { creating }, set: { if !$0 { creating = false } })) { NewProjectSheet(teamId: teamId) { creating = false } }
    }

    private func row(_ p: Project) -> some View { ProjectListRow(project: p, selected: app.projectUI.selection.contains(p.id)) }

    private var header: some View { ProjectListHeader() }
}

/// Column titles for `ProjectListRow`.
struct ProjectListHeader: View {
    var body: some View {
        HStack(spacing: 12) {
            Text("Name").frame(maxWidth: .infinity, alignment: .leading)
            Text("Lead").frame(width: 120, alignment: .leading)
            Text("Target").frame(width: 70, alignment: .leading)
            Text("Status").frame(width: 120, alignment: .leading)
            Text("Progress").frame(width: 70, alignment: .leading)
            Text("Health").frame(width: 84, alignment: .leading)
            ProjectLabelGroupHeaders()
        }
        .font(.inter(12)).foregroundStyle(Color.cText3)
        // On the rows' leading and trailing edges (`PageRow`), so each title sits over its column.
        .padding(.horizontal, PageRow<EmptyView>.contentLeading).frame(height: 32)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

/// One project in a list: name, lead, target date, status and progress.
struct ProjectListRow: View {
    @Environment(AppModel.self) private var app
    let project: Project
    var selected = false

    var body: some View {
        let p = project
        let ws = app.workspace
        let fraction = ws.progress(of: p.id)
        return PageRow(selected: selected, height: Tokens.rowHeight, action: { open(p) }) {
            HStack(spacing: 10) {
                PriorityIcon(priority: p.priority, size: 14)
                ProjectIcon(project: p, size: 14)
                Text(p.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(1)
                if let ident = p.identifier { Text(ident).font(.inter(12.5)).foregroundStyle(Color.cText3).lineLimit(1) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 6) {
                Avatar(user: p.leadId.flatMap { ws.users[$0] }, size: 16)
                Text(p.leadId.flatMap { ws.users[$0]?.name } ?? "No lead").font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1)
            }
            .frame(width: 120, alignment: .leading)
            Text(FuzzyDateChip.text(p.targetDate, p.targetResolution) ?? "—")
                .font(.inter(12.5)).foregroundStyle(Color.cText2).lineLimit(1).frame(width: 70, alignment: .leading)
            ProjectStatusLabel(project: p).frame(width: 120, alignment: .leading)
            HStack(spacing: 6) {
                ProgressRing(fraction: fraction, color: Color(hexString: p.color))
                Text("\(Int((fraction * 100).rounded()))%").font(.inter(12.5)).foregroundStyle(Color.cText2).monospacedDigit()
            }
            .frame(width: 70, alignment: .leading)
            let health = ProjectHealthState(p)
            HStack(spacing: 6) {
                HealthIcon(state: health)
                Text(health.short).font(.inter(12.5)).foregroundStyle(health.staleness == .missing || health.health == nil ? Color.cText3 : Color.cText2).lineLimit(1)
            }
            .frame(width: 84, alignment: .leading)
            ProjectLabelGroupCells(project: p)
        }
        .contextMenu {
            let ids = app.projectUI.targets(p.id)
            Menu("Status") { ProjectStatusMenuItems(ids: ids) }
            Menu(ids.count > 1 ? "Priority (\(ids.count) projects)" : "Priority") {
                ForEach(Priority.menuOrder, id: \.self) { pr in Button(pr.title) { ws.setProjectPriority(ids, pr) } }
            }
            Button(selected ? "Deselect" : "Select") { toggle(p) }
            if ws.me?.isGuest != true {
                Button(ids.count > 1 ? "Export selected projects as CSV…" : "Export project as CSV…") {
                    ExportUI.shared.exportProjectRow(p, app)
                }
            }
            Divider()
            Button(ids.count > 1 ? "Delete \(ids.count) projects" : "Delete project", role: .destructive) {
                for id in ids { ws.deleteProject(id) }
                app.projectUI.selection = []
            }
        }
        // Space peeks at the project under the pointer (BoardInteraction.swift).
        .onHover { if $0 { app.boardUI.hoveredProjectId = p.id } else if app.boardUI.hoveredProjectId == p.id { app.boardUI.hoveredProjectId = nil } }
    }

    /// A click opens the project; ⌘-click adds it to the selection (or takes it out).
    private func open(_ p: Project) {
        #if os(macOS)
        if NSEvent.modifierFlags.contains(.command) { toggle(p); return }
        #endif
        if !app.projectUI.selection.isEmpty { toggle(p); return }
        app.go(.project(p.id))
    }

    private func toggle(_ p: Project) {
        let ui = app.projectUI
        if ui.selection.contains(p.id) { ui.selection.remove(p.id) } else { ui.selection.insert(p.id) }
    }
}

// NewProjectSheet, with its template picker, lives in ProjectTemplateViews.swift.

/// A project's home: name, properties, progress and description.
struct ProjectOverview: View {
    @Environment(AppModel.self) private var app
    let projectId: String
    @State private var name = ""
    @State private var description = ""
    @State private var editingDescription = false

    var body: some View {
        let ws = app.workspace
        if let p = ws.projects[projectId] {
            let issues = ws.issues(inProject: p.id)
            let (done, total) = ws.completion(issues)
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    @Bindable var model = app
                    if p.deletedAt != nil { DeletedProjectBanner(project: p).padding(.bottom, 18) }
                    else if p.archivedAt != nil { ArchivedProjectBanner(project: p).padding(.bottom, 18) }
                    ReminderBanner(target: .project(p.id))
                    JiraSyncBanner(kind: "projects", id: p.id, revision: "\(p.updatedAt)")  // JiraViews.swift (INT-37)
                    HStack(spacing: 10) {
                        Button { app.projectIconPickerOpen = true } label: { ProjectIcon(project: p, size: 30) }
                            .disabled(!p.isLive)
                            .buttonStyle(.plain).help("Change icon").accessibilityLabel("Project icon")
                            .popover(isPresented: $model.projectIconPickerOpen, arrowEdge: .bottom) { ProjectIconPicker(project: p).padding(14) }
                        if let ident = p.identifier {
                            Text(ident).font(.inter(12.5, .medium)).foregroundStyle(Color.cText3).textSelection(.enabled)
                                .accessibilityLabel("Project identifier \(ident)")
                        }
                    }
                    Group {
                        if p.isLive {
                            TextField("Project name", text: $name).textFieldStyle(.plain).onSubmit { saveName(p) }
                        } else {
                            Text(p.name).textSelection(.enabled)
                        }
                    }
                    .font(.inter(26, .semibold)).foregroundStyle(Color.cText).padding(.top, 14)
                    FlowLayout(spacing: 6) {
                        ProjectStatusPicker(project: p)
                        ProjectPriorityMenu(priority: p.priority) { ws.setProjectPriority([p.id], $0) }
                        PersonMenu(userId: p.leadId, pendingEmail: p.pendingLeadEmail, inviteTarget: .projectLead(p.id)) { ws.updateProject(p.id, ["lead_id": .from($0)]) }
                        ProjectMembersMenu(project: p)
                        FuzzyDateChip(placeholder: "Start date", day: p.startDate, resolution: p.startResolution) { ws.setProjectDate(p.id, target: false, day: $0, resolution: $1) }
                        FuzzyDateChip(placeholder: "Target date", day: p.targetDate, resolution: p.targetResolution) { ws.setProjectDate(p.id, target: true, day: $0, resolution: $1) }
                        ProjectTeamsMenu(project: p)
                        if ws.reminder(on: .project(p.id)) == nil { Chip { RemindMeMenu(target: .project(p.id)) } }
                        ProjectLabelPicker(project: p)
                    }
                    .padding(.top, 14)
                    .disabled(!p.isLive)
                    ProjectDependenciesSection(projectId: p.id).disabled(!p.isLive).padding(.top, 12)  // PROJ-29

                    HStack(spacing: 10) {
                        ProgressRing(fraction: total == 0 ? 0 : Double(done) / Double(total), color: Color(hexString: p.color), size: 16)
                        Text(total == 0 ? "No issues yet" : "\(done) of \(total) issues done" + (ws.pointProgress(issues).map { " · \($0.done) of \($0.total) points" } ?? ""))
                            .font(.inter(13)).foregroundStyle(Color.cText2)
                        Button { app.projectTab = .issues } label: {
                            Text("View issues").font(.inter(13, .medium)).foregroundStyle(Color.cAccent)
                        }.buttonStyle(.plain)
                    }
                    .padding(.top, 20)

                    ProjectResources(projectId: p.id).padding(.top, 26)
                    DocumentsSection(place: .project(p.id)).padding(.top, 18)  // PROJ-12, DocumentViews.swift
                    ProjectMilestones(projectId: p.id).disabled(!p.isLive).padding(.top, 22)

                    Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline).padding(.vertical, 22)
                    if p.isLive {
                        MarkdownEditor(text: $description, placeholder: "Add a description: the goal, scope and what done means…", size: 14.5,
                                       onBeginEditing: { editingDescription = true },
                                       onEndEditing: { editingDescription = false; saveDescription(p) }, name: "project-description")
                    } else {
                        Text(p.description).font(.inter(14.5)).foregroundStyle(Color.cText).textSelection(.enabled)
                    }
                }
                .padding(.horizontal, 56).padding(.vertical, 36)
                .frame(maxWidth: 820, alignment: .leading)
                .frame(maxWidth: .infinity)
            }
            .onAppear { name = p.name; description = p.description }
            .onChange(of: projectId) { name = ws.projects[projectId]?.name ?? ""; description = ws.projects[projectId]?.description ?? "" }
            .onChange(of: p.name) { name = p.name }
            .onChange(of: p.description) { if !editingDescription { description = p.description } }
            .onDisappear { saveName(p); saveDescription(p) }
        } else {
            PageEmpty(glyph: "box", title: "This project was deleted", detail: "Someone removed it, or it never synced.")
        }
    }

    private func saveName(_ p: Project) {
        let n = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if n.isEmpty { name = p.name } else if n != app.workspace.projects[p.id]?.name { app.workspace.updateProject(p.id, ["name": .string(n)]) }
    }

    private func saveDescription(_ p: Project) {
        guard let current = app.workspace.projects[p.id], description != current.description else { return }
        app.workspace.updateProject(p.id, ["description": .string(description)])
    }
}

// MARK: Saved views

/// A team's or the workspace's views directory (`SavedViewsUI.swift`).
struct ViewsPage: View {
    let teamId: String?
    // Views and Dashboards tabs (DashboardViews.swift).
    var body: some View { ViewsPageTabs(teamId: teamId) }
}

/// On a saved view: save or discard changed filters, rename, share, delete.
struct SavedViewControls: View {
    @Environment(AppModel.self) private var app
    let viewId: String
    @State private var renaming = false
    @State private var newName = ""

    var body: some View {
        let ws = app.workspace
        if let v = ws.views[viewId] {
            HStack(spacing: 6) {
                if app.viewHasChanges {
                    BarButton(title: "Discard") { app.discardViewChanges() }
                    BarButton(title: "Save view", prominent: true) { app.saveViewChanges() }
                }
                if case .view = app.destination {
                    // The summary sidebar (VIEW-15), also on ⌘I.
                    Button { app.viewSummaryOpen.toggle() } label: { RoundFace(glyph: "panel-right", on: app.viewSummaryOpen) }
                        .buttonStyle(.plain).help("Summary (⌘I)")
                }
                Menu {
                    Button("Rename…") { newName = v.name; renaming = true }
                    // Link, duplicate, follow, tab, sharing, scope, owner, delete (`SavedViewsUI.swift`).
                    SavedViewMenuItems(view: v)
                } label: { RoundFace(glyph: "ellipsis") }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            .alert("Rename view", isPresented: $renaming) {
                TextField("Name", text: $newName)
                Button("Rename") { let n = newName.trimmingCharacters(in: .whitespaces); if !n.isEmpty { ws.updateView(v.id, name: n) } }
                Button("Cancel", role: .cancel) {}
            }
        }
    }
}

/// "Save view" next to the filter chips of an ordinary list.
struct SaveViewButton: View {
    @Environment(AppModel.self) private var app
    @State private var naming = false
    @State private var name = ""

    var body: some View {
        Button { name = ""; naming = true } label: {
            Text("Save view").font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
        }
        .buttonStyle(.plain)
        .alert("Save as view", isPresented: $naming) {
            TextField("View name", text: $name)
            Button("Save") { app.saveAsView(name: name) }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Keeps these filters and display options under a name in Views.")
        }
    }
}

// MARK: Inbox

extension InboxNotification {
    /// "Maya Chen commented", for the row's second line.
    @MainActor
    func sentence(in ws: Workspace) -> String {
        let who = ws.author(actorId, agent: agentId)?.name ?? "Someone"
        if let s = ws.projectSentence(self) { return kind == .updateReminder || kind == .reminder || kind == .initiativeUpdateReminder ? s : "\(who) \(s)" }
        switch kind {
        case .assigned: return "\(who) assigned it to you"
        case .issueShared: return "\(who) shared it with you"  // TEAM-17 (IssueSharingViews.swift)
        case .mention: return "\(who) mentioned you"
        case .comment: return "\(who) commented"
        case .status:
            if let s = data["to_state_id"]?.string.flatMap({ ws.states[$0]?.name }) { return "\(who) moved it to \(s)" }
            return "\(who) changed the status"
        case .priority:
            if let p = data["to"]?.int.flatMap(Priority.init(rawValue:)) { return "\(who) set priority to \(p.title)" }
            return "\(who) changed the priority"
        case .appRequest, .appRequestApproved, .appRequestDeclined: return appRequestSentence(who: who)
        case .webhookDisabled: return webhookDisabledSentence
        case .automationRunFailed: return automationFailedSentence
        case .codingInput: return kind.title
        case .agentWork: return agentWorkSentence(who: who)
        case .autoArchived: return "\(who) archived it after \(Workspace.monthsTitle(data["months"]?.int ?? 1)) closed"
        case .triageDuty: return "It landed in triage while you are on duty"
        case .pulseDigest: return PulseDigest(self).map { $0.items.count == 1 ? "1 update you follow" : "\($0.items.count) updates you follow" } ?? "Updates you follow"
        case .viewEntered: return "\(who) moved it into “\(data["view_name"]?.string ?? "a view")”"
        case .viewClosed: return "\(who) closed it in “\(data["view_name"]?.string ?? "a view")”"
        // Reviews (server/src/reviews.rs): the GitHub login that acted.
        case .prReviewRequested, .prTeamReviewRequested, .prComment, .prReview, .prChecks, .prQueue: return pullRequestSentence
        default: return "\(who) updated it"
        }
    }
}

struct InboxPage: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        #if os(macOS)
        GeometryReader { geo in
            let width = app.panes.width(.inbox, available: geo.size.width)
            HStack(spacing: 0) {
                InboxListColumn().frame(width: width).zIndex(1)
                Rectangle().fill(Color.cSeparator).frame(width: Tokens.hairline)
                    .overlay { PaneGrip(pane: .inbox, panes: app.panes, available: geo.size.width).frame(width: 8) }
                    .zIndex(2)
                detail.frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        #else
        HStack(spacing: 0) {
            InboxListColumn().frame(width: 380).zIndex(1)
            Rectangle().fill(Color.cBorder).frame(width: 1)
            detail
        }
        #endif
    }

    @ViewBuilder private var detail: some View {
        let ws = app.workspace
        Group {
            if let id = app.inboxSelection, let n = ws.notifications[id], let issueId = n.issueId, let issue = ws.issues[issueId] {
                VStack(spacing: 0) {
                    InboxDetailHeader(issue: issue, notification: n)
                    // The properties sidebar once the pane is wide enough;
                    // inline below that.
                    GeometryReader { g in IssueDetailView(issueId: issueId, compact: g.size.width < 820) }
                }
            } else if let id = app.inboxSelection, let n = ws.notifications[id], n.isAppRequest {
                AppRequestDetail(notification: n)
            } else if let id = app.inboxSelection, let n = ws.notifications[id], n.kind.isPullRequestKind {
                PullRequestNotificationDetail(notification: n)  // macOS/ReviewViews.swift
            } else if let id = app.inboxSelection, let n = ws.notifications[id], n.kind == .automationRunFailed {
                AutomationFailureDetail(notification: n)  // AutomationAuthoring.swift (AUTO-27)
            } else if let id = app.inboxSelection, let n = ws.notifications[id], n.kind == .pulseDigest {
                PulseDigestDetail(notification: n)  // PulseViews.swift (INBOX-23, INBOX-26)
            } else if let id = app.inboxSelection, let n = ws.notifications[id], n.kind == .announcement {
                AnnouncementDetail(notification: n)  // WorkspaceSettingsViews.swift
            } else if let id = app.inboxSelection, let n = ws.notifications[id], n.kind == .projectDocument, let did = n.documentId, ws.documents[did] != nil {
                DocumentPage(documentId: did, compact: true)  // a page added to a project I follow (INBOX-29)
            } else if let id = app.inboxSelection, let pid = ws.notifications[id]?.projectId, ws.projects[pid] != nil {
                ProjectUpdatesPage(projectId: pid)
            } else if let id = app.inboxSelection, let did = ws.notifications[id]?.documentId, ws.documents[did] != nil {
                DocumentPage(documentId: did, compact: true)  // DocumentViews.swift
            } else if let id = app.inboxSelection, let iid = ws.notifications[id]?.initiativeId, let i = ws.initiatives[iid] {
                InitiativeUpdatesView(initiative: i)  // InitiativeViews.swift
            } else {
                #if os(macOS)
                Color.clear
                #else
                PageEmpty(glyph: "inbox", title: "Nothing selected", detail: "Open a notification to see its issue here.")
                #endif
            }
        }
    }
}

/// The inbox's issue pane opens at the issue's top; the comment a notification is about stays
/// marked, and the header's "Go to comment" scrolls to it.
@MainActor @Observable
final class InboxDetailUI {
    static let shared = InboxDetailUI()
    /// The comment the open notification is about.
    var openedComment: String?
    /// "Go to comment" was clicked for it.
    var jumped = false

    /// Whether the issue pane stays at its top instead of scrolling to this comment.
    func holdsTop(_ commentId: String) -> Bool {
        #if os(macOS)
        commentId == openedComment && !jumped
        #else
        false
        #endif
    }
}

/// The inbox's issue pane header: which issue is open (the window header reads "Inbox"), a way
/// to the comment the notification is about, and the issue on its own page.
struct InboxDetailHeader: View {
    @Environment(AppModel.self) private var app
    let issue: Issue
    let notification: InboxNotification

    var body: some View {
        let ws = app.workspace
        HStack(spacing: 8) {
            StatusIcon(state: ws.states[issue.stateId], size: 13)
            Text(ws.identifier(issue)).font(.inter(13)).foregroundStyle(Color.cText3).fixedSize()
            Text(issue.title).font(.inter(13, .medium)).foregroundStyle(Color.cText).lineLimit(1)
            Spacer(minLength: 8)
            if let cid = notification.commentId, ws.comments[cid]?.issueId == issue.id {
                BarButton(title: "Go to comment", glyph: "message-square") { InboxDetailUI.shared.jumped = true }.fixedSize()
            }
            #if os(macOS)
            if notification.kind == .agentWork, let task = notification.data["task"]?.string {
                BarButton(title: "Open agent task") { AgentWorkUI.shared.opening = task; app.go(.agentWork) }.fixedSize()
            }
            #endif
            Button { app.openInItsList(issue.id) } label: {
                Glyph(name: "maximize-2", size: 14).foregroundStyle(Color.cText2).frame(width: 28, height: 28).contentShape(Rectangle())
            }
            .buttonStyle(.plain).help("Open the issue on its own page")
        }
        .padding(.horizontal, 18).frame(height: 44)
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }
}

extension AppModel {
    /// Opens a notification in the inbox and marks it read.
    func openNotification(_ id: String) {
        inboxSelection = id
        InboxDetailUI.shared.openedComment = workspace.notifications[id]?.commentId
        InboxDetailUI.shared.jumped = false
        focusedCommentId = workspace.notifications[id]?.commentId
        focusedUpdateId = workspace.notifications[id]?.projectUpdateId
        if let n = workspace.notifications[id], n.kind == .codingInput, let session = n.data["session_id"]?.string {
            AgentSessionsUI.shared.expanded.insert(session)
            AgentSessionsUI.shared.scrollTarget = session
        }
        workspace.markRead([id])
    }
}

// MARK: Project layouts

enum ProjectLayout: String, CaseIterable, Hashable {
    case list, board, timeline
    var title: String { rawValue.capitalized }
    var symbol: String {
        switch self {
        case .list: "list.bullet"
        case .board: "rectangle.split.3x1"
        case .timeline: "chart.bar.xaxis"
        }
    }
}

/// List, board or timeline, as a compact segmented control.
struct LayoutSwitch: View {
    @Binding var selection: ProjectLayout

    var body: some View {
        HStack(spacing: 2) {
            ForEach(ProjectLayout.allCases, id: \.self) { l in
                Button { selection = l } label: {
                    Image(systemName: l.symbol).font(.system(size: 12, weight: .medium))
                        .foregroundStyle(selection == l ? Color.cText : Color.cText3)
                        .frame(width: 28, height: 24)
                        .background(selection == l ? Color.cPanelRaised : .clear, in: RoundedRectangle(cornerRadius: 5))
                        .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(selection == l ? Color.cBorder : .clear, lineWidth: 1))
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain).help(l.title)
            }
        }
        .padding(2)
        .background(Color.cGroupHeader, in: RoundedRectangle(cornerRadius: 7))
        .padding(.trailing, 6)
    }
}

/// Projects in a column per status; drag a card to another column to change its status.
struct ProjectBoard: View {
    @Environment(AppModel.self) private var app
    let projects: [Project]
    @State private var target: ProjectStatus?
    @State private var scroll = ScrollPosition(edge: .leading)
    @State private var geo = BoardScrollGeometry()

    /// A column with its padding and the gap after it.
    static let columnStep: Double = 280 + 16 + 10

    var body: some View {
        let ws = app.workspace
        let hidden = BoardScroll.hidden(offset: geo.offset, content: geo.content, container: geo.container)
        ScrollView(.horizontal) {
            HStack(alignment: .top, spacing: 10) {
                ForEach(ProjectStatus.allCases, id: \.self) { status in
                    let items = projects.filter { $0.status == status }
                    VStack(alignment: .leading, spacing: 8) {
                        HStack(spacing: 7) {
                            ProjectStatusIcon(status: status, size: 13)
                            Text(status.title).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                            Text("\(items.count)").font(.inter(12.5)).foregroundStyle(Color.cText3)
                        }
                        .padding(.horizontal, 4).frame(height: 30)
                        ScrollView {
                            VStack(spacing: 8) {
                                ForEach(items) { card($0) }
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.bottom, 12)
                        }
                    }
                    .frame(width: 280, alignment: .leading)
                    .padding(8)
                    .background(target == status ? Color.cSelected : Color.cGroupHeader.opacity(0.55), in: RoundedRectangle(cornerRadius: 10))
                    .dropDestination(for: String.self) { ids, _ in
                        for id in ids where ws.projects[id]?.status != status { ws.updateProject(id, ["status": .string(status.rawValue)]) }
                        return !ids.isEmpty
                    } isTargeted: { on in target = on ? status : (target == status ? nil : target) }
                }
            }
            .padding(10)
        }
        // Columns past the window's edge (Completed, Canceled) show that they are there: a fade
        // and a button on each edge that hides some, and a scroll thumb that stays visible (the
        // system's overlay scroll bar, hidden here, only showed while scrolling).
        .scrollPosition($scroll)
        .scrollIndicators(.hidden)
        .onScrollGeometryChange(for: BoardScrollGeometry.self) { g in
            BoardScrollGeometry(offset: g.contentOffset.x, content: g.contentSize.width, container: g.containerSize.width)
        } action: { _, now in
            geo = now
            ProjectBoardScrollUI.shared.hidden = BoardScroll.hidden(offset: now.offset, content: now.content, container: now.container)
        }
        .overlay(alignment: .trailing) { if hidden.trailing { edgeHint(forward: true) } }
        .overlay(alignment: .leading) { if hidden.leading { edgeHint(forward: false) } }
        // Always visible while columns are out of view, unlike the system's overlay scroll bar.
        .overlay(alignment: .bottom) {
            ScrollThumb(offset: geo.offset, content: geo.content, container: geo.container) { x in
                scroll.scrollTo(x: CGFloat(x))
            }
                .padding(.horizontal, 12).padding(.bottom, 3)
        }
        .onChange(of: ProjectBoardScrollUI.shared.steps) { _, _ in step(forward: true) }
    }

    private func step(forward: Bool) {
        let x = BoardScroll.step(offset: geo.offset, content: geo.content, container: geo.container, column: Self.columnStep, forward: forward)
        withAnimation(.easeOut(duration: 0.2)) { scroll.scrollTo(x: x) }
    }

    private func edgeHint(forward: Bool) -> some View {
        // Halfway down, clear of the column heads.
        ZStack {
            EdgeFade(surface: Color.cPanel, edge: forward ? .trailing : .leading)
            Button { step(forward: forward) } label: { RoundFace(glyph: forward ? "chevron-right" : "chevron-left") }
                .buttonStyle(.plain)
                .help(forward ? "Show the next column" : "Show the previous column")
        }
        .frame(width: CGFloat(SharedLook.edgeFadeWidth))
    }

    private func card(_ p: Project) -> some View {
        let ws = app.workspace
        let fraction = ws.progress(of: p.id)
        return Button { app.go(.project(p.id)) } label: {
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 8) {
                    ProjectIcon(project: p, size: 16)
                    Text(p.name).font(.inter(13.5, .medium)).foregroundStyle(Color.cText).lineLimit(2).multilineTextAlignment(.leading)
                    Spacer(minLength: 0)
                }
                HStack(spacing: 8) {
                    Avatar(user: p.leadId.flatMap { ws.users[$0] }, size: 16)
                    if let t = p.targetDate.flatMap({ RelativeDate.dayFormatter.date(from: $0) }) {
                        Label(DateText.short(t), systemImage: "calendar").font(.inter(12)).foregroundStyle(Color.cText2).labelStyle(.titleAndIcon)
                    }
                    Spacer(minLength: 0)
                    ProgressRing(fraction: fraction, color: Color(hexString: p.color))
                    Text("\(Int((fraction * 100).rounded()))%").font(.inter(12)).foregroundStyle(Color.cText2).monospacedDigit()
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .draggable(p.id)
        .contextMenu {
            Menu("Status") { ProjectStatusMenuItems(ids: [p.id]) }
        }
    }
}

/// What the project board's scroll view reports, for its edge hints.
struct BoardScrollGeometry: Equatable {
    var offset = 0.0
    var content = 0.0
    var container = 0.0
}

/// The project board's edges for automation (`ll board`), and a way to press its next-column button.
@MainActor @Observable
final class ProjectBoardScrollUI {
    static let shared = ProjectBoardScrollUI()
    var hidden: (leading: Bool, trailing: Bool) = (false, false)
    var steps = 0
}

// The timeline layout (VIEW-28..31) lives in ProjectTimeline.swift.
