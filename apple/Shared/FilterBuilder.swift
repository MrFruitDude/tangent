import SwiftUI
import TangentKit
#if os(macOS)
import AppKit
#endif

// Filter model v2 in the UI: operator toggles on chips, the advanced builder (AND/OR groups
// nested in groups), type-to-apply value search and modifier-click to replace a selection.
// The SwiftUI controls and the automation verbs (macOS/Automation+Filters.swift) call the
// same `AppModel` actions below.

// MARK: - Actions

extension AppModel {
    func editFilter(_ change: (inout ViewFilter) -> Void) {
        var f = viewFilter
        change(&f)
        viewFilter = f
    }

    /// Switches the operator of condition `index` in the group at `path` (root: `[]`).
    func setFilterOp(_ path: [Int], _ index: Int, _ op: FilterCondition.Op) {
        editFilter { $0.update(at: path) { $0.setOp(index, op) } }
    }

    func removeFilterCondition(_ path: [Int], _ index: Int) {
        editFilter { $0.update(at: path) { g in if g.conditions.indices.contains(index) { g.conditions.remove(at: index) } } }
    }

    func addFilterCondition(_ path: [Int], _ condition: FilterCondition) {
        editFilter { $0.update(at: path) { $0.conditions.append(condition) } }
    }

    /// Adds an empty nested group (it matches everything until it has conditions).
    func addFilterGroup(_ path: [Int], match: ViewFilter.Match = .any) {
        editFilter { $0.update(at: path) { $0.groups.append(ViewFilter(match: match)) } }
    }

    func removeFilterGroup(_ path: [Int]) {
        guard let last = path.last else { viewFilter = ViewFilter(); return }
        editFilter { $0.update(at: Array(path.dropLast())) { g in if g.groups.indices.contains(last) { g.groups.remove(at: last) } } }
    }

    func setFilterMatch(_ path: [Int], _ match: ViewFilter.Match) {
        editFilter { $0.update(at: path) { $0.match = match } }
    }

    /// Adds or removes one value of a value-list condition; the condition goes when it has none left.
    func toggleConditionValue(_ path: [Int], _ index: Int, _ value: String?) {
        editFilter {
            $0.update(at: path) { g in
                guard g.conditions.indices.contains(index) else { return }
                let field = g.conditions[index].field
                if let j = g.conditions[index].values.firstIndex(where: { workspace.filterOptionValue(field, $0) == value }) { g.conditions[index].values.remove(at: j) } else { g.conditions[index].values.append(value) }
                if g.conditions[index].values.isEmpty { g.conditions.remove(at: index) }
            }
        }
    }

    /// Sets a date condition's point: a civil date, a relative duration, `today` or `yesterday`.
    func setConditionDate(_ path: [Int], _ index: Int, _ raw: String) {
        editFilter { $0.update(at: path) { g in if g.conditions.indices.contains(index) { g.conditions[index].values = [raw] } } }
    }

    /// Modifier-click on an option: it becomes the only value instead of joining the selection.
    func replaceFilterOption(_ field: FilterCondition.Field, _ option: FilterOption) {
        if option.preset != nil { applyFilterOption(field, option); return }
        editFilter { $0.replace(field, option.value) }
    }

    /// What a click on an option does, with or without the replace modifier.
    func pickFilterOption(_ field: FilterCondition.Field, _ option: FilterOption, replacing: Bool) {
        if replacing { replaceFilterOption(field, option) } else { applyFilterOption(field, option) }
    }

    /// Values of every filterable property whose name matches `query` ("Status › In Progress").
    func quickFilterResults(_ query: String, limit: Int = 40) -> [QuickFilterResult] {
        let q = query.trimmingCharacters(in: .whitespaces).lowercased()
        guard !q.isEmpty else { return [] }
        var out: [QuickFilterResult] = []
        for field in FilterCondition.Field.menuFields(teamScoped: filter.teamId != nil, customers: workspace.customersEnabled, salesforce: workspace.hasSalesforceCases) where !field.isDate {
            for option in filterOptions(field) where option.preset == nil {
                let t = option.title.lowercased()
                guard t.contains(q) || Fuzzy.matches(q, t) else { continue }
                out.append(QuickFilterResult(field: field, option: option, prefix: t.hasPrefix(q)))
            }
        }
        // Prefix matches first, then the menu's own order.
        return Array(out.enumerated().sorted { ($0.element.prefix ? 0 : 1, $0.offset) < ($1.element.prefix ? 0 : 1, $1.offset) }.map(\.element).prefix(limit))
    }

    // MARK: Group order

    /// Moves group section `id` to `index` among the sections as currently shown.
    func moveGroup(_ id: String, to index: Int) {
        let current = sections.map(\.id)
        guard current.contains(id) else { return }
        display.moveGroup(id, to: index, current: current)
    }

    /// Moves a group one place up (-1) or down (+1).
    func shiftGroup(_ id: String, by delta: Int) {
        guard let i = sections.firstIndex(where: { $0.id == id }) else { return }
        moveGroup(id, to: i + delta)
    }

    func resetGroupOrder() { display.resetGroupOrder() }
}

struct QuickFilterResult: Identifiable {
    var field: FilterCondition.Field
    var option: FilterOption
    var prefix: Bool
    var id: String { field.rawValue + "|" + option.id }
}

/// Whether the click that is being handled had the replace modifier (⌥ or ⌘) held.
///
/// The flags come from the click itself: the event being handled when it is a mouse event,
/// else the last mouse press or release the app received (a button's action can run after
/// its event is done). The live keyboard state is only the last resort.
enum FilterModifier {
    @MainActor static var replacing: Bool {
        #if os(macOS)
        watchClicks()
        let flags: NSEvent.ModifierFlags
        if let e = NSApp.currentEvent, [.leftMouseDown, .leftMouseUp, .keyDown, .keyUp].contains(e.type) {
            flags = e.modifierFlags
        } else if let (f, at) = lastClick, ProcessInfo.processInfo.systemUptime - at < 1 {
            flags = f
        } else {
            flags = NSEvent.modifierFlags
        }
        return flags.contains(.option) || flags.contains(.command)
        #else
        return false
        #endif
    }

    #if os(macOS)
    @MainActor private static var lastClick: (NSEvent.ModifierFlags, TimeInterval)?
    @MainActor private static var monitor: Any?

    /// Starts noting the modifier flags of each mouse press and release (idempotent).
    @MainActor static func watchClicks() {
        guard monitor == nil else { return }
        monitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .leftMouseUp, .keyDown]) { e in
            MainActor.assumeIsolated { lastClick = e.type == .keyDown ? nil : (e.modifierFlags, e.timestamp) }
            return e
        }
    }
    #endif
}

// MARK: - Chip text

extension AppModel {
    /// The preset a condition matches exactly ("Overdue", "Past week"), shown in place of its
    /// operator and value.
    func presetTitle(_ c: FilterCondition) -> String? {
        filterOptions(c.field).first(where: { $0.preset == c })?.title
    }

    /// Operator and value of a condition for chips and the builder: "includes all of" · "Bug, UI".
    func conditionText(_ c: FilterCondition) -> (op: String, value: String) {
        let opText = ViewFilter.opTitle(c.op, field: c.field, count: c.values.count)
        switch c.op {
        case .in, .notIn, .includesAll:
            let text = describe(c)
            return (text.op, text.value)
        case .empty, .notEmpty: return (opText, "")
        case .contains, .gt, .gte, .lt, .lte: return (opText, c.values.first.flatMap { $0 } ?? "")
        case .before, .after, .on: return (opText, Self.dateValueTitle(c.values.first.flatMap { $0 } ?? ""))
        }
    }
}

/// The operator of a condition as a menu: is / is not, includes any / all / none of, before / after / on.
struct OperatorMenu: View {
    @Environment(AppModel.self) private var app
    let path: [Int]
    let index: Int
    let condition: FilterCondition

    var body: some View {
        let ops = ViewFilter.ops(for: condition.field)
        Menu {
            ForEach(ops, id: \.self) { op in
                Button {
                    app.setFilterOp(path, index, op)
                } label: {
                    if op == condition.op { Label(ViewFilter.opTitle(op, field: condition.field, count: max(condition.values.count, 1)), systemImage: "checkmark") }
                    else { Text(ViewFilter.opTitle(op, field: condition.field, count: max(condition.values.count, 1))) }
                }
            }
        } label: {
            Text(app.conditionText(condition).op).font(.inter(12.5)).foregroundStyle(Color.cText3)
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .disabled(ops.count < 2)
        .help("Change the operator")
    }
}

// MARK: - Advanced builder

/// The condition builder: every group has its own AND/OR, conditions and nested groups.
struct FilterBuilder: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text("Advanced filter").font(.inter(13, .medium)).foregroundStyle(Color.cText)
                Spacer()
                if !app.viewFilter.conditions.isEmpty || !app.viewFilter.groups.isEmpty {
                    Button("Clear") { app.viewFilter = ViewFilter() }
                        .buttonStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText3)
                }
                Button { app.filterBuilderOpen = false } label: { Glyph(name: "x", size: 14).foregroundStyle(Color.cText3) }
                    .buttonStyle(.plain).help("Close")
            }
            .padding(.horizontal, 14).frame(height: 40)
            Divider()
            ScrollView {
                FilterGroupEditor(path: [], group: app.viewFilter, depth: 0)
                    .padding(14)
            }
            .frame(minHeight: 160, maxHeight: 460)
        }
        #if os(macOS)
        .frame(width: 600)
        #endif
        .background(Color.cPanelRaised)
    }
}

struct FilterGroupEditor: View {
    @Environment(AppModel.self) private var app
    let path: [Int]
    let group: ViewFilter
    let depth: Int

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Text(depth == 0 ? "Show issues matching" : "Group: matching").font(.inter(12.5)).foregroundStyle(Color.cText2)
                matchToggle
                Text("of these").font(.inter(12.5)).foregroundStyle(Color.cText2)
                Spacer()
                if depth > 0 {
                    Button { app.removeFilterGroup(path) } label: { Glyph(name: "trash-2", size: 13).foregroundStyle(Color.cText3) }
                        .buttonStyle(.plain).help("Remove group")
                }
            }
            ForEach(Array(group.conditions.enumerated()), id: \.offset) { i, c in
                if i > 0 { joiner }
                FilterConditionRow(path: path, index: i, condition: c)
            }
            ForEach(Array(group.groups.enumerated()), id: \.offset) { i, g in
                if i > 0 || !group.conditions.isEmpty { joiner }
                FilterGroupEditor(path: path + [i], group: g, depth: depth + 1)
                    .padding(10)
                    .background(RoundedRectangle(cornerRadius: 8).fill(Color.cHover.opacity(depth % 2 == 0 ? 1 : 0.5)))
                    .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color.cBorder, lineWidth: 1))
            }
            HStack(spacing: 12) {
                AddConditionMenu(path: path)
                if depth < ViewFilter.maxGroupDepth {
                    Button { app.addFilterGroup(path, match: group.match == .all ? .any : .all) } label: {
                        Label { Text("Add group") } icon: { Glyph(name: "layers", size: 13) }
                            .font(.inter(12.5)).foregroundStyle(Color.cText2)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.top, 2)
        }
    }

    private var matchToggle: some View {
        HStack(spacing: 0) {
            ForEach([ViewFilter.Match.all, .any], id: \.self) { m in
                Button { app.setFilterMatch(path, m) } label: {
                    Text(m == .all ? "all" : "any").font(.inter(12, .medium))
                        .foregroundStyle(group.match == m ? Color.cText : Color.cText3)
                        .padding(.horizontal, 8).frame(height: 22)
                        .background(RoundedRectangle(cornerRadius: 5).fill(group.match == m ? Color.cSelected : .clear))
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
        .padding(2)
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
        .help("AND: every condition. OR: at least one")
    }

    private var joiner: some View {
        Text(group.match == .all ? "and" : "or").font(.inter(11.5, .medium)).foregroundStyle(Color.cText3)
            .padding(.leading, 10)
    }
}

/// One condition: property, operator, value(s), remove.
struct FilterConditionRow: View {
    @Environment(AppModel.self) private var app
    let path: [Int]
    let index: Int
    let condition: FilterCondition

    var body: some View {
        HStack(spacing: 8) {
            HStack(spacing: 5) {
                Glyph(name: condition.field.glyph, size: 13).foregroundStyle(Color.cText3)
                Text(condition.field.title).font(.inter(12.5)).foregroundStyle(Color.cText2)
            }
            .frame(width: 112, alignment: .leading)
            OperatorMenu(path: path, index: index, condition: condition)
            value
            Spacer(minLength: 4)
            Button { app.removeFilterCondition(path, index) } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain).help("Remove condition")
        }
        .padding(.horizontal, 10).frame(height: 32)
        .background(RoundedRectangle(cornerRadius: 6).fill(Color.cPanelRaised))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    @ViewBuilder private var value: some View {
        switch condition.op {
        case .empty, .notEmpty:
            EmptyView()
        case .before, .after, .on:
            DateValueEditor(path: path, index: index, raw: condition.values.first.flatMap { $0 } ?? FilterValue.today)
        case .contains:
            Text(condition.values.first.flatMap { $0 } ?? "").font(.inter(12.5)).foregroundStyle(Color.cText)
        case .gt, .gte, .lt, .lte:
            // Point estimates and customer metrics use the same numeric editor.
            NumberValueEditor(path: path, index: index, raw: condition.values.first.flatMap { $0 } ?? "0")
        case .in, .notIn, .includesAll:
            Menu {
                ForEach(valueOptions) { o in
                    Button {
                        app.toggleConditionValue(path, index, o.value)
                    } label: {
                        if condition.values.contains(where: { app.workspace.filterOptionValue(condition.field, $0) == o.value }) { Label(o.title, systemImage: "checkmark") } else { Text(o.title) }
                    }
                }
            } label: {
                Text(app.conditionText(condition).value).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1)
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
    }

    private var valueOptions: [FilterOption] {
        app.filterOptions(condition.field).filter { $0.preset == nil }
    }
}

/// A number for `more than` / `less than` conditions.
struct NumberValueEditor: View {
    @Environment(AppModel.self) private var app
    let path: [Int]
    let index: Int
    let raw: String
    @State private var text = ""

    var body: some View {
        TextField("0", text: $text).textFieldStyle(.plain).font(.inter(12.5)).frame(width: 80)
            .onAppear { text = raw }
            .onChange(of: raw) { _, value in text = value }
            .onSubmit {
                let value = text.trimmingCharacters(in: .whitespacesAndNewlines)
                guard let number = Double(value), number.isFinite else { text = raw; return }
                text = value
                app.setConditionDate(path, index, value)
            }
    }
}

/// A date point: rolling presets or a calendar date.
struct DateValueEditor: View {
    @Environment(AppModel.self) private var app
    let path: [Int]
    let index: Int
    let raw: String

    static let presets: [(String, String)] = [
        ("Today", FilterValue.today), ("Yesterday", FilterValue.yesterday),
        ("1 week ago", "-P1W"), ("2 weeks ago", "-P2W"), ("1 month ago", "-P4W"), ("3 months ago", "-P13W"),
        ("In 1 week", "P1W"), ("In 1 month", "P4W"),
    ]

    var body: some View {
        HStack(spacing: 6) {
            Menu {
                ForEach(Self.presets, id: \.1) { p in
                    Button(p.0) { app.setConditionDate(path, index, p.1) }
                }
            } label: {
                Text(AppModel.dateValueTitle(raw)).font(.inter(12.5)).foregroundStyle(Color.cText)
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            DatePicker("", selection: Binding(
                get: { RelativeDate.resolve(raw, now: Date()) ?? Date() },
                set: { app.setConditionDate(path, index, RelativeDate.dayFormatter.string(from: $0)) }
            ), displayedComponents: .date)
            .labelsHidden().datePickerStyle(.compact).fixedSize()
            .help("Pick a calendar date")
        }
    }
}

/// "Add condition": property, then the first value (or date preset) to start from.
struct AddConditionMenu: View {
    @Environment(AppModel.self) private var app
    let path: [Int]

    var body: some View {
        Menu {
            ForEach(FilterCondition.Field.menuFields(teamScoped: app.filter.teamId != nil, customers: app.workspace.customersEnabled, salesforce: app.workspace.hasSalesforceCases), id: \.self) { field in
                Menu(field.title) {
                    ForEach(app.filterOptions(field)) { o in
                        Button(o.title) { app.addFilterCondition(path, o.preset ?? FilterCondition(field, .in, [o.value])) }
                    }
                }
            }
        } label: {
            Label { Text("Add condition") } icon: { Glyph(name: "plus", size: 13) }
                .font(.inter(12.5)).foregroundStyle(Color.cText2)
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}
