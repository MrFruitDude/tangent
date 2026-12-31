import CoreGraphics
import Foundation
import TangentKit

/// Everything a list row needs, precomputed once per data change so drawing is pure geometry.
struct IssueRowModel: Equatable {
    var id: String
    var identifier: String
    var title: String
    var stateType: StateType
    var stateProgress: Double
    var stateColor: String
    var priority: Priority
    var labels: [(name: String, color: String, tip: String?)]
    var assigneeInitials: String?
    var assigneeColor: String?
    /// Their uploaded picture (PREF-14), drawn instead of the initials once loaded.
    var assigneeAvatar: String?
    /// The agent it is delegated to, drawn beside the assignee.
    var delegate: Author?
    var date: String
    var updated: String
    var due: String?
    var overdue = false
    /// Late (red), soon (orange) or plain; and "Due in 3 days" for the badge's tooltip.
    var dueTone: DueBadge.Tone = .normal
    var dueTooltip: String?
    /// The SLA icon (`Workspace+Rules.swift`): its risk colour, how much of the window passed,
    /// and the short time left ("3d", "Breached").
    var slaStatus: SLAStatus?
    var slaElapsed: Double = 0
    var slaText: String?
    var estimate: Int?
    /// The estimate as the team's scale reads it ("3", or "M" on T-shirt sizes).
    var estimateText: String?
    var subIssueCount: Int
    /// Display fields added with filter v2: project (name, colour), cycle, milestone, link and PR counts.
    var project: (name: String, color: String)?
    var cycle: String?
    var milestone: String?
    /// The latest release the issue is in (Releases.swift).
    var release: String?
    var links = 0
    var pullRequests = 0
    /// The linked Sentry issue the Sentry indicator opens (INT-45).
    var sentryURL: String?
    /// Nesting depth under a parent in the same group (`DisplayOptions.nestSubIssues`).
    var depth = 0
    /// An open issue blocks it (red flag), or it blocks an open issue (orange flag).
    var blocked = false
    var blocking = false
    /// Search: where the query matches the title (UTF-16 ranges), and a matching line of the
    /// description or a comment when the title alone doesn't show why it matched.
    var titleHighlights: [NSRange] = []
    var snippet: (text: String, ranges: [NSRange])?

    static func == (a: IssueRowModel, b: IssueRowModel) -> Bool {
        a.id == b.id && a.identifier == b.identifier && a.title == b.title && a.stateType == b.stateType
            && a.stateProgress == b.stateProgress && a.stateColor == b.stateColor && a.priority == b.priority
            && a.labels.map(\.name) == b.labels.map(\.name) && a.labels.map(\.tip) == b.labels.map(\.tip) && a.assigneeInitials == b.assigneeInitials && a.assigneeAvatar == b.assigneeAvatar && a.delegate == b.delegate && a.date == b.date
            && a.updated == b.updated && a.due == b.due && a.overdue == b.overdue && a.estimate == b.estimate
            && a.dueTone == b.dueTone && a.dueTooltip == b.dueTooltip && a.estimateText == b.estimateText
            && a.slaStatus == b.slaStatus && a.slaText == b.slaText && a.slaElapsed == b.slaElapsed
            && a.subIssueCount == b.subIssueCount && a.project?.name == b.project?.name && a.project?.color == b.project?.color
            && a.cycle == b.cycle && a.milestone == b.milestone && a.release == b.release && a.links == b.links && a.pullRequests == b.pullRequests && a.sentryURL == b.sentryURL && a.depth == b.depth
            && a.blocked == b.blocked && a.blocking == b.blocking
            && a.titleHighlights == b.titleHighlights && a.snippet?.text == b.snippet?.text
    }

    @MainActor
    init(issue: Issue, in ws: Workspace) {
        id = issue.id
        identifier = ws.identifier(issue)
        title = issue.title
        let state = ws.states[issue.stateId]
        stateType = state?.type ?? .backlog
        stateProgress = state?.progress ?? 0
        stateColor = state?.color ?? "#8A8F98"
        priority = issue.priority
        labels = issue.labelIds.compactMap { ws.labels[$0] }.map { ($0.name, $0.color, ws.labelTooltip($0.id)) }
        let assignee = issue.assigneeId.flatMap { ws.users[$0] }
        assigneeInitials = assignee?.initials
        assigneeColor = assignee?.color
        assigneeAvatar = assignee?.avatarUrl
        delegate = ws.delegate(of: issue)
        date = DateText.short(issue.createdAt)
        updated = DateText.short(issue.updatedAt)
        if let d = issue.dueDate, let day = RelativeDate.dayFormatter.date(from: String(d.prefix(10))) {
            due = DateText.short(day)
            let badge = ws.dueBadge(issue)
            dueTone = badge?.tone ?? .normal
            dueTooltip = badge?.tooltip
            overdue = dueTone == .late
        }
        if issue.slaBreachesAt != nil {
            slaStatus = ws.slaStatus(issue)
            slaElapsed = (ws.slaElapsed(issue) * 8).rounded() / 8
            slaText = ws.slaShortText(issue)
        }
        estimate = issue.estimate
        estimateText = ws.estimateLabel(issue)
        subIssueCount = 0
        project = issue.projectId.flatMap { ws.projects[$0] }.map { ($0.name, $0.color) }
        cycle = issue.cycleId.flatMap { ws.cycles[$0] }?.displayName
        milestone = issue.milestoneId.flatMap { ws.milestones[$0] }?.name
        release = ws.releaseChip(issue.id)
        let counts = ws.attachmentCounts(issue.id)
        links = counts.links
        pullRequests = counts.pullRequests
        sentryURL = ws.sentryLink(issue.id)
        let flags = ws.relationFlags
        blocked = flags.blocked.contains(issue.id)
        blocking = flags.blocking.contains(issue.id)
    }

    /// The flag drawn before the title: blocked wins over blocking.
    var flagColor: String? { blocked ? RelationFlagColor.blocked : blocking ? RelationFlagColor.blocking : nil }
}

/// The icon at the leading edge of a group header, by what the list is grouped by.
enum GroupIcon: Equatable {
    case state(StateType, progress: Double, color: String)
    case priority(Priority)
    case user(initials: String, color: String)
    case unassigned
    case dot(String)
    /// A milestone: an outlined diamond.
    case diamond
    case none
}

struct GroupRowModel: Equatable {
    var id: String
    var name: String
    var count: Int
    var icon: GroupIcon
    /// Colour of the faint wash at the band's leading edge.
    var tint: String?
    var collapsed = false
    /// Summed estimate of the group's issues; nil when none of their teams uses estimates.
    var points: Int?
    /// Show `points` instead of `count` (the view's `groupShowsEstimate`, switched by clicking).
    var showPoints = false

    /// What the header shows after the name.
    var countText: String { showPoints && points != nil ? "\(points!)" : String(count) }
    /// Hovering the count compares both: "4 issues · 13 points".
    var tooltip: String {
        let issues = count == 1 ? "1 issue" : "\(count) issues"
        guard let points else { return issues }
        return "\(issues) · \(points == 1 ? "1 point" : "\(points) points")"
    }

    @MainActor
    init(section: IssueSection, in ws: Workspace, collapsed: Bool = false, showPoints: Bool = false) {
        id = section.id
        name = section.title
        count = section.issues.count
        self.collapsed = collapsed
        points = ws.usesEstimates(section.issues) ? ws.estimateTotal(section.issues) : nil
        self.showPoints = showPoints
        switch section.value {
        case .state:
            let s = section.state
            icon = .state(s?.type ?? .backlog, progress: s?.progress ?? 0, color: s?.color ?? "#8A8F98")
            tint = s?.color
        case .priority(let p): icon = .priority(p)
        case .assignee(let id):
            if let u = id.flatMap({ ws.users[$0] }) { icon = .user(initials: u.initials, color: u.color) } else { icon = .unassigned }
        case .label(let id): icon = id == nil ? .none : .dot(section.color ?? "#8A8F98"); tint = section.color
        case .team: icon = .dot(section.color ?? "#8A8F98")
        case .project(let id): icon = id == nil ? .none : .dot(section.color ?? "#8A8F98"); tint = section.color
        case .milestone(let id): icon = id == nil ? .none : .diamond
        case .release(let id): icon = id == nil ? .none : .dot(section.color ?? "#8A8F98")
        case .focus(let b):
            switch b {
            case .urgent: icon = .priority(.urgent)
            case .sla: icon = .dot(SLAStatus.highRisk.color)
            case .started: icon = .state(.started, progress: 0.5, color: "#F2C94C")
            case .triage: icon = .state(.triage, progress: 0, color: "#F2994A")
            case .todo: icon = .state(.unstarted, progress: 0, color: "#8A8F98")
            case .backlog: icon = .state(.backlog, progress: 0, color: "#8A8F98")
            case .closed: icon = .state(.completed, progress: 1, color: "#6E79D6")
            case .blocked: icon = .dot("#EB5757")
            case .cycle: icon = .dot("#6E79D6")
            }
        case .sla(let st): icon = st.map { .dot($0.color) } ?? .none; tint = st?.color
        case .customer(let id): icon = id == nil ? .none : .dot("#95A2B3")
        case .parent, .cycle, .all: icon = .none
        }
    }
}

/// Which properties rows draw, from the view's display options.
struct RowFields: Equatable {
    var priority = true, identifier = true, status = true, labels = true, assignee = true
    var due = false, estimate = false, created = true, updated = false
    var project = false, cycle = false, milestone = false, links = false, pullRequests = false, release = false, sentry = false

    init() {}
    init(_ d: DisplayOptions) {
        priority = d.shows(.priority); identifier = d.shows(.identifier); status = d.shows(.status)
        labels = d.shows(.labels); assignee = d.shows(.assignee); due = d.shows(.dueDate)
        estimate = d.shows(.estimate); created = d.shows(.created); updated = d.shows(.updated)
        project = d.shows(.project); cycle = d.shows(.cycle); milestone = d.shows(.milestone)
        links = d.shows(.links); pullRequests = d.shows(.pullRequests); release = d.shows(.release); sentry = d.shows(.sentry)
    }
}

/// Resolved colours for one appearance, so drawing never touches dynamic colours.
struct RowPalette {
    var text: CGColor
    var text2: CGColor
    var text3: CGColor
    var faint: CGColor
    var border: CGColor
    var panel: CGColor
    var hover: CGColor
    var selected: CGColor
    var groupHeader: CGColor
    var accent: CGColor
    var chevron: CGColor? = nil
    /// Sub-group (swimlane) bands: lighter than group bands (`Tokens.subgroupHeader`).
    var subgroupHeader: CGColor? = nil
}

/// Desktop list geometry, in points:
/// a 24pt leading gutter (collapse chevron / hover checkbox), priority centred at 48,
/// identifier at 66 (tabular figures), status 10pt after the widest identifier, title 9pt
/// after the status; trailing labels, assignee and date with a 24pt trailing margin.
enum RowMetrics {
    static let gutter: CGFloat = 24
    static let iconCenter: CGFloat = 48      // priority icon (rows) and status icon (group bands) share this centre
    static let identifierX: CGFloat = 66
    static let afterIdentifier: CGFloat = 10
    static let afterStatus: CGFloat = 9
    static let gap: CGFloat = 8
    static let trailing: CGFloat = 24
    static let bandInset: CGFloat = 8
    static let bandRadius: CGFloat = 6
    static let addButtonWidth: CGFloat = 40
    static let nestIndent: CGFloat = 22      // per level of a nested sub-issue  // hit area of the "+" at the band's trailing edge
}

@MainActor
enum RowRenderer {
    /// The Sentry indicator's tooltip; a click inside the rect that carries it opens Sentry.
    static let sentryTip = "Open in Sentry"
    /// Row fonts follow my font size (PREF-06); made once per size.
    private static var fonts: (scale: CGFloat, made: [String: PlatformFont]) = (0, [:])
    private static func font(_ key: String, _ make: () -> PlatformFont) -> PlatformFont {
        if fonts.scale != AccountRuntime.fontScale { fonts = (AccountRuntime.fontScale, [:]) }
        if let f = fonts.made[key] { return f }
        let f = make()
        fonts.made[key] = f
        return f
    }
    static var titleFont: PlatformFont { font("titleFont") { Typeface.platform(13, .medium) } }
    static var identifierFont: PlatformFont { font("identifierFont") { Typeface.tabular(Typeface.platform(13, .regular)) } }
    static var metaFont: PlatformFont { font("metaFont") { Typeface.platform(12.5, .regular) } }
    static var chipFont: PlatformFont { font("chipFont") { Typeface.platform(12, .regular) } }
    static var groupFont: PlatformFont { font("groupFont") { Typeface.platform(13, .medium) } }
    static var compactTitleFont: PlatformFont { font("compactTitleFont") { Typeface.platform(15, .medium) } }
    static var compactMetaFont: PlatformFont { font("compactMetaFont") { Typeface.platform(13, .regular) } }
    static var compactGroupFont: PlatformFont { font("compactGroupFont") { Typeface.platform(14, .medium) } }

    enum Highlight { case none, hover, selected }

    /// Text in rows is drawn the way a browser draws `-webkit-font-smoothing: antialiased`:
    /// no stem darkening, so Inter keeps its intended weight instead of rendering heavy.
    static func prepare(_ ctx: CGContext) {
        ctx.setAllowsFontSmoothing(false)
        ctx.setShouldSmoothFonts(false)
        ctx.setAllowsAntialiasing(true)
        ctx.setShouldAntialias(true)
    }

    /// Draws an issue row: priority, identifier, status, title … labels, assignee, date.
    /// Returns where each label chip was drawn, with its hover text.
    @discardableResult
    static func drawIssue(_ ctx: CGContext, bounds: CGRect, model: IssueRowModel, palette p: RowPalette,
                          highlight: Highlight, identifierWidth: CGFloat, compact: Bool, fields f: RowFields = RowFields(),
                          property: ((IssueProperty, CGRect) -> Void)? = nil) -> [(CGRect, String)] {
        prepare(ctx)
        if compact {
            drawCompactIssue(ctx, bounds: bounds, model: model, palette: p, highlight: highlight)
            return []
        }
        var labelTips: [(CGRect, String)] = []
        // Hover, focus and selection fill the row inset like the group bands (8 pt in, radius 6),
        // with no accent edge (round 2).
        if highlight != .none { fillHighlight(ctx, bounds: bounds, color: highlight == .hover ? p.hover : p.selected) }
        let midY = bounds.midY
        let urgent = CGColor(srgbRed: 0.96, green: 0.45, blue: 0.2, alpha: 1)

        if f.priority {
            property?(.priority, CGRect(x: RowMetrics.iconCenter - 11, y: midY - 18, width: 22, height: 36))
            IconDrawing.priority(ctx, in: CGRect(x: RowMetrics.iconCenter - 8, y: midY - 8, width: 16, height: 16), priority: model.priority,
                                 color: p.text2, faint: p.faint, urgent: urgent, background: p.panel)
        }
        var x = RowMetrics.identifierX
        if model.depth > 0 {
            // A sub-issue nested under its parent: indent and draw a faint elbow from the parent's column.
            let indent = CGFloat(model.depth) * RowMetrics.nestIndent
            let elbowX = x + indent - RowMetrics.nestIndent + 6
            ctx.saveGState()
            ctx.setStrokeColor(p.faint)
            ctx.setLineWidth(1)
            ctx.move(to: CGPoint(x: elbowX, y: bounds.minY))
            ctx.addLine(to: CGPoint(x: elbowX, y: midY - 4))
            ctx.addQuadCurve(to: CGPoint(x: elbowX + 4, y: midY), control: CGPoint(x: elbowX, y: midY))
            ctx.addLine(to: CGPoint(x: elbowX + 10, y: midY))
            ctx.strokePath()
            ctx.restoreGState()
            x += indent
        }
        if f.identifier {
            TextDrawing.draw(ctx, model.identifier, font: identifierFont, color: p.text2, in: CGRect(x: x, y: bounds.minY, width: identifierWidth, height: bounds.height))
            x += identifierWidth + RowMetrics.afterIdentifier
        }
        if f.status {
            property?(.status, CGRect(x: x - 4, y: midY - 18, width: 22, height: 36))
            IconDrawing.status(ctx, in: CGRect(x: x, y: midY - 7, width: 14, height: 14), type: model.stateType, progress: model.stateProgress,
                               color: cg(model.stateColor), background: highlight == .none ? p.panel : (highlight == .hover ? p.hover : p.selected))
            x += 14 + RowMetrics.afterStatus
        }

        // Trailing edge: date, assignee, estimate, due date, then label chips while there's room for the title.
        var right = bounds.maxX - RowMetrics.trailing
        // Updated sits outermost, created inside it, when both are shown.
        for date in [f.updated ? "Updated " + model.updated : nil, f.created ? (f.updated ? "Created " : "") + model.date : nil].compactMap({ $0 }) {
            let dw = TextDrawing.width(date, font: metaFont)
            TextDrawing.draw(ctx, date, font: metaFont, color: p.text2, in: CGRect(x: right - dw, y: bounds.minY, width: dw + 1, height: bounds.height))
            right -= dw + 12
        }
        if f.assignee {
            property?(.assignee, CGRect(x: right - 21, y: midY - 18, width: 25, height: 36))
            drawAssignee(ctx, in: CGRect(x: right - 17, y: midY - 8.5, width: 17, height: 17), model: model, palette: p)
            right -= 17
            if let agent = model.delegate {
                let face = CGRect(x: right - 4 - 17, y: midY - 8.5, width: 17, height: 17)
                IconDrawing.agent(ctx, in: face, color: agent.color, look: agent.avatar)
                labelTips.append((face, "Delegated to \(agent.signature)"))
                right -= 4 + 17
            }
            right -= 10
        }
        if f.estimate, let text = model.estimateText {
            let w = TextDrawing.width(text, font: chipFont)
            property?(.estimate, CGRect(x: right - w - 4, y: midY - 16, width: w + 8, height: 32))
            TextDrawing.draw(ctx, text, font: chipFont, color: p.text2, in: CGRect(x: right - w, y: bounds.minY, width: w + 1, height: bounds.height))
            right -= w + 12
        }
        if f.due, let due = model.due {
            let w = TextDrawing.width(due, font: chipFont).rounded(.up) + 18
            let chip = CGRect(x: right - w, y: midY - 11, width: w, height: 22)
            property?(.dueDate, chip)
            // Late: red, due within a week: orange (text and a tinted outline).
            let tone = DueColors.hex(model.dueTone).map(cg)
            ctx.saveGState()
            ctx.setStrokeColor(tone?.copy(alpha: 0.45) ?? p.border)
            ctx.setLineWidth(1)
            ctx.addPath(CGPath(roundedRect: chip.insetBy(dx: 0.5, dy: 0.5), cornerWidth: 10.5, cornerHeight: 10.5, transform: nil))
            ctx.strokePath()
            ctx.restoreGState()
            TextDrawing.draw(ctx, due, font: chipFont, color: tone ?? p.text2,
                             in: CGRect(x: chip.minX + 9, y: bounds.minY, width: w - 17, height: bounds.height))
            right -= w + 4
        }

        // The SLA: a ring that fills as the window passes, coloured by risk, and the time left.
        if let st = model.slaStatus, let text = model.slaText {
            let tw = TextDrawing.width(text, font: chipFont).rounded(.up)
            let w = 8 + 12 + 5 + tw + 9
            let chip = CGRect(x: right - w, y: midY - 11, width: w, height: 22)
            let color = cg(st.color)
            ctx.saveGState()
            ctx.setStrokeColor(color.copy(alpha: 0.45) ?? p.border)
            ctx.setLineWidth(1)
            ctx.addPath(CGPath(roundedRect: chip.insetBy(dx: 0.5, dy: 0.5), cornerWidth: 10.5, cornerHeight: 10.5, transform: nil))
            ctx.strokePath()
            let ring = CGRect(x: chip.minX + 8, y: midY - 6, width: 12, height: 12)
            ctx.setStrokeColor(color)
            ctx.setLineWidth(1.4)
            ctx.strokeEllipse(in: ring.insetBy(dx: 0.7, dy: 0.7))
            let f = st == .achieved || st == .failed || st == .breached ? 1 : model.slaElapsed
            if f > 0 {
                let c = CGPoint(x: ring.midX, y: ring.midY)
                ctx.setFillColor(color)
                ctx.move(to: c)
                // Flipped context: clockwise from twelve o'clock.
                ctx.addArc(center: c, radius: 3.6, startAngle: -.pi / 2, endAngle: -.pi / 2 + 2 * .pi * CGFloat(f), clockwise: false)
                ctx.closePath()
                ctx.fillPath()
            }
            ctx.restoreGState()
            TextDrawing.draw(ctx, text, font: chipFont, color: st == .lowRisk ? p.text2 : color, in: CGRect(x: ring.maxX + 5, y: bounds.minY, width: tw + 1, height: bounds.height))
            right -= w + 4
        }

        // The Sentry indicator (INT-45): an outlined chip with a pulse line; clicking it opens the
        // Sentry issue (its rect goes out with the tooltips, `sentryTip`).
        if f.sentry, model.sentryURL != nil, right - 26 > x + 220 {
            let r = CGRect(x: right - 26, y: midY - 11, width: 26, height: 22)
            ctx.saveGState()
            ctx.setStrokeColor(p.border)
            ctx.setLineWidth(1)
            ctx.addPath(CGPath(roundedRect: r.insetBy(dx: 0.5, dy: 0.5), cornerWidth: 10.5, cornerHeight: 10.5, transform: nil))
            ctx.strokePath()
            IconDrawing.pulse(ctx, in: CGRect(x: r.midX - 6.5, y: midY - 6.5, width: 13, height: 13), color: cg("#8D63C9"))
            ctx.restoreGState()
            labelTips.append((r, sentryTip))
            right -= 26 + 4
        }

        // Project, cycle, milestone, links and pull requests, as outlined chips.
        func chip(_ text: String, dot: String? = nil, field: IssueProperty? = nil) {
            let tw = TextDrawing.width(text, font: chipFont).rounded(.up)
            let w = (dot == nil ? 9 : 20) + tw + 9
            guard right - w > x + 220 else { return }
            let r = CGRect(x: right - w, y: midY - 11, width: w, height: 22)
            if let field { property?(field, r) }
            ctx.saveGState()
            ctx.setStrokeColor(p.border)
            ctx.setLineWidth(1)
            ctx.addPath(CGPath(roundedRect: r.insetBy(dx: 0.5, dy: 0.5), cornerWidth: 10.5, cornerHeight: 10.5, transform: nil))
            ctx.strokePath()
            if let dot {
                ctx.setFillColor(cg(dot))
                ctx.fillEllipse(in: CGRect(x: r.minX + 8, y: midY - 3.5, width: 7, height: 7))
            }
            ctx.restoreGState()
            TextDrawing.draw(ctx, text, font: chipFont, color: p.text2, in: CGRect(x: r.minX + (dot == nil ? 9 : 20), y: bounds.minY, width: tw + 1, height: bounds.height))
            right -= w + 4
        }
        if f.pullRequests, model.pullRequests > 0 { chip(model.pullRequests == 1 ? "1 PR" : "\(model.pullRequests) PRs") }
        if f.links, model.links > 0 { chip(model.links == 1 ? "1 link" : "\(model.links) links") }
        if f.release, let r = model.release { chip(r, dot: "#3E9B6B") }
        if f.milestone, let m = model.milestone { chip("◇ " + m, field: .milestone) }
        if f.cycle, let c = model.cycle { chip(c, field: .cycle) }
        if f.project, let pr = model.project { chip(pr.name, dot: pr.color, field: .project) }

        let titleMin: CGFloat = 220
        for label in (f.labels ? model.labels : []).reversed() {
            let tw = TextDrawing.width(label.name, font: chipFont).rounded(.up)
            let w = 8 + 6 + 6 + tw + 9
            guard right - w > x + titleMin else { break }
            let chip = CGRect(x: right - w, y: midY - 11, width: w, height: 22)
            property?(.labels, chip)
            if let tip = label.tip { labelTips.append((chip, tip)) }
            ctx.saveGState()
            ctx.setStrokeColor(p.border)
            ctx.setLineWidth(1)
            ctx.addPath(CGPath(roundedRect: chip.insetBy(dx: 0.5, dy: 0.5), cornerWidth: 10.5, cornerHeight: 10.5, transform: nil))
            ctx.strokePath()
            ctx.setFillColor(cg(label.color))
            ctx.fillEllipse(in: CGRect(x: chip.minX + 8, y: midY - 3.5, width: 7, height: 7))
            ctx.restoreGState()
            TextDrawing.draw(ctx, label.name, font: chipFont, color: p.text2, in: CGRect(x: chip.minX + 8 + 7 + 5, y: bounds.minY, width: tw + 1, height: bounds.height))
            right -= w + 4
        }

        if let flag = model.flagColor {
            IconDrawing.flag(ctx, in: CGRect(x: x, y: midY - 6.5, width: 13, height: 13), color: cg(flag))
            x += 13 + 7
        }
        drawTitle(ctx, model, font: titleFont, palette: p, in: CGRect(x: x, y: bounds.minY, width: max(0, right - 12 - x), height: bounds.height))
        return labelTips
    }

    /// Phone row: status, title and identifier, overlapping label dots, assignee.
    private static func drawCompactIssue(_ ctx: CGContext, bounds: CGRect, model: IssueRowModel, palette p: RowPalette, highlight: Highlight) {
        switch highlight {
        case .hover: ctx.setFillColor(p.hover); ctx.fill(bounds)
        case .selected: ctx.setFillColor(p.selected); ctx.fill(bounds)
        case .none: break
        }
        let midY = bounds.midY
        var x = bounds.minX + 16 + CGFloat(model.depth) * 18  // nested sub-issues sit indented under their parent
        IconDrawing.status(ctx, in: CGRect(x: x, y: midY - 8, width: 16, height: 16), type: model.stateType, progress: model.stateProgress,
                           color: cg(model.stateColor), background: p.panel)
        x += 16 + 12
        var right = bounds.maxX - 16
        drawAssignee(ctx, in: CGRect(x: right - 20, y: midY - 10, width: 20, height: 20), model: model, palette: p)
        right -= 20
        if let agent = model.delegate {
            IconDrawing.agent(ctx, in: CGRect(x: right - 5 - 20, y: midY - 10, width: 20, height: 20), color: agent.color, look: agent.avatar)
            right -= 5 + 20
        }
        right -= 10
        if !model.labels.isEmpty {
            let shown = model.labels.prefix(3)
            for (i, label) in shown.enumerated().reversed() {
                let dot = CGRect(x: right - 9 - CGFloat(i) * 6, y: midY - 4.5, width: 9, height: 9)
                ctx.setFillColor(p.panel)
                ctx.fillEllipse(in: dot.insetBy(dx: -1.5, dy: -1.5))
                ctx.setFillColor(cg(label.color))
                ctx.fillEllipse(in: dot)
            }
            right -= 9 + CGFloat(shown.count - 1) * 6 + 10
        }
        if let flag = model.flagColor {
            IconDrawing.flag(ctx, in: CGRect(x: x, y: midY - 7, width: 14, height: 14), color: cg(flag))
            x += 14 + 8
        }
        let iw = TextDrawing.width(model.identifier, font: compactMetaFont)
        let avail = max(0, right - x)
        let used = TextDrawing.draw(ctx, model.title, font: compactTitleFont, color: p.text, in: CGRect(x: x, y: bounds.minY, width: max(0, avail - iw - 8), height: bounds.height))
        TextDrawing.draw(ctx, model.identifier, font: compactMetaFont, color: p.text3, in: CGRect(x: x + used + 8, y: bounds.minY, width: iw + 1, height: bounds.height))
    }

    private static func drawAssignee(_ ctx: CGContext, in rect: CGRect, model: IssueRowModel, palette p: RowPalette) {
        if let url = model.assigneeAvatar, let image = MediaCache.shared.image(url) {
            IconDrawing.picture(ctx, in: rect, image: image)
        } else if let initials = model.assigneeInitials, let color = model.assigneeColor {
            IconDrawing.avatar(ctx, in: rect, initials: initials, color: cg(color))
        } else {
            IconDrawing.unassigned(ctx, in: rect, color: p.text3)
        }
    }

    /// A row's hover or selection fill: inset from the panel's edges like a group band.
    static func fillHighlight(_ ctx: CGContext, bounds: CGRect, color: CGColor) {
        let r = bounds.insetBy(dx: RowMetrics.bandInset, dy: 0)
        ctx.saveGState()
        ctx.addPath(CGPath(roundedRect: r, cornerWidth: RowMetrics.bandRadius, cornerHeight: RowMetrics.bandRadius, transform: nil))
        ctx.setFillColor(color)
        ctx.fillPath()
        ctx.restoreGState()
    }

    /// Group header. Desktop: an inset rounded band with a collapse chevron, in the neutral band
    /// grey (no status tint since round 2). Phone: a flat full-width bar.
    static func drawGroup(_ ctx: CGContext, bounds: CGRect, model: GroupRowModel, palette p: RowPalette, compact: Bool) {
        prepare(ctx)
        // Group rows float over scrolled content, so always paint the full row first.
        ctx.setFillColor(compact ? p.groupHeader : p.panel)
        ctx.fill(bounds)
        let midY = bounds.midY
        if compact {
            var x = bounds.minX + 16
            if drawGroupIcon(ctx, in: CGRect(x: x, y: midY - 7, width: 14, height: 14), model.icon, palette: p, background: p.groupHeader) { x += 14 + 10 }
            let w = TextDrawing.draw(ctx, model.name, font: compactGroupFont, color: p.text, in: CGRect(x: x, y: bounds.minY, width: 300, height: bounds.height))
            TextDrawing.draw(ctx, model.showPoints && model.points != nil ? "\(model.countText) pts" : model.countText, font: compactMetaFont, color: p.text3,
                             in: CGRect(x: x + w + 8, y: bounds.minY, width: 80, height: bounds.height))
            drawPlus(ctx, at: CGPoint(x: bounds.maxX - 28, y: midY), color: p.text3)
            return
        }
        let band = CGRect(x: bounds.minX + RowMetrics.bandInset, y: midY - Tokens.groupBandHeight / 2,
                          width: bounds.width - RowMetrics.bandInset * 2, height: Tokens.groupBandHeight)
        let path = CGPath(roundedRect: band, cornerWidth: RowMetrics.bandRadius, cornerHeight: RowMetrics.bandRadius, transform: nil)
        ctx.saveGState()
        ctx.addPath(path)
        ctx.clip()
        ctx.setFillColor(p.groupHeader)
        ctx.fill(band)
        ctx.restoreGState()

        // Collapse chevron, centred in the leading gutter.
        ctx.saveGState()
        ctx.setFillColor(p.chevron ?? p.text3)
        let c = CGPoint(x: RowMetrics.gutter + 1, y: midY)
        if model.collapsed {
            ctx.move(to: CGPoint(x: c.x - 2, y: c.y - 3.5)); ctx.addLine(to: CGPoint(x: c.x + 2.5, y: c.y)); ctx.addLine(to: CGPoint(x: c.x - 2, y: c.y + 3.5))
        } else {
            ctx.move(to: CGPoint(x: c.x - 3.5, y: c.y - 2)); ctx.addLine(to: CGPoint(x: c.x + 3.5, y: c.y - 2)); ctx.addLine(to: CGPoint(x: c.x, y: c.y + 2.5))
        }
        ctx.closePath()
        ctx.fillPath()
        ctx.restoreGState()

        let hasIcon = drawGroupIcon(ctx, in: CGRect(x: RowMetrics.iconCenter - 7, y: midY - 7, width: 14, height: 14), model.icon, palette: p, background: p.groupHeader)
        let x = hasIcon ? RowMetrics.iconCenter + 7 + RowMetrics.gap + 1 : RowMetrics.iconCenter - 7
        let w = TextDrawing.draw(ctx, model.name, font: groupFont, color: p.text, in: CGRect(x: x, y: bounds.minY, width: 300, height: bounds.height))
        drawCount(ctx, model: model, at: x + w + 8, bounds: bounds, palette: p)
        if !model.id.hasPrefix("activity/") { drawPlus(ctx, at: CGPoint(x: band.maxX - 20, y: midY), color: p.text3) }
    }

    /// The group's count, or its points behind a small estimate triangle.
    private static func drawCount(_ ctx: CGContext, model: GroupRowModel, at x: CGFloat, bounds: CGRect, palette p: RowPalette) {
        var x = x
        if model.showPoints, model.points != nil {
            let t = CGRect(x: x, y: bounds.midY - 4.5, width: 9, height: 8)
            ctx.saveGState()
            ctx.setStrokeColor(p.text3); ctx.setLineWidth(1.2); ctx.setLineJoin(.round)
            ctx.move(to: CGPoint(x: t.midX, y: t.minY)); ctx.addLine(to: CGPoint(x: t.maxX, y: t.maxY)); ctx.addLine(to: CGPoint(x: t.minX, y: t.maxY)); ctx.closePath()
            ctx.strokePath()
            ctx.restoreGState()
            x += 9 + 5
        }
        TextDrawing.draw(ctx, model.countText, font: identifierFont, color: p.text2, in: CGRect(x: x, y: bounds.minY, width: 80, height: bounds.height))
    }

    /// Where the desktop group header draws its count: clicking it switches count and points.
    static func groupCountRect(bounds: CGRect, model: GroupRowModel) -> CGRect {
        let hasIcon = model.icon != .none
        let x = hasIcon ? RowMetrics.iconCenter + 7 + RowMetrics.gap + 1 : RowMetrics.iconCenter - 7
        let nameWidth = min(300, TextDrawing.width(model.name, font: groupFont).rounded(.up))
        let countWidth = TextDrawing.width(model.countText, font: identifierFont).rounded(.up) + (model.showPoints && model.points != nil ? 14 : 0)
        return CGRect(x: x + nameWidth + 4, y: bounds.minY, width: countWidth + 10, height: bounds.height)
    }

    /// Where the desktop row draws its due-date chip, for the days-left tooltip.
    static func dueChipRect(bounds: CGRect, model: IssueRowModel, fields f: RowFields) -> CGRect? {
        guard f.due, let due = model.due else { return nil }
        var right = bounds.maxX - RowMetrics.trailing
        if let date = f.updated ? model.updated : (f.created ? model.date : nil) { right -= TextDrawing.width(date, font: metaFont) + 12 }
        if f.assignee { right -= 17 + 10 }
        if f.estimate, let text = model.estimateText { right -= TextDrawing.width(text, font: chipFont) + 12 }
        let w = TextDrawing.width(due, font: chipFont).rounded(.up) + 18
        return CGRect(x: right - w, y: bounds.midY - 11, width: w, height: 22)
    }

    /// Selection checkbox, 14pt, drawn in the row's leading gutter.
    static func drawCheckbox(_ ctx: CGContext, center c: CGPoint, checked: Bool, palette p: RowPalette) {
        let r = CGRect(x: c.x - 7, y: c.y - 7, width: 14, height: 14)
        let path = CGPath(roundedRect: r.insetBy(dx: 0.5, dy: 0.5), cornerWidth: 3.5, cornerHeight: 3.5, transform: nil)
        ctx.saveGState()
        defer { ctx.restoreGState() }
        if checked {
            ctx.setFillColor(p.accent)
            ctx.addPath(path)
            ctx.fillPath()
            ctx.setStrokeColor(CGColor(gray: 1, alpha: 1))
            ctx.setLineWidth(1.6)
            ctx.setLineCap(.round)
            ctx.setLineJoin(.round)
            ctx.move(to: CGPoint(x: r.minX + 3.6, y: r.midY + 0.2))
            ctx.addLine(to: CGPoint(x: r.minX + 6, y: r.midY + 2.6))
            ctx.addLine(to: CGPoint(x: r.maxX - 3.4, y: r.minY + 4.2))
            ctx.strokePath()
        } else {
            ctx.setFillColor(p.panel)
            ctx.addPath(path)
            ctx.fillPath()
            ctx.setStrokeColor(p.text3)
            ctx.setLineWidth(1)
            ctx.addPath(path)
            ctx.strokePath()
        }
    }

    /// Draws a group's leading icon; false when the group has none.
    @discardableResult
    static func drawGroupIcon(_ ctx: CGContext, in r: CGRect, _ icon: GroupIcon, palette p: RowPalette, background: CGColor) -> Bool {
        switch icon {
        case .state(let type, let progress, let color):
            IconDrawing.status(ctx, in: r, type: type, progress: progress, color: cg(color), background: background)
        case .priority(let pr):
            IconDrawing.priority(ctx, in: r.insetBy(dx: -1, dy: -1), priority: pr, color: p.text2, faint: p.faint,
                                 urgent: CGColor(srgbRed: 0.96, green: 0.45, blue: 0.2, alpha: 1), background: background)
        case .user(let initials, let color): IconDrawing.avatar(ctx, in: r.insetBy(dx: -1, dy: -1), initials: initials, color: cg(color))
        case .unassigned: IconDrawing.unassigned(ctx, in: r.insetBy(dx: -1, dy: -1), color: p.text3)
        case .dot(let color):
            ctx.setFillColor(cg(color))
            ctx.fillEllipse(in: r.insetBy(dx: 3, dy: 3))
        case .diamond:
            let d = r.insetBy(dx: 2.5, dy: 2.5)
            ctx.beginPath()
            ctx.move(to: CGPoint(x: d.midX, y: d.minY)); ctx.addLine(to: CGPoint(x: d.maxX, y: d.midY))
            ctx.addLine(to: CGPoint(x: d.midX, y: d.maxY)); ctx.addLine(to: CGPoint(x: d.minX, y: d.midY)); ctx.closePath()
            ctx.setStrokeColor(cg("#8A8F98")); ctx.setLineWidth(1.4); ctx.strokePath()
        case .none: return false
        }
        return true
    }

    private static func drawPlus(_ ctx: CGContext, at p: CGPoint, color: CGColor) {
        ctx.saveGState()
        ctx.setStrokeColor(color)
        ctx.setLineWidth(1.25)
        ctx.setLineCap(.round)
        ctx.move(to: CGPoint(x: p.x - 4.5, y: p.y)); ctx.addLine(to: CGPoint(x: p.x + 4.5, y: p.y))
        ctx.move(to: CGPoint(x: p.x, y: p.y - 4.5)); ctx.addLine(to: CGPoint(x: p.x, y: p.y + 4.5))
        ctx.strokePath()
        ctx.restoreGState()
    }

    private static var colorCache: [String: CGColor] = [:]

    static func cg(_ hex: String) -> CGColor {
        if let c = colorCache[hex] { return c }
        let c = PlatformColor(hexString: hex).cgColor
        colorCache[hex] = c
        return c
    }
}
