import SwiftUI
import TangentKit

/// Keep the destination explicit. Template editors have their own bindings and
/// must never change the issue underneath a sheet.
enum IssuePickerTarget {
    case issue(String), draft
}
extension EnvironmentValues {
    @Entry var issuePickerTarget: IssuePickerTarget? = nil
}

enum IssueProperty: String {
    case status, priority, assignee, labels, project, cycle, milestone, estimate, dueDate

    func mode(_ ids: [String]) -> PaletteMode {
        switch self {
        case .status: .status(ids)
        case .priority: .priority(ids)
        case .assignee: .assignee(ids)
        case .labels: .labels(ids)
        case .project: .project(ids)
        case .cycle: .cycle(ids)
        case .milestone: .milestone(ids)
        case .estimate: .estimate(ids)
        case .dueDate: .dueDate(ids)
        }
    }
}

struct IssuePropertyMenu<Items: View, Face: View>: View {
    @Environment(\.issuePickerTarget) private var target
    let property: IssueProperty
    let items: () -> Items
    let label: () -> Face

    init(_ property: IssueProperty, @ViewBuilder items: @escaping () -> Items, @ViewBuilder label: @escaping () -> Face) {
        self.property = property
        self.items = items
        self.label = label
    }

    var body: some View {
        #if os(macOS)
        if let target {
            PropertyButton(property: property, target: target, label: label)
        } else {
            Menu(content: items, label: label)
        }
        #else
        Menu(content: items, label: label)
        #endif
    }
}

#if os(macOS)
struct PropertyButton<Face: View>: View {
    @Environment(AppModel.self) private var app
    let property: IssueProperty
    let target: IssuePickerTarget
    @ViewBuilder var label: () -> Face
    @State private var anchor = CGRect.zero

    var body: some View {
        Button {
            switch target {
            case .issue(let id): app.presentProperty(property, ids: [id], at: anchor)
            case .draft: app.presentProperty(property, ids: [], at: anchor)
            }
        } label: { label().contentShape(Rectangle()) }
        .buttonStyle(.plain)
        .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { anchor = $0 }
    }
}

extension AppModel {
    func presentProperty(_ property: IssueProperty, ids: [String], at rect: CGRect) {
        guard !ids.isEmpty || newIssue != nil else { return }
        guard ids.allSatisfy({ workspace.issues[$0].map { $0.archivedAt == nil } == true }) else { return }
        if [.cycle, .project, .milestone].contains(property), !ids.isEmpty,
           !IssueSharingRules.mayRestructure(workspace, ids) { return }
        palette = property.mode(ids)
        propertyAnchor = rect
    }
}

extension PaletteMode {
    var property: IssueProperty? {
        switch self {
        case .status: .status
        case .priority: .priority
        case .assignee: .assignee
        case .labels: .labels
        case .project: .project
        case .cycle: .cycle
        case .milestone: .milestone
        case .estimate: .estimate
        case .dueDate: .dueDate
        default: nil
        }
    }
}

extension IssueProperty {
    var width: CGFloat {
        switch self {
        case .priority: 208
        case .status: 220
        case .estimate: 176
        case .assignee: 228
        case .dueDate: 248
        case .project, .cycle, .milestone, .labels: 300
        }
    }

    var key: String {
        switch self {
        case .status: "S"
        case .priority: "P"
        case .assignee: "A"
        case .labels: "L"
        case .project: "⇧P"
        case .cycle: "⇧C"
        case .milestone: "⇧M"
        case .estimate: "E"
        case .dueDate: "⇧D"
        }
    }
}

/// A common menu for icon clicks, detail properties, composer chips and shortcuts.
struct IssuePickerList: View {
    @Environment(AppModel.self) private var app
    let property: IssueProperty
    let placeholder: String
    let items: [CommandPalette.Item]
    @Binding var query: String
    @Environment(\.colorScheme) private var scheme
    @State private var cursor = 0
    @FocusState private var focused: Bool

    private var initial: Int { items.firstIndex(where: \.checked) ?? 0 }

    var body: some View {
        GeometryReader { geo in
            let width = min(property.width, geo.size.width - 16)
            let height = min(geo.size.height - 16, 50 + max(1, CGFloat(min(11, items.count))) * 32)
            let origin = position(size: geo.size, width: width, height: height)
            Color.black.opacity(0.001).contentShape(Rectangle()).onTapGesture { app.palette = nil }
            VStack(spacing: 0) {
                header
                Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline)
                if items.isEmpty {
                    Text("No results").foregroundStyle(Color.cText3).frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    rows
                }
            }
            .font(.inter(13)).foregroundStyle(Color.cText)
            .frame(width: width, height: height)
            .background(RoundedRectangle(cornerRadius: 12).fill(Color.cPanelRaised)
                .shadow(color: .black.opacity(0.12), radius: 16, y: 6))
            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(Color.cBorder, lineWidth: Tokens.hairline))
            .offset(x: origin.x, y: origin.y)
            .onAppear {
                cursor = initial
                DispatchQueue.main.async { focused = true }
            }
            .onChange(of: query) { cursor = query.isEmpty ? initial : 0 }
            .onChange(of: app.paletteCommand) { _, command in
                guard let command else { return }
                app.paletteCommand = nil
                switch command {
                case .type(let text): query = text
                case .move(let delta): step(delta)
                case .enter: choose(cursor)
                case .pick(let key):
                    if let i = items.firstIndex(where: { $0.shortcut == key || $0.title.caseInsensitiveCompare(key) == .orderedSame }) { choose(i) }
                }
            }
        }
    }

    private func position(size: CGSize, width: CGFloat, height: CGFloat) -> CGPoint {
        let anchor = app.propertyAnchor
        let x = anchor?.minX ?? (size.width - width) / 2
        let below = anchor.map { $0.maxY + 4 } ?? 110
        let above = (anchor?.minY ?? 0) - height - 4
        let y = below + height > size.height - 8 && above >= 8 ? above : below
        return CGPoint(x: max(8, min(x, size.width - width - 8)), y: max(8, min(y, size.height - height - 8)))
    }

    private var header: some View {
        HStack(spacing: 6) {
            TextField(placeholder, text: $query)
                .textFieldStyle(.plain).focused($focused)
                .onSubmit { choose(cursor) }
                .onKeyPress(.escape) { app.palette = nil; return .handled }
                .onKeyPress(characters: .decimalDigits, phases: .down) { key in
                    guard query.isEmpty, let index = items.firstIndex(where: { $0.shortcut == key.characters }) else { return .ignored }
                    choose(index)
                    return .handled
                }
            if query.isEmpty {
                Text(property.key).font(.inter(11)).foregroundStyle(Color.cText2)
                    .padding(.horizontal, 4).frame(minWidth: 18, minHeight: 17)
                    .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Color.cBorder, lineWidth: Tokens.hairline))
            }
        }
        .padding(.leading, 15).padding(.trailing, 12).frame(height: 37)
    }

    private var rows: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(Array(items.enumerated()), id: \.element.id) { i, item in
                        Button { choose(i) } label: {
                            HStack(spacing: 8) {
                                item.icon.frame(width: 16)
                                Text(item.title).lineLimit(1).layoutPriority(1)
                                Spacer(minLength: 0)
                                if let subtitle = item.subtitle {
                                    Text(subtitle).font(.inter(12)).foregroundStyle(Color.cText2).lineLimit(1)
                                }
                                if item.checked { Glyph(name: "check", size: 14) }
                                if let key = item.shortcut, key.count == 1 {
                                    Text(key).monospacedDigit().font(.inter(11.5)).foregroundStyle(Color.cText2)
                                        .fixedSize()
                                }
                            }
                            .padding(.horizontal, 8).frame(height: 32)
                            .background(i == cursor ? Color.primary.opacity(scheme == .dark ? 0.09 : 0.055) : .clear, in: RoundedRectangle(cornerRadius: 7))
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain).id(item.id)
                        .help([item.title, item.subtitle].compactMap { $0 }.joined(separator: " · "))
                        .accessibilityAddTraits(item.checked ? .isSelected : [])
                        .onContinuousHover { if case .active = $0 { cursor = i } }
                    }
                }
            }
            .scrollBounceBehavior(.basedOnSize).padding(6)
            .onChange(of: cursor, initial: true) { _, i in
                if items.indices.contains(i) { proxy.scrollTo(items[i].id) }
            }
        }
    }

    private func step(_ delta: Int) {
        guard !items.isEmpty else { return }
        cursor = (cursor + delta + items.count) % items.count
    }

    private func choose(_ index: Int) {
        guard items.indices.contains(index) else { return }
        if items[index].run() { app.palette = nil }
    }
}
#endif

#if os(macOS)
extension CommandPalette {
    /// Keep suggested people and the current user near the top, without
    /// duplicating a person who belongs to both sets.
    func orderedAssignees(_ items: [Item], suggested: [String]) -> [Item] {
        let me = app.workspace.meId
        let order = ["none"] + [me].compactMap { $0 } + suggested
        let first = Dictionary(order.enumerated().map { ($1, $0) }, uniquingKeysWith: min)
        var ordered = items.enumerated().sorted {
            (first[$0.element.id] ?? Int.max, $0.offset) < (first[$1.element.id] ?? Int.max, $1.offset)
        }.map(\.element)
        for i in ordered.indices where i <= 9 && first[ordered[i].id] != nil { ordered[i].shortcut = String(i) }
        return ordered
    }

    /// A composer selection updates only the local draft. Keep the editor mounted
    /// underneath the picker so dismissing it cannot lose the title or description.
    func draftItems(_ property: IssueProperty, _ draft: NewIssueDraft) -> [Item] {
        let ws = app.workspace
        switch property {
        case .status:
            return ws.workflowStates(draft.teamId).enumerated().map { i, state in
                Item(id: state.id, title: state.name, checked: state.id == draft.stateId,
                     shortcut: i < 9 ? String(i + 1) : nil, icon: AnyView(StatusIcon(state: state))) {
                    app.newIssue?.stateId = state.id
                    return true
                }
            }
        case .priority:
            return Priority.menuOrder.map { p in
                Item(id: "p\(p.rawValue)", title: p.title, checked: draft.priority == p,
                     shortcut: String(p.rawValue), icon: AnyView(PriorityIcon(priority: p))) {
                    app.newIssue?.priority = p
                    return true
                }
            }
        case .assignee:
            var rows = [Item(id: "none", title: "No assignee", checked: draft.assigneeId == nil, icon: AnyView(Avatar(user: nil))) {
                app.newIssue?.assigneeId = nil; return true
            }]
            for person in ws.assignablePeople(teams: [draft.teamId]) {
                rows.append(Item(id: person.id, title: person.name, checked: draft.assigneeId == person.id, icon: AnyView(Avatar(user: person))) {
                    app.newIssue?.assigneeId = person.id; return true
                })
            }
            for agent in ws.assignableAgents(teams: [draft.teamId]) {
                rows.append(Item(id: "agent-" + agent.id, title: agent.name, subtitle: "Agent", checked: draft.delegateId == agent.id, icon: AnyView(Avatar(user: agent))) {
                    app.newIssue?.delegateId = agent.id; return true
                })
            }
            if draft.delegateId != nil {
                rows.append(Item(id: "clear-agent", title: "Remove delegate", icon: icon("xmark")) {
                    app.newIssue?.delegateId = nil; return true
                })
            }
            return orderedAssignees(rows, suggested: QuickHintRules.suggested(TriageSuggestionsModel.shared.hints, property: "assignee"))
        case .labels:
            var labels = ws.applicableLabels(teams: [draft.teamId])
            for id in draft.labelIds where !labels.contains(where: { $0.id == id }) {
                if let label = ws.labels[id] { labels.append(label) }
            }
            let hints = QuickHintRules.suggested(TriageSuggestionsModel.shared.hints, property: "label")
            labels.sort { (hints.firstIndex(of: $0.id) ?? Int.max) < (hints.firstIndex(of: $1.id) ?? Int.max) }
            var rows = labels.map { label in
                Item(id: label.id, title: ws.labelPath(label), checked: draft.labelIds.contains(label.id),
                     icon: AnyView(LabelDot(color: label.color))) {
                    app.newIssue?.labelIds = ws.labelsAfterToggle(draft.labelIds, label.id)
                    return false
                }
            }
            rows.append(Item(id: "new-label", title: "New label…", icon: icon("plus")) {
                app.labelUI.promptFor = LabelCreatePrompt.composer
                return true
            })
            return rows
        case .project:
            func pick(_ id: String?) -> Bool {
                app.newIssue?.projectId = id
                if let milestone = draft.milestoneId, ws.milestones[milestone]?.projectId != id { app.newIssue?.milestoneId = nil }
                return true
            }
            return [Item(id: "none", title: "No project", checked: draft.projectId == nil, icon: icon("shippingbox")) { pick(nil) }]
                + ws.rankedProjects(team: draft.teamId).map { project in
                    Item(id: project.id, title: project.name, subtitle: project.status.title, checked: draft.projectId == project.id,
                         icon: AnyView(ProjectStatusIcon(status: project.status))) { pick(project.id) }
                }
        case .cycle:
            let cycles = ws.cycles(team: draft.teamId).filter { !$0.isPast() || $0.id == draft.cycleId }
            return [Item(id: "none", title: "No cycle", checked: draft.cycleId == nil, icon: icon("arrow.counterclockwise")) {
                app.newIssue?.cycleId = nil; return true
            }] + cycles.map { cycle in
                Item(id: cycle.id, title: cycle.displayName, subtitle: cycle.isActive() ? "Current" : cycle.dateRange,
                     checked: cycle.id == draft.cycleId, icon: icon("arrow.counterclockwise")) {
                    app.newIssue?.cycleId = cycle.id; return true
                }
            }
        case .milestone:
            guard let project = draft.projectId else { return [] }
            return [Item(id: "none", title: "No milestone", checked: draft.milestoneId == nil, icon: icon("diamond")) {
                app.newIssue?.milestoneId = nil; return true
            }] + ws.milestones(of: project).map { milestone in
                Item(id: milestone.id, title: milestone.name, checked: milestone.id == draft.milestoneId, icon: icon("diamond")) {
                    app.newIssue?.milestoneId = milestone.id; return true
                }
            }
        case .dueDate, .estimate: return []
        }
    }
}
#endif
