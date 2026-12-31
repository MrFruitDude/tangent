import SwiftUI
import TangentKit

// The filter menu, active-filter chips and the display options panel for issue views.
// Both panels read and write `AppModel.viewFilter` / `AppModel.display`, which are kept per view.

// MARK: - Filter options

/// One pickable value in the filter menu.
struct FilterOption: Identifiable {
    enum Icon { case state(WorkflowState), priority(Priority), user(User?), agent(Author), label(String?), team(Team), glyph(String) }
    var id: String { (value ?? "∅") + "|" + title }
    /// The condition this option sets. Value options toggle into an `in` list; date presets replace the field's condition.
    var value: String?
    var title: String
    var icon: Icon
    var preset: FilterCondition? = nil
}

extension FilterCondition.Field {
    /// Fields the filter menu offers.
    static func menuFields(teamScoped: Bool, customers: Bool = false, salesforce: Bool = false) -> [Self] {
        var f: [Self] = [.status, .priority, .assignee, .delegate, .creator, .label, .project, .projectLabel, .milestone, .cycle, .cycleAdded, .estimate]
        if !teamScoped { f.append(.team) }
        f += [.release, .releasePipeline, .releaseStage]  // ReleaseViews.swift
        f += [.subscriber, .relation, .link, .template, .origin, .source]
        // Customer fields, while customer requests are on (never for guests, CUST-17/22).
        if customers { f += [.customer, .customerCount, .customerImportantCount, .customerTier, .customerStatus, .customerRevenue, .customerSize] }
        // Salesforce case properties, once an issue links a case (SalesforceCases.swift, INT-66).
        if salesforce { f += Self.salesforceCase }
        f += [.dueDate, .createdAt, .updatedAt, .startedAt, .completedAt, .canceledAt]
        return f
    }

    var glyph: String {
        switch self {
        case .status, .statusType: "circle-dot-dashed"
        case .priority: "chart-no-axes-column"
        case .estimate: "diamond"
        case .assignee, .creator: "user-round"
        case .delegate: "hexagon"
        case .label: "tag"
        case .team: "users"
        case .project: "box"
        case .projectLabel: "tag"
        case .cycle: "rotate-ccw"
        case .parent: "layers"
        case .dueDate: "calendar-clock"
        case .createdAt, .updatedAt, .startedAt, .completedAt, .canceledAt: "calendar"
        case .title: "search"
        case .milestone: "diamond"
        case .subscriber: "bell"
        case .relation: "git-compare-arrows"
        case .link: "link"
        case .source: "message-square"
        case .cycleAdded: "calendar-clock"
        case .template: "copy"
        case .origin: "inbox"
        case .customer, .customerCount, .customerImportantCount, .customerTier, .customerStatus, .customerRevenue, .customerSize: "building-2"
        case .release, .releasePipeline, .releaseStage: "git-branch"
        case .salesforceCaseStatus, .salesforceCasePriority, .salesforceCaseOrigin, .salesforceCaseType, .salesforceCaseReason: "message-square"
        }
    }
}

extension AppModel {
    func filterOptions(_ field: FilterCondition.Field) -> [FilterOption] {
        let ws = workspace
        switch field {
        case .statusType:
            // Status types (triage, backlog, …): what a `.statusType` condition matches.
            return ws.statusTypeOptions(team: filter.teamId).map { o in
                FilterOption(value: o.value, title: o.title, icon: o.sample.map { .state($0) } ?? .glyph("circle-dot-dashed"))
            }
        case .status:
            // By name, so one option covers that state in every team.
            let states = filter.teamId.map { ws.teamStates($0) } ?? ws.states.values.sorted { ($0.type.rank, $0.position) < ($1.type.rank, $1.position) }
            var seen = Set<String>()
            return states.filter { seen.insert($0.name).inserted }.map { FilterOption(value: $0.name, title: $0.name, icon: .state($0)) }
        case .estimate:
            let settings = filter.teamId.flatMap { ws.teams[$0]?.estimates }
            let points = settings?.enabled == true ? settings?.values ?? [] :
                Set([0] + EstimateScale.allCases.flatMap { $0.base + $0.extended }).sorted()
            return [FilterOption(value: nil, title: "No estimate", icon: .glyph("diamond"))]
                + points.map { n in
                    let label = settings?.scale.label(n) ?? String(n)
                    return FilterOption(value: String(n), title: label, icon: .glyph("diamond"))
                }
        case .priority:
            return [Priority.urgent, .high, .medium, .low, .none].map { FilterOption(value: String($0.rawValue), title: $0.title, icon: .priority($0)) }
        case .assignee, .creator:
            var out = field == .assignee ? [FilterOption(value: nil, title: "No assignee", icon: .user(nil))] : []
            if let me = ws.me { out.append(FilterOption(value: me.id, title: "Me", icon: .user(me))) }
            out += ws.sortedUsers.filter { $0.id != ws.meId }.map { FilterOption(value: $0.id, title: $0.name, icon: .user($0)) }
            return out
        case .delegate:
            // Installed agents, and people's own that have an issue (AgentDelegates.swift).
            return [FilterOption(value: nil, title: "No delegate", icon: .glyph("hexagon"))]
                + ws.delegatesInUse.map { FilterOption(value: $0.who, title: $0.name, icon: .agent($0)) }
        case .label:
            return [FilterOption(value: nil, title: "No label", icon: .label(nil))]
                // Same-named labels of different teams are one option (they filter as one).
                + ws.sortedLabelsGrouped.filter { ws.canonicalLabel($0.id) == $0.id }
                    .map { FilterOption(value: $0.id, title: ws.labelPath($0), icon: .label($0.color)) }
        case .team:
            // "My teams" resolves for whoever views the list (`FilterValue.myTeams`).
            return [FilterOption(value: FilterValue.myTeams, title: "My teams", icon: .glyph("users"))]
                // Retired teams keep their issues, so they can still be filtered on.
                + ws.allTeamsSorted.filter { $0.deletedAt == nil }.map { FilterOption(value: $0.id, title: $0.name, icon: .team($0)) }
        case .dueDate:
            return [
                FilterOption(title: "Overdue", icon: .glyph("calendar-clock"), preset: FilterCondition(.dueDate, .before, ["P0D"])),
                FilterOption(title: "Due within a week", icon: .glyph("calendar-clock"), preset: FilterCondition(.dueDate, .before, ["P1W"])),
                FilterOption(title: "Due within a month", icon: .glyph("calendar-clock"), preset: FilterCondition(.dueDate, .before, ["P4W"])),
                FilterOption(title: "Has a due date", icon: .glyph("calendar-clock"), preset: FilterCondition(.dueDate, .notEmpty)),
                FilterOption(title: "No due date", icon: .glyph("calendar-clock"), preset: FilterCondition(.dueDate, .empty)),
            ] + dayOptions(field)
        case .createdAt, .updatedAt, .startedAt, .completedAt, .canceledAt:
            return [("Past day", "-P1D"), ("Past week", "-P1W"), ("Past month", "-P4W"), ("Past 3 months", "-P13W")].map {
                FilterOption(title: $0.0, icon: .glyph("calendar"), preset: FilterCondition(field, .after, [$0.1]))
            } + dayOptions(field)
        case .project:
            let list = filter.teamId.map { ws.projects(team: $0) } ?? ws.sortedProjects
            return [FilterOption(value: nil, title: "No project", icon: .glyph("box"))]
                + list.map { FilterOption(value: $0.id, title: $0.name, icon: .label($0.color)) }
        case .cycle:
            let now = Date()
            let list = (filter.teamId.map { ws.cycles(team: $0) } ?? ws.cycles.values.filter { $0.archivedAt == nil })
                .filter { !$0.isPast(at: now) || $0.endsAt > now.addingTimeInterval(-60 * 86_400) }
                .sorted { $0.startsAt > $1.startsAt }
            let multi = filter.teamId == nil && Set(list.map(\.teamId)).count > 1
            return [FilterOption(value: nil, title: "No cycle", icon: .glyph("rotate-ccw"))]
                + list.map { c in
                    let name = multi ? "\(ws.teams[c.teamId]?.key ?? "") \(c.displayName)" : c.displayName
                    return FilterOption(value: c.id, title: c.isActive(at: now) ? name + " (current)" : name, icon: .glyph("rotate-ccw"))
                }
        case .milestone:
            let projects = filter.teamId.map { ws.projects(team: $0) } ?? ws.sortedProjects
            let multi = projects.filter { !ws.milestones(of: $0.id).isEmpty }.count > 1
            return [FilterOption(value: nil, title: "No milestone", icon: .glyph("diamond"))]
                + projects.flatMap { p in
                    ws.milestones(of: p.id).map { m in
                        FilterOption(value: m.id, title: multi ? "\(p.name) · \(m.name)" : m.name, icon: .glyph("diamond"))
                    }
                }
        case .subscriber:
            var out: [FilterOption] = []
            if let me = ws.me { out.append(FilterOption(value: me.id, title: "Me", icon: .user(me))) }
            return out + ws.sortedUsers.filter { $0.id != ws.meId }.map { FilterOption(value: $0.id, title: $0.name, icon: .user($0)) }
        case .relation:
            return [("blocked", "Blocked", "octagon-x"), ("blocking", "Blocking", "flag"),
                    ("related", "Related", "git-compare-arrows"), ("duplicate", "Duplicate", "copy")]
                .map { FilterOption(value: $0.0, title: $0.1, icon: .glyph($0.2)) }
        case .link:
            return [("pull_request", "Pull request", "git-pull-request"), ("link", "Link", "link"), ("file", "File", "paperclip")]
                .map { FilterOption(value: $0.0, title: $0.1, icon: .glyph($0.2)) }
        case .source:
            // Products the issue's external links point into (tickets, threads, alerts).
            return ws.filterableLinkSources().map { FilterOption(value: $0, title: LinkSource.name($0), icon: .glyph(LinkSource.featured.contains($0) ? "message-square" : "link")) }
        case .cycleAdded:
            return CycleAddition.allCases.map { FilterOption(value: $0.rawValue, title: $0.title, icon: .glyph($0 == .added ? "calendar-clock" : "calendar")) }
        case .template, .origin:
            return templateFilterOptions(field)
        case .projectLabel:
            // Same-named team labels are one option (any of them matches, as for issue labels).
            return [FilterOption(value: nil, title: "No project labels", icon: .glyph("tag"))]
                + ws.mergedProjectLabels(Array(ws.projectLabels.values)).map { m in
                    FilterOption(value: m.ids.first, title: m.groupId.flatMap { ws.projectLabels[$0]?.name }.map { "\($0): \(m.name)" } ?? m.name, icon: .label(m.color))
                }
        case .customer:
            return [FilterOption(value: nil, title: "No customer", icon: .glyph("building-2"))]
                + ws.sortedCustomers.map { FilterOption(value: $0.id, title: $0.name, icon: .glyph("building-2")) }
        case .customerTier:
            return ws.customerTiers.map { FilterOption(value: $0.id, title: $0.name, icon: .label($0.color)) }
        case .customerStatus:
            return ws.customerStatuses.map { FilterOption(value: $0.id, title: $0.name, icon: .label($0.color)) }
        case .customerCount, .customerImportantCount:
            let word = field == .customerCount ? "customer" : "important customer"
            return [("At least one \(word)", FilterCondition(field, .gt, ["0"])), ("2 or more", FilterCondition(field, .gt, ["1"])),
                    ("5 or more", FilterCondition(field, .gt, ["4"])), ("None", FilterCondition(field, .lt, ["1"]))]
                .map { FilterOption(title: $0.0, icon: .glyph("building-2"), preset: $0.1) }
        case .customerRevenue:
            return [10_000, 100_000, 1_000_000].map { n in
                FilterOption(title: "More than $\(Workspace.compactNumber(n))", icon: .glyph("building-2"), preset: FilterCondition(field, .gt, [String(n)]))
            } + [FilterOption(title: "Less than $10K", icon: .glyph("building-2"), preset: FilterCondition(field, .lt, ["10000"]))]
        case .customerSize:
            return [50, 500, 5000].map { n in
                FilterOption(title: "More than \(n) people", icon: .glyph("building-2"), preset: FilterCondition(field, .gt, [String(n)]))
            } + [FilterOption(title: "Fewer than 50 people", icon: .glyph("building-2"), preset: FilterCondition(field, .lt, ["50"]))]
        case .release, .releasePipeline, .releaseStage:
            return releaseFilterOptions(field)  // ReleaseViews.swift
        case .salesforceCaseStatus, .salesforceCasePriority, .salesforceCaseOrigin, .salesforceCaseType, .salesforceCaseReason:
            // The values the linked cases hold, and "None" for issues without one.
            return [FilterOption(value: nil, title: "No \(field.title.lowercased())", icon: .glyph("message-square"))]
                + ws.salesforceCaseOptions(field).map { FilterOption(value: $0, title: $0, icon: .glyph("message-square")) }
        case .parent, .title:
            return []
        }
    }

    /// Calendar-day presets that roll forward daily (`today`, `yesterday`).
    private func dayOptions(_ field: FilterCondition.Field) -> [FilterOption] {
        var out = [FilterOption(title: "Today", icon: .glyph("calendar"), preset: FilterCondition(field, .on, [FilterValue.today])),
                   FilterOption(title: "Yesterday", icon: .glyph("calendar"), preset: FilterCondition(field, .on, [FilterValue.yesterday]))]
        if field != .dueDate && field != .createdAt && field != .updatedAt {
            out += [FilterOption(title: "Not yet", icon: .glyph("calendar"), preset: FilterCondition(field, .empty))]
        }
        return out
    }

    /// Toggles an option; date presets replace the field's condition (or clear it when picked again).
    func applyFilterOption(_ field: FilterCondition.Field, _ option: FilterOption) {
        var f = viewFilter
        if let preset = option.preset {
            let had = f.conditions.contains(preset)
            f.remove(field)
            if !had { f.conditions.append(preset) }
        } else {
            let values = f.values(field)
            let stored = values.first { workspace.filterOptionValue(field, $0) == option.value }
            f.toggle(field, stored ?? option.value)
        }
        viewFilter = f
    }

    func isFilterOptionOn(_ field: FilterCondition.Field, _ option: FilterOption) -> Bool {
        if let preset = option.preset { return viewFilter.conditions.contains(preset) }
        return viewFilter.values(field).contains { workspace.filterOptionValue(field, $0) == option.value }
    }

    private func filterValueText(_ field: FilterCondition.Field, values: [String?], options: [FilterOption]) -> String {
        var hiddenTeams = 0
        var titles: [String] = values.compactMap { raw in
            guard let value = raw else {
                return options.first { $0.value == nil && $0.preset == nil }?.title ?? "None"
            }
            if value == FilterValue.myTeams { return "My teams" }
            if field == .parent, let issue = workspace.issues[value] { return workspace.identifier(issue) }
            if let title = options.first(where: { $0.value == value })?.title { return title }
            // A directory row can reference a different team than the active picker.
            switch field {
            case .team:
                if let team = workspace.teams[value] { return team.name }
                hiddenTeams += 1
                return nil
            case .status where UUID(uuidString: value) != nil: return "Unavailable status"
            case .label where UUID(uuidString: value) != nil: return "Unavailable label"
            case .project: return workspace.projects[value]?.name ?? "Unavailable project"
            case .milestone: return workspace.milestones[value]?.name ?? "Unavailable milestone"
            case .cycle: return workspace.cycles[value]?.displayName ?? "Unavailable cycle"
            default: return value
            }
        }
        if hiddenTeams > 0 {
            titles.append(hiddenTeams == 1 ? "Unavailable team" : "\(hiddenTeams) unavailable teams")
        }
        return titles.joined(separator: ", ")
    }

    /// "Priority is Urgent, High" style summary of one condition.
    func describe(_ c: FilterCondition) -> (field: String, op: String, value: String) {
        let options = filterOptions(c.field)
        switch c.op {
        case .in, .notIn, .includesAll:
            let values = workspace.filterDisplayValues(c)
            return (c.field.title, ViewFilter.opTitle(c.op, field: c.field, count: values.count), filterValueText(c.field, values: values, options: options))
        case .empty, .notEmpty:
            if let preset = options.first(where: { $0.preset == c })?.title { return (c.field.title, "", preset) }
            return (c.field.title, ViewFilter.opTitle(c.op, field: c.field), "")
        case .gt, .gte, .lt, .lte:
            if let preset = options.first(where: { $0.preset == c })?.title { return (c.field.title, "", preset) }
            return (c.field.title, ViewFilter.opTitle(c.op, field: c.field), c.values.first.flatMap { $0 } ?? "")
        case .before, .after, .on, .contains:
            if let preset = options.first(where: { $0.preset == c })?.title { return (c.field.title, "", preset) }
            let raw = c.values.first.flatMap { $0 } ?? ""
            return (c.field.title, ViewFilter.opTitle(c.op, field: c.field), c.op == .contains ? raw : Self.dateValueTitle(raw))
        }
    }

    /// "Today", "Yesterday", "1 week ago", "in 2 weeks" or "Dec 7, 2026" for a date filter value.
    static func dateValueTitle(_ raw: String) -> String {
        switch raw {
        case FilterValue.today: return "Today"
        case FilterValue.yesterday: return "Yesterday"
        default: break
        }
        var s = Substring(raw)
        let past = s.hasPrefix("-")
        if past { s = s.dropFirst() }
        if s.hasPrefix("P"), let unit = s.last, unit == "D" || unit == "W", let n = Int(s.dropFirst().dropLast()) {
            if n == 0 { return "today" }
            let word = unit == "W" ? (n == 1 ? "week" : "weeks") : (n == 1 ? "day" : "days")
            return past ? "\(n) \(word) ago" : "in \(n) \(word)"
        }
        if let d = RelativeDate.resolve(raw, now: Date()) { return d.formatted(.dateTime.month(.abbreviated).day().year()) }
        return raw
    }
}

struct FilterOptionIcon: View {
    let icon: FilterOption.Icon
    var body: some View {
        switch icon {
        case .state(let s): StatusIcon(state: s)
        case .priority(let p): PriorityIcon(priority: p)
        case .user(let u): Avatar(user: u)
        case .agent(let a): AgentFace(agent: a, size: 16)
        case .label(let color):
            if let color { LabelDot(color: color) } else { Glyph(name: "tag", size: 14).foregroundStyle(Color.cText3) }
        case .team(let t):
            RoundedRectangle(cornerRadius: 4).fill(Color(hexString: t.color)).frame(width: 14, height: 14)
        case .glyph(let g): Glyph(name: g, size: 14).foregroundStyle(Color.cText2)
        }
    }
}

// MARK: - Filter panel

/// Two-level filter menu: pick a property, then toggle its values. Typing searches the
/// current level.
struct FilterPanel: View {
    @Environment(AppModel.self) private var app
    @State private var field: FilterCondition.Field?
    @State private var query = ""
    var initialField: FilterCondition.Field? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                if field != nil {
                    Button { field = nil; query = "" } label: { Glyph(name: "chevron-left", size: 14).foregroundStyle(Color.cText2) }
                        .buttonStyle(.plain).help("Back to properties")
                }
                TextField(field.map { "\($0.title)…" } ?? "Filter…", text: $query)
                    .textFieldStyle(.plain).font(.inter(13))
                    .onSubmit {
                        // Return applies the first value found by typing.
                        if field == nil, let r = app.quickFilterResults(query).first { app.pickFilterOption(r.field, r.option, replacing: false); query = "" }
                    }
            }
            .padding(.horizontal, 12).frame(height: 38)
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 1) {
                    if let field {
                        ForEach(app.filterOptions(field).filter(matches)) { option in
                            row(title: option.title, checked: app.isFilterOptionOn(field, option)) {
                                FilterOptionIcon(icon: option.icon).frame(width: 16, height: 16)
                            } action: { app.pickFilterOption(field, option, replacing: FilterModifier.replacing) }
                            .pointTarget("filter|\(field.rawValue)|\(option.title)")
                            .contextMenu { Button("Only this") { app.replaceFilterOption(field, option) } }
                        }
                    } else {
                        // VIEW-38: describe the issues in plain language (AIAgentsViews.swift).
                        if query.isEmpty {
                            row(title: "Filter with AI…", checked: false) {
                                Image(systemName: "sparkles").font(.system(size: 12)).foregroundStyle(Color.cAccent)
                            } action: { app.filterPanelOpen = false; AIFilterUI.shared.show(app) }
                        }
                        ForEach(FilterCondition.Field.menuFields(teamScoped: app.filter.teamId != nil, customers: app.workspace.customersEnabled, salesforce: app.workspace.hasSalesforceCases).filter { matches($0.title) }, id: \.self) { f in
                            row(title: f.title, checked: false, chevron: true) {
                                Glyph(name: f.glyph, size: 14).foregroundStyle(Color.cText2)
                            } action: { field = f; query = "" }
                            .pointTarget("filter-field|\(f.rawValue)")
                        }
                        // Typing a value name (a person, label, status…) applies it without opening its property.
                        ForEach(app.quickFilterResults(query)) { r in
                            row(title: "\(r.field.title) › \(r.option.title)", checked: app.isFilterOptionOn(r.field, r.option)) {
                                FilterOptionIcon(icon: r.option.icon).frame(width: 16, height: 16)
                            } action: { app.pickFilterOption(r.field, r.option, replacing: FilterModifier.replacing) }
                            .contextMenu { Button("Only this") { app.replaceFilterOption(r.field, r.option) } }
                        }
                        if query.isEmpty {
                            row(title: "Advanced filter…", checked: false) {
                                Glyph(name: "layers", size: 14).foregroundStyle(Color.cText2)
                            } action: { app.filterPanelOpen = false; app.filterBuilderOpen = true }
                        }
                    }
                }
                .padding(4)
            }
            .frame(maxHeight: 340)
            #if os(macOS)
            .onAppear { FilterModifier.watchClicks() }
            #endif
            Divider()
            HStack {
                if !app.viewFilter.isEmpty {
                    Button("Clear filters") { app.viewFilter = ViewFilter() }
                        .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
                }
                Spacer()
                #if os(macOS)
                Text("⌥-click to replace").font(.inter(11.5)).foregroundStyle(Color.cText3)
                #endif
            }
            .padding(.horizontal, 12).frame(height: 32)
        }
        .frame(width: 260)
        .background(Color.cPanelRaised)
        .onAppear {
            if field == nil { field = initialField }
            if initialField == nil { query = app.filterQuery }
        }
        .onChange(of: app.filterQuery) { _, q in if initialField == nil { field = nil; query = q } }
        .onDisappear { if initialField == nil { app.filterQuery = "" } }
    }

    private func matches(_ option: FilterOption) -> Bool { matches(option.title) }
    private func matches(_ title: String) -> Bool {
        query.isEmpty || title.localizedCaseInsensitiveContains(query) || Fuzzy.matches(query.lowercased(), title.lowercased())
    }

    private func row<Icon: View>(title: String, checked: Bool, chevron: Bool = false, @ViewBuilder icon: () -> Icon,
                                 action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 9) {
                icon()
                Text(title).font(.inter(13)).foregroundStyle(Color.cText).lineLimit(1)
                Spacer(minLength: 8)
                if checked { Glyph(name: "check", size: 14).foregroundStyle(Color.cText2) }
                if chevron { Glyph(name: "chevron-right", size: 12).foregroundStyle(Color.cText3) }
            }
            .padding(.horizontal, 8).frame(height: 30)
            .contentShape(Rectangle())
        }
        .buttonStyle(HoverRowStyle())
    }
}

struct HoverRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { HoverRow(configuration: configuration) }
    private struct HoverRow: View {
        let configuration: ButtonStyleConfiguration
        @State private var hover = false
        var body: some View {
            configuration.label
                .background(RoundedRectangle(cornerRadius: 6).fill(configuration.isPressed ? Color.cSelected : (hover ? Color.cHover : .clear)))
                .onHover { hover = $0 }
        }
    }
}

/// Active conditions as removable chips, under the view bar. The operator on each chip is a
/// menu (is / is not, includes any / all / none of, before / after / on); nested groups show
/// as one chip that opens the advanced builder.
struct FilterChips: View {
    @Environment(AppModel.self) private var app
    @State private var editing: Int?

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(Array(app.viewFilter.conditions.enumerated()), id: \.offset) { i, c in
                    let t = app.conditionText(c)
                    HStack(spacing: 0) {
                        HStack(spacing: 5) {
                            Glyph(name: c.field.glyph, size: 13).foregroundStyle(Color.cText3)
                            Text(c.field.title).foregroundStyle(Color.cText2)
                            let preset = app.presetTitle(c)
                            if preset == nil { OperatorMenu(path: [], index: i, condition: c) }
                            if let label = preset ?? (t.value.isEmpty ? nil : t.value) {
                                Button { editing = i } label: { Text(label).foregroundStyle(Color.cText).lineLimit(1) }
                                    .buttonStyle(.plain)
                                    .panelPopover(isPresented: Binding(get: { editing == i }, set: { if !$0 { editing = nil } })) {
                                        FilterPanel(initialField: c.field)
                                    }
                            }
                        }
                        .font(.inter(12.5)).padding(.leading, 9).padding(.trailing, 4).frame(height: 26)
                        Button { app.removeFilterCondition([], i) } label: {
                            Glyph(name: "x", size: 12).foregroundStyle(Color.cText3).frame(width: 22, height: 26).contentShape(Rectangle())
                        }
                        .buttonStyle(.plain).help("Remove filter")
                    }
                    .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                }
                let groups = app.viewFilter.groups.filter { !$0.isEmpty }.count
                if groups > 0 {
                    Button { app.filterBuilderOpen = true } label: {
                        HStack(spacing: 5) {
                            Glyph(name: "layers", size: 13).foregroundStyle(Color.cText3)
                            Text(groups == 1 ? "1 group" : "\(groups) groups").foregroundStyle(Color.cText)
                        }
                        .font(.inter(12.5)).padding(.horizontal, 9).frame(height: 26)
                        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).help("Edit nested filter groups")
                }
                if app.viewFilter.conditions.count + groups > 1 {
                    Button(app.viewFilter.match == .all ? "Match all" : "Match any") {
                        app.setFilterMatch([], app.viewFilter.match == .all ? .any : .all)
                    }
                    .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2).padding(.horizontal, 6)
                    .help("Whether issues must match every filter or any one")
                }
                Button { app.filterBuilderOpen = true } label: {
                    Text("Advanced").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.horizontal, 6)
                }
                .buttonStyle(.plain).help("Build nested AND / OR filters")
                Button { app.viewFilter = ViewFilter() } label: {
                    Text("Clear").font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.horizontal, 6)
                }
                .buttonStyle(.plain)
                // A view being made has its own button, and a saved one shows Save once it changed.
                switch app.destination {
                case .view, .newView, .search: EmptyView()
                default: if app.projectViewId == nil { SaveViewButton().padding(.leading, 4) }
                }
            }
            .padding(.horizontal, Tokens.panelInset)
        }
        .frame(height: 38)
    }
}

// MARK: - Display options

struct DisplayPanel: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let d = app.display
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 6) {
                ForEach(ViewLayout.allCases, id: \.self) { layout in
                    DisplayLayoutButton(title: layout.title, glyph: layout == .list ? "list" : "ribbon.board", on: d.layout == layout) { app.setLayout(layout) }
                }
            }
            VStack(spacing: 8) {
                option("Grouping", selection: Binding(get: { app.display.grouping }, set: { app.display.grouping = $0 }),
                       cases: IssueGrouping.available.filter { (d.layout == .list || $0 != .none) && ($0 != .customer || app.workspace.customersEnabled) }) { $0.title }
                // A second dimension: swimlanes on a board, nested groups in a list.
                option("Sub-grouping", selection: Binding(get: { app.display.subGrouping }, set: { app.display.subGrouping = $0 }),
                       cases: d.subGroupingChoices.filter { $0 != .customer || app.workspace.customersEnabled }) { $0 == .none ? "No sub-grouping" : $0.title }
                option("Ordering", selection: Binding(get: { app.display.ordering }, set: { app.display.ordering = $0 }),
                       cases: IssueSort.allCases.filter { !$0.isCustomer || app.workspace.customersEnabled }) { $0.title }
                toggle("Reverse order", Binding(get: { app.display.reverse }, set: { app.display.reverse = $0 }))
                    .disabled(d.ordering == .manual).opacity(d.ordering == .manual ? 0.5 : 1)
                option("Completed issues", selection: Binding(get: { app.display.completed }, set: { app.display.completed = $0 }),
                       cases: CompletedIssues.allCases) { $0.title }
                toggle("Show sub-issues", Binding(get: { app.display.showSubIssues }, set: { app.display.showSubIssues = $0 }))
                if d.layout == .list {
                    toggle("Nest sub-issues", Binding(get: { app.display.nestSubIssues }, set: { app.display.nestSubIssues = $0 }))
                        .disabled(!d.showSubIssues).opacity(d.showSubIssues ? 1 : 0.5)
                }
                toggle("Show empty groups", Binding(get: { app.display.showEmptyGroups }, set: { app.display.showEmptyGroups = $0 }))
                if d.subGrouping != .none && d.subGrouping != d.grouping {
                    toggle(d.layout == .board ? "Show empty swimlanes" : "Show empty sub-groups",
                           Binding(get: { app.display.showEmptySubGroups }, set: { app.display.showEmptySubGroups = $0 }))
                }
                // Triage (TRI-07, VIEW-55): snoozed issues on the Triage page; triage issues in other views.
                if case .triage = app.destination {
                    toggle("Show snoozed", Binding(get: { app.display.showSnoozed }, set: { app.display.showSnoozed = $0 }))
                } else if app.filter.scope != .triage && !app.filter.includesTriage, app.destination != .search {
                    toggle("Show triage issues", Binding(get: { app.display.showTriage }, set: { app.display.showTriage = $0 }))
                }
                toggle("Sum estimates in group headers", Binding(get: { app.display.groupShowsEstimate }, set: { app.display.groupShowsEstimate = $0 }))
            }
            Divider()
            VStack(alignment: .leading, spacing: 8) {
                Text("Display properties").font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                FlowLayout(spacing: 6) {
                    ForEach(DisplayField.allCases, id: \.self) { field in
                        let on = d.fields.contains(field)
                        DisplayChip(title: field.title, on: on) {
                            if on { app.display.fields.removeAll { $0 == field } } else { app.display.fields.append(field) }
                        }
                    }
                }
            }
            if !d.groupOrder.isEmpty {
                HStack {
                    Text("Groups in a custom order").font(.inter(12.5)).foregroundStyle(Color.cText2)
                    Spacer()
                    Button("Reset order") { app.resetGroupOrder() }
                        .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
                }
            }
            // My options are mine alone (VIEW-42); the default is what everyone starts from (VIEW-43).
            if app.displayIsPersonal {
                HStack(spacing: 14) {
                    Text("Only you see these changes").font(.inter(12)).foregroundStyle(Color.cText3)
                    Spacer()
                    Button("Reset") { app.resetDisplay() }
                        .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
                        .help("Go back to the default display for this view")
                    Button("Save as default") { app.saveDisplayAsDefault() }
                        .buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cAccent)
                        .help("Make these options the default for everyone")
                }
            }
        }
        .padding(14)
        .frame(width: 300)
        .background(Color.cPanelRaised)
    }

    private func option<T: Hashable>(_ title: String, selection: Binding<T>, cases: [T], label: @escaping (T) -> String) -> some View {
        DisplayOption(title: title, selection: selection, cases: cases, label: label)
    }

    private func toggle(_ title: String, _ on: Binding<Bool>) -> some View { DisplayToggle(title: title, on: on) }
}

// The rows of a display panel, for issues here and for projects (ProjectViewsUI.swift).

struct DisplayLayoutButton: View {
    let title: String
    let glyph: String
    let on: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            VStack(spacing: 4) {
                Glyph(name: glyph, size: 16)
                Text(title).font(.inter(12))
            }
            .foregroundStyle(on ? Color.cText : Color.cText3)
            .frame(maxWidth: .infinity).frame(height: 52)
            .background(RoundedRectangle(cornerRadius: 7).fill(on ? Color.cSelected : Color.clear))
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

struct DisplayOption<T: Hashable>: View {
    let title: String
    @Binding var selection: T
    let cases: [T]
    let label: (T) -> String

    var body: some View {
        HStack {
            Text(title).font(.inter(13)).foregroundStyle(Color.cText2)
            Spacer()
            Picker(title, selection: $selection) {
                ForEach(cases, id: \.self) { Text(label($0)).tag($0) }
            }
            .labelsHidden().pickerStyle(.menu).fixedSize()
        }
        .frame(height: 28)
    }
}

struct DisplayToggle: View {
    let title: String
    @Binding var on: Bool

    var body: some View {
        HStack {
            // The switch reads the title; the text is for the eye only (round 7: read twice).
            Text(title).font(.inter(13)).foregroundStyle(Color.cText2).accessibilityHidden(true)
            Spacer()
            Toggle(title, isOn: $on).labelsHidden().toggleStyle(.tangentSwitch).controlSize(.mini)
        }
        .frame(height: 24)
    }
}

struct DisplayChip: View {
    let title: String
    let on: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(title).font(.inter(12.5)).foregroundStyle(on ? Color.cText : Color.cText3)
                .padding(.horizontal, 9).frame(height: 24)
                .background(Capsule().fill(on ? Color.cSelected : Color.clear))
                .overlay(Capsule().strokeBorder(Color.cBorder, lineWidth: 1))
                .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

/// Wraps children onto new lines when they run out of width.
struct FlowLayout: Layout {
    var spacing: CGFloat = 6

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.width ?? 300
        var x: CGFloat = 0, y: CGFloat = 0, line: CGFloat = 0
        for v in subviews {
            let s = v.sizeThatFits(.unspecified)
            if x > 0, x + s.width > width { x = 0; y += line + spacing; line = 0 }
            x += s.width + spacing
            line = max(line, s.height)
        }
        return CGSize(width: width, height: y + line)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX, y = bounds.minY, line: CGFloat = 0
        for v in subviews {
            let s = v.sizeThatFits(.unspecified)
            if x > bounds.minX, x + s.width > bounds.maxX { x = bounds.minX; y += line + spacing; line = 0 }
            v.place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(s))
            x += s.width + spacing
            line = max(line, s.height)
        }
    }
}
