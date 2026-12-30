import SwiftUI
import TangentKit

// Estimates and due dates on issues: the detail-pane chips, the E and ⇧D pickers in the
// command menu, and the colours of the due badge. Rules live in TangentKit/Workflow.swift.

enum DueColors {
    /// Late: past the due date.
    static let late = "#E5484D"
    /// Soon: due within a week.
    static let soon = "#E2793B"

    static func hex(_ tone: DueBadge.Tone) -> String? {
        switch tone {
        case .late: late
        case .soon: soon
        case .normal: nil
        }
    }
}

/// Estimate chip in issue detail: the team's scale, plus "No estimate".
struct EstimateMenu: View {
    @Environment(AppModel.self) private var app
    let issue: Issue

    var body: some View {
        let ws = app.workspace
        let options = ws.estimateOptions(for: [issue.id])
        IssuePropertyMenu(.estimate) {
            Button("No estimate") { ws.setEstimate([issue.id], nil) }
            if let options {
                Divider()
                ForEach(options.values, id: \.self) { v in
                    Button(EstimatePalette.title(v, scale: options.scale)) { ws.setEstimate([issue.id], v) }
                }
            }
        } label: {
            Chip {
                Image(systemName: "triangle").font(.system(size: 10))
                Text(ws.estimateLabel(issue, long: true) ?? "Estimate").placeholderInk(ws.estimateLabel(issue, long: true) == nil)
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Estimate (E)")
    }
}

/// Due-date chip in issue detail: a calendar to pick a day, a clear button, and the badge
/// colour and days-left text the list uses.
struct DueDateChip: View {
    @Environment(AppModel.self) private var app
    let issue: Issue
    @State private var open = false

    var body: some View {
        let ws = app.workspace
        let badge = ws.dueBadge(issue)
        let tint = badge.flatMap { DueColors.hex($0.tone) }.map { Color(hexString: $0) }
        #if os(macOS)
        PropertyButton(property: .dueDate, target: .issue(issue.id)) {
            Chip {
                Glyph(name: "calendar-clock", size: 13).foregroundStyle(tint ?? Color.cText2)
                Text(issue.dueDate.flatMap { DueBadge.parseDay($0) }.map(DateText.short) ?? "Due date")
                    .foregroundStyle(tint ?? (issue.dueDate == nil ? Color.cText3 : Color.cText2))
            }
        }
        .help(badge?.tooltip ?? "Set due date (⇧D)")
        #else
        Button { open.toggle() } label: {
            Chip {
                Glyph(name: "calendar-clock", size: 13).foregroundStyle(tint ?? Color.cText2)
                Text(issue.dueDate.flatMap { DueBadge.parseDay($0) }.map(DateText.short) ?? "Due date")
                    .foregroundStyle(tint ?? (issue.dueDate == nil ? Color.cText3 : Color.cText2))
            }
        }
        .buttonStyle(.plain)
        .help(badge?.tooltip ?? "Set due date (⇧D)")
        .panelPopover(isPresented: $open) {
            VStack(alignment: .leading, spacing: 8) {
                DatePicker("", selection: Binding(
                    get: { issue.dueDate.flatMap { DueBadge.parseDay($0) } ?? Date() },
                    set: { ws.setDueDate([issue.id], DueBadge.format($0)) }
                ), displayedComponents: .date)
                .datePickerStyle(.graphical).labelsHidden()
                if issue.dueDate != nil {
                    Button("Remove due date") { ws.setDueDate([issue.id], nil); open = false }.font(.inter(12.5))
                }
            }
            .padding(12)
        }
        #endif
    }
}

// MARK: Command menu

enum EstimatePalette {
    /// "3 points", or "M · 3 points" on T-shirt sizes.
    static func title(_ v: Int, scale: EstimateScale) -> String {
        let points = v == 1 ? "1 point" : "\(v) points"
        return scale == .tshirt ? "\(scale.label(v)) · \(points)" : points
    }
}

extension CommandPalette {
    /// Estimate and due-date commands offered for the selection in the command menu.
    static func workflowCommands(_ app: AppModel, _ targets: [String]) -> [Item] {
        let ws = app.workspace
        var items = [
            Item(id: "estimate", title: "Set estimate…", shortcut: Shortcuts.label("estimate"), icon: sfIcon("triangle")) { app.palette = .estimate(targets); return false },
            Item(id: "due-date", title: "Set due date…", shortcut: Shortcuts.label("due-date"), icon: glyphIcon("calendar-clock")) { app.palette = .dueDate(targets); return false },
        ]
        if targets.contains(where: { ws.issues[$0]?.dueDate != nil }) {
            items.append(Item(id: "remove-due-date", title: "Remove due date", icon: glyphIcon("calendar-clock")) { ws.setDueDate(targets, nil); return true })
        }
        return items
    }

    /// The E picker: the team's scale, or a way to turn estimates on.
    static func estimateItems(_ app: AppModel, _ ids: [String]) -> [Item] {
        let ws = app.workspace
        let current = Set(ids.map { ws.issues[$0]?.estimate ?? -1 })
        guard let options = ws.estimateOptions(for: ids) else {
            let teams = Set(ids.compactMap { ws.issues[$0]?.teamId })
            if teams.count == 1, let team = teams.first {
                return [Item(id: "turn-on", title: "Turn on estimates for \(ws.teams[team]?.name ?? "this team")…", icon: sfIcon("gearshape")) {
                    app.go(.settings(.team(team))); return true
                }]
            }
            return [Item(id: "mixed", title: "These issues' teams use different scales", icon: sfIcon("exclamationmark.triangle")) { true }]
        }
        var items = [Item(id: "none", title: "No estimate", checked: current == [-1], shortcut: "0", icon: sfIcon("triangle")) {
            ws.setEstimate(ids, nil); return true
        }]
        for (i, v) in options.values.enumerated() {
            items.append(Item(id: "e\(v)", title: title(v, options.scale), checked: current == [v], shortcut: i < 9 ? String(i + 1) : nil, icon: sfIcon("triangle.fill")) {
                ws.setEstimate(ids, v); return true
            })
        }
        return items
    }

    /// The ⇧D picker: quick days, anything typed that reads as a date, and removing it.
    static func dueDateItems(_ app: AppModel, _ ids: [String], query: String) -> [Item] {
        let ws = app.workspace
        let cal = Calendar.current
        let today = cal.startOfDay(for: Date())
        func day(_ offset: Int) -> String { DueBadge.format(cal.date(byAdding: .day, value: offset, to: today) ?? today) }
        func item(_ id: String, _ title: String, _ d: String, subtitle: String? = nil) -> Item {
            let label = DueBadge.parseDay(d).map { $0.formatted(.dateTime.weekday(.abbreviated).day().month(.abbreviated)) } ?? d
            return Item(id: id, title: title, subtitle: subtitle ?? label, checked: ids.allSatisfy { ws.issues[$0]?.dueDate == d }, icon: glyphIcon("calendar-clock")) {
                ws.setDueDate(ids, d); return true
            }
        }
        var items: [Item] = []
        // Typed: "2026-12-24", "3", "2w", "in 5 days". The subtitle repeats the query so it ranks first.
        let q = query.trimmingCharacters(in: .whitespaces)
        if !q.isEmpty, let typed = IssueDay.parse(q) {
            items.append(item("typed", "Due \(DueBadge.parseDay(typed).map(DateText.short) ?? typed)", typed, subtitle: q))
        }
        // Friday of this week (or next, from Friday on).
        let weekday = cal.component(.weekday, from: today) // 1 = Sunday
        let toFriday = (6 - weekday + 7) % 7
        #if os(macOS)
        items.append(Item(id: "custom", title: "Custom…", icon: glyphIcon("calendar")) {
            app.customDueDate = true
            return false
        })
        items += [
            item("tomorrow", "Tomorrow", day(1)),
            item("end-of-week", "End of this week", day(toFriday == 0 ? 7 : toFriday)),
            item("one-week", "In one week", day(7)),
        ]
        let teams = Set(ids.compactMap { ws.issues[$0]?.teamId })
        if teams.count == 1, let team = teams.first,
           let next = ws.cycles(team: team).filter({ $0.isUpcoming() }).min(by: { $0.startsAt < $1.startsAt }) {
            let lastDay = ws.cycleDay(next.endsAt.addingTimeInterval(-1), team: team)
            items.append(item("next-cycle", "End of next cycle", lastDay))
        }
        #else
        items += [
            item("today", "Today", day(0)),
            item("tomorrow", "Tomorrow", day(1)),
            item("end-of-week", "End of this week", day(toFriday == 0 ? 7 : toFriday)),
            item("one-week", "In one week", day(7)),
            item("two-weeks", "In two weeks", day(14)),
            item("one-month", "In one month", DueBadge.format(cal.date(byAdding: .month, value: 1, to: today) ?? today)),
        ]
        #endif
        if ids.contains(where: { ws.issues[$0]?.dueDate != nil }) {
            items.append(Item(id: "remove", title: "Remove due date", icon: sfIcon("xmark.circle")) { ws.setDueDate(ids, nil); return true })
        }
        return items
    }

    private static func title(_ v: Int, _ scale: EstimateScale) -> String { EstimatePalette.title(v, scale: scale) }

    static func sfIcon(_ system: String) -> AnyView {
        AnyView(Image(systemName: system).font(.system(size: 13)).foregroundStyle(Color.cText2).frame(width: 16))
    }

    static func glyphIcon(_ name: String) -> AnyView {
        AnyView(Glyph(name: name, size: 14).foregroundStyle(Color.cText2).frame(width: 16))
    }
}

extension AppModel {
    /// Group headers switch between the issue count and the summed estimate (a click on the count).
    func toggleGroupEstimate() { display.groupShowsEstimate.toggle() }
}
