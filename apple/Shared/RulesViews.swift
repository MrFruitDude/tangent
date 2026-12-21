import SwiftUI
import TangentKit

// Team settings › Triage rules and › SLAs (`server/src/rules.rs`, `Workspace+Rules.swift`),
// the SLA ring icon, and the issue's SLA property. Rules are edited inline in their section
// (one at a time per list), so the editor is part of the window, not a separate sheet.

/// The rule being edited in a team's list, by `"<team>/<kind>"`. Shared with the automation verbs.
@MainActor @Observable
final class RulesUI {
    static let shared = RulesUI()
    var drafts: [String: RuleDraft] = [:]

    static func key(_ teamId: String, _ kind: RuleKind) -> String { "\(teamId)/\(kind.rawValue)" }

    func start(_ ws: Workspace, team teamId: String, kind: RuleKind, editing ruleId: String? = nil) {
        drafts[Self.key(teamId, kind)] = ruleId.flatMap { ws.rule($0) }.map(RuleDraft.init(rule:)) ?? RuleDraft(kind: kind)
    }

    /// Saves the draft through the same Workspace calls the automation uses, and closes it.
    func save(_ ws: Workspace, team teamId: String, kind: RuleKind) {
        let k = Self.key(teamId, kind)
        guard let d = drafts[k] else { return }
        let filter = ViewFilter(match: d.match, conditions: d.conditions.filter { !$0.values.isEmpty || $0.op == .contains })
        if let id = d.id { ws.updateRule(id, name: d.name, filter: filter, actions: d.actionRow) }
        else { ws.createRule(team: teamId, kind: kind, name: d.name, filter: filter, actions: d.actionRow) }
        drafts[k] = nil
    }
}

struct RuleDraft: Equatable {
    var id: String?
    var kind: RuleKind
    var name = ""
    var match: ViewFilter.Match = .all
    var conditions: [FilterCondition] = []
    /// Triage rule actions (`team_id`, `state_id`, `assignee_id`, `priority`, `project_id`, `label_ids`).
    var actions: Row = [:]
    /// SLA rules: the window, or nil to remove the SLA.
    var duration: SLADuration? = SLADuration(24, .hours)

    init(kind: RuleKind) { self.kind = kind }

    init(rule r: TeamRule) {
        id = r.id; kind = r.kind; name = r.name; match = r.filter.match; conditions = r.filter.conditions
        actions = r.kind == .triage ? r.actions : [:]
        duration = r.kind == .sla ? r.slaDuration : nil
    }

    var actionRow: Row {
        guard kind == .sla else { return actions }
        return ["sla": duration?.json ?? .string("remove")]
    }
}

/// Fields a rule condition can test.
private let ruleFields: [FilterCondition.Field] = [.priority, .label, .status, .assignee, .creator, .project, .origin, .source, .title]

// MARK: Sections

/// Team settings › Triage rules: what happens to an issue when it lands in this team's triage.
struct TriageRulesSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let list = ws.rules(team: teamId, kind: .triage)
        let conflicts = ws.triageRuleConflicts(team: teamId)
        SettingsSection(title: "Triage rules", detail: "When an issue lands in this team's triage, every matching rule applies, top to bottom. If two rules set the same property, the one higher up wins. A rule that moves an issue to another team runs that team's rules too.") {
            RuleList(teamId: teamId, kind: .triage, rules: list, conflicts: conflicts)
        }
    }
}

/// Team settings › SLAs: deadlines attached by rules, the work week and when the clock starts.
struct SLASettingsSection: View {
    @Environment(AppModel.self) private var app
    let teamId: String

    var body: some View {
        let ws = app.workspace
        let team = ws.teams[teamId]
        let on = team?.slaEnabled ?? false
        SettingsSection(title: "SLAs", detail: "Deadlines for issues that need an answer in time. The first matching rule sets the deadline when an issue is created or changes; an issue no rule matches has none.") {
            SettingsRow(label: "Enable SLAs", detail: on ? "Issues show an SLA icon that warms as the deadline nears." : "Turning SLAs on adds two rules to start from: urgent issues in 24 hours, high priority in a week.", last: !on) {
                Toggle("Enable SLAs", isOn: Binding(get: { on }, set: { ws.setSLAEnabled(team: teamId, $0) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
            }
            if on {
                SettingsRow(label: "Business days", detail: "Business-day deadlines count only these days, in the team's time zone (\(team?.timezone ?? "UTC")).") {
                    Picker("", selection: Binding(get: { team?.slaWorkWeek ?? .monFri }, set: { ws.setSLAWorkWeek(team: teamId, $0) })) {
                        ForEach(SLAWorkWeek.allCases, id: \.self) { Text($0.title).tag($0) }
                    }
                    .labelsHidden().fixedSize()
                }
                SettingsRow(label: "Start when the issue is created", detail: "Otherwise the clock starts when the issue leaves triage.") {
                    Toggle("Start when the issue is created", isOn: Binding(get: { team?.slaStartAtCreation ?? false }, set: { ws.setSLAStartsAtCreation(team: teamId, $0) }))
                        .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small)
                }
                RuleList(teamId: teamId, kind: .sla, rules: ws.rules(team: teamId, kind: .sla), conflicts: [:])
            }
        }
    }
}

/// The rules of one list, the inline editor, and "New rule".
private struct RuleList: View {
    @Environment(AppModel.self) private var app
    let teamId: String
    let kind: RuleKind
    let rules: [TeamRule]
    let conflicts: [String: String]

    var body: some View {
        let ui = RulesUI.shared
        let draft = ui.drafts[RulesUI.key(teamId, kind)]
        ForEach(Array(rules.enumerated()), id: \.element.id) { i, r in
            if draft?.id == r.id {
                RuleEditor(teamId: teamId, kind: kind)
            } else {
                RuleRow(rule: r, index: i, count: rules.count, conflict: conflicts[r.id])
            }
        }
        if let draft, draft.id == nil {
            RuleEditor(teamId: teamId, kind: kind)
        } else {
            SettingsRow(label: rules.isEmpty ? (kind == .triage ? "No triage rules yet" : "No SLA rules yet") : "Add another", last: true) {
                Button(kind == .triage ? "New rule…" : "New SLA rule…") { ui.start(app.workspace, team: teamId, kind: kind) }
            }
        }
    }
}

private struct RuleRow: View {
    @Environment(AppModel.self) private var app
    let rule: TeamRule
    let index: Int
    let count: Int
    let conflict: String?

    var body: some View {
        let ws = app.workspace
        HStack(alignment: .top, spacing: 12) {
            Text("\(index + 1)").font(.inter(12, .medium)).foregroundStyle(Color.cText3).monospacedDigit()
                .frame(width: 18, height: 18).background(Color.cHover, in: RoundedRectangle(cornerRadius: 4)).padding(.top, 1)
            VStack(alignment: .leading, spacing: 3) {
                Text(rule.name.isEmpty ? ws.ruleActionsText(rule) : rule.name).font(.inter(13, .medium))
                    .foregroundStyle(rule.enabled ? Color.cText : Color.cText3)
                HStack(alignment: .firstTextBaseline, spacing: 4) {
                    Text("If").foregroundStyle(Color.cText3)
                    Text(conditionText(ws)).foregroundStyle(Color.cText2)
                }
                .font(.inter(12))
                HStack(alignment: .firstTextBaseline, spacing: 4) {
                    Text("Then").foregroundStyle(Color.cText3)
                    Text(ws.ruleActionsText(rule)).foregroundStyle(Color.cText2)
                }
                .font(.inter(12))
                if let conflict {
                    HStack(alignment: .firstTextBaseline, spacing: 5) {
                        Image(systemName: "exclamationmark.triangle.fill").font(.system(size: 10)).foregroundStyle(Color(hexString: "#F2994A"))
                        Text(conflict).font(.inter(12)).foregroundStyle(Color(hexString: "#C86F1E")).fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(.top, 2)
                }
            }
            Spacer(minLength: 8)
            HStack(spacing: 6) {
                Button { ws.moveRule(rule.id, by: -1) } label: { Image(systemName: "chevron.up").font(.system(size: 10, weight: .semibold)) }
                    .buttonStyle(.plain).foregroundStyle(Color.cText3).disabled(index == 0).help("Run earlier")
                Button { ws.moveRule(rule.id, by: 1) } label: { Image(systemName: "chevron.down").font(.system(size: 10, weight: .semibold)) }
                    .buttonStyle(.plain).foregroundStyle(Color.cText3).disabled(index == count - 1).help("Run later")
                Button("Edit") { RulesUI.shared.start(ws, team: rule.teamId, kind: rule.kind, editing: rule.id) }.controlSize(.small)
                Toggle("Run \(rule.name.isEmpty ? app.workspace.ruleActionsText(rule) : rule.name)", isOn: Binding(get: { rule.enabled }, set: { ws.updateRule(rule.id, enabled: $0) }))
                    .labelsHidden().toggleStyle(.tangentSwitch).controlSize(.small).help(rule.enabled ? "On" : "Off")
                Button { ws.deleteRule(rule.id) } label: { Glyph(name: "trash-2", size: 13).foregroundStyle(Color.cText3) }
                    .buttonStyle(.plain).help("Delete rule")
            }
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
        .overlay(alignment: .bottom) { SettingsDivider() }
    }

    private func conditionText(_ ws: Workspace) -> String {
        let parts = rule.filter.conditions.map { c in
            let (op, value) = app.conditionText(c)
            return "\(c.field.title.lowercased()) \(op) \(value)"
        }
        if parts.isEmpty { return rule.kind == .triage ? "any issue arrives" : "any issue" }
        return parts.joined(separator: rule.filter.match == .all ? " and " : " or ")
    }
}

// MARK: Editor

private struct RuleEditor: View {
    @Environment(AppModel.self) private var app
    let teamId: String
    let kind: RuleKind
    @State private var customValue = "8"
    @State private var customUnit: SLAUnit = .hours

    private var key: String { RulesUI.key(teamId, kind) }
    private var draft: RuleDraft { RulesUI.shared.drafts[key] ?? RuleDraft(kind: kind) }
    private func edit(_ change: (inout RuleDraft) -> Void) {
        var d = draft
        change(&d)
        RulesUI.shared.drafts[key] = d
    }

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 12) {
            TextField("Rule name", text: Binding(get: { draft.name }, set: { v in edit { $0.name = v } }))
                .textFieldStyle(.plain).font(.inter(13, .medium)).padding(.horizontal, 9).frame(height: 28)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                .frame(maxWidth: 320)
            HStack(spacing: 6) {
                Text("If an issue matches").font(.inter(12.5)).foregroundStyle(Color.cText2)
                Picker("", selection: Binding(get: { draft.match }, set: { v in edit { $0.match = v } })) {
                    Text("all").tag(ViewFilter.Match.all)
                    Text("any").tag(ViewFilter.Match.any)
                }
                .labelsHidden().pickerStyle(.segmented).fixedSize()
                Text("of these conditions").font(.inter(12.5)).foregroundStyle(Color.cText2)
            }
            ForEach(Array(draft.conditions.enumerated()), id: \.offset) { i, c in
                conditionRow(i, c)
            }
            Menu {
                // Salesforce case properties too, once an issue links a case (INT-66).
                ForEach(ruleFields + (ws.hasSalesforceCases ? FilterCondition.Field.salesforceCase : []), id: \.self) { f in
                    Button(f.title) { edit { $0.conditions.append(FilterCondition(f, f == .title ? .contains : .in, f == .title ? [""] : [])) } }
                }
            } label: {
                Label { Text("Add condition") } icon: { Glyph(name: "plus", size: 12) }.font(.inter(12.5)).foregroundStyle(Color.cText2)
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            Text("Then").font(.inter(12.5)).foregroundStyle(Color.cText2).padding(.top, 2)
            if kind == .triage { triageActions(ws) } else { slaAction }
            HStack {
                Spacer()
                Button("Cancel") { RulesUI.shared.drafts[key] = nil }.controlSize(.small)
                Button(draft.id == nil ? "Create rule" : "Save rule") { RulesUI.shared.save(ws, team: teamId, kind: kind) }
                    .controlSize(.small).keyboardShortcut(.defaultAction)
            }
        }
        .padding(14)
        .background(Color.cHover.opacity(0.6))
        .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
    }

    @ViewBuilder private func conditionRow(_ i: Int, _ c: FilterCondition) -> some View {
        HStack(spacing: 8) {
            Text(c.field.title).font(.inter(12.5)).foregroundStyle(Color.cText2).frame(width: 90, alignment: .leading)
            if c.field == .title {
                Text("contains").font(.inter(12.5)).foregroundStyle(Color.cText3)
                TextField("text", text: Binding(get: { c.values.first.flatMap { $0 } ?? "" }, set: { v in edit { $0.conditions[i].values = [v] } }))
                    .textFieldStyle(.plain).font(.inter(12.5)).frame(width: 180)
            } else {
                Text(c.values.count > 1 ? "is any of" : "is").font(.inter(12.5)).foregroundStyle(Color.cText3)
                Menu {
                    ForEach(app.filterOptions(c.field).filter { $0.preset == nil }) { o in
                        Button {
                            edit { d in
                                if let j = d.conditions[i].values.firstIndex(of: o.value) { d.conditions[i].values.remove(at: j) } else { d.conditions[i].values.append(o.value) }
                            }
                        } label: {
                            if c.values.contains(o.value) { Label(o.title, systemImage: "checkmark") } else { Text(o.title) }
                        }
                    }
                } label: {
                    Text(c.values.isEmpty ? "Choose…" : app.conditionText(c).value).font(.inter(12.5)).foregroundStyle(Color.cText).lineLimit(1)
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            Spacer(minLength: 4)
            Button { edit { $0.conditions.remove(at: i) } } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain).help("Remove condition")
        }
        .padding(.horizontal, 10).frame(height: 30)
        .background(RoundedRectangle(cornerRadius: 6).fill(Color.cPanelRaised))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    @ViewBuilder private func triageActions(_ ws: Workspace) -> some View {
        let a = draft.actions
        let target = a["team_id"]?.string ?? teamId
        let set: (String, JSON?) -> Void = { k, v in edit { $0.actions[k] = v } }
        HStack(spacing: 6) {
            Menu {
                Button("Keep in this team") { set("team_id", nil); set("state_id", nil) }
                ForEach(ws.sortedTeams.filter { $0.id != teamId }) { t in Button(t.name) { set("team_id", .string(t.id)); set("state_id", nil) } }
            } label: { Chip { Glyph(name: "users", size: 13); Text(a["team_id"]?.string.flatMap { ws.teams[$0]?.name }.map { "Move to \($0)" } ?? "Team") } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            Menu {
                Button("Keep status") { set("state_id", nil) }
                ForEach(ws.teamStates(target)) { s in Button(s.name) { set("state_id", .string(s.id)) } }
            } label: { Chip { StatusIcon(state: a["state_id"]?.string.flatMap { ws.states[$0] }, size: 13); Text(a["state_id"]?.string.flatMap { ws.states[$0]?.name } ?? "Status") } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            Menu {
                Button("Keep priority") { set("priority", nil) }
                ForEach(Priority.menuOrder, id: \.self) { p in Button(p.title) { set("priority", .from(p.rawValue)) } }
            } label: { Chip { PriorityIcon(priority: a["priority"]?.int.flatMap(Priority.init(rawValue:)) ?? .none, size: 13); Text(a["priority"]?.int.flatMap(Priority.init(rawValue:))?.title ?? "Priority") } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            Menu {
                Button("Keep assignee") { set("assignee_id", nil) }
                ForEach(ws.assignablePeople(teams: [target])) { u in Button(u.name) { set("assignee_id", .string(u.id)) } }
            } label: { Chip { Glyph(name: "user-round", size: 13); Text(a["assignee_id"]?.string.flatMap { ws.users[$0]?.name } ?? "Assignee") } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            Menu {
                ForEach(ws.sortedLabelsGrouped.filter { !$0.isGroup && !$0.isArchived && ($0.teamId == nil || $0.teamId == target) }) { l in
                    let on = a["label_ids"]?.array?.contains(.string(l.id)) ?? false
                    Button { edit { d in
                        var ids = d.actions["label_ids"]?.array ?? []
                        if let j = ids.firstIndex(of: .string(l.id)) { ids.remove(at: j) } else { ids.append(.string(l.id)) }
                        d.actions["label_ids"] = ids.isEmpty ? nil : .array(ids)
                    } } label: { if on { Label(l.name, systemImage: "checkmark") } else { Text(l.name) } }
                }
            } label: {
                let names = (a["label_ids"]?.array ?? []).compactMap(\.string).compactMap { ws.labels[$0]?.name }
                Chip { Glyph(name: "tag", size: 13); Text(names.isEmpty ? "Add labels" : "Add " + names.joined(separator: ", ")) }
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            // AUTO-43: delegate to an installed agent; it works as the teammate a rule or triage
            // responsibility assigns on arrival.
            Menu {
                Button("No agent") { set("delegate_id", nil) }
                ForEach(AgentSessionRules.agents(Array(ws.users.values), team: target)) { u in Button(u.name) { set("delegate_id", .string(u.id)) } }
            } label: { Chip { Glyph(name: "zap", size: 13); Text(a["delegate_id"]?.string.flatMap { ws.users[$0]?.name }.map { "Delegate to \($0)" } ?? "Delegate") } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .help("Hand the issue to an agent. It works with the identity of the teammate a rule or triage responsibility assigns; an assignment made by hand doesn't count.")
            Menu {
                Button("Keep project") { set("project_id", nil) }
                ForEach(ws.projects(team: target)) { p in Button(p.name) { set("project_id", .string(p.id)) } }
            } label: { Chip { Glyph(name: "box", size: 13); Text(a["project_id"]?.string.flatMap { ws.projects[$0]?.name } ?? "Project") } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
    }

    @ViewBuilder private var slaAction: some View {
        HStack(spacing: 8) {
            Menu {
                ForEach(SLADuration.presets, id: \.self) { d in Button("Deadline in \(d.title)") { edit { $0.duration = d } } }
                Divider()
                Button("Remove the SLA") { edit { $0.duration = nil } }
            } label: {
                Chip { SLARing(status: draft.duration == nil ? nil : .lowRisk, elapsed: 0.25, size: 13); Text(draft.duration.map { "Deadline in \($0.title)" } ?? "Remove the SLA") }
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            Text("or").font(.inter(12.5)).foregroundStyle(Color.cText3)
            TextField("", text: $customValue).textFieldStyle(.roundedBorder).frame(width: 46).font(.inter(12.5))
            Picker("", selection: $customUnit) { ForEach(SLAUnit.allCases, id: \.self) { Text($0.title(2)).tag($0) } }.labelsHidden().fixedSize()
            Button("Use") { if let v = Int(customValue), v > 0 { edit { $0.duration = SLADuration(v, customUnit) } } }.controlSize(.small)
        }
    }
}

// MARK: SLA icon and property

/// The SLA icon: a ring that fills as the window passes, coloured by risk.
struct SLARing: View {
    let status: SLAStatus?
    var elapsed: Double
    var size: CGFloat = 14

    var body: some View {
        let color = Color(hexString: status?.color ?? "#8A8F98")
        ZStack {
            Circle().strokeBorder(color, lineWidth: max(1.2, size / 10))
            if status == .achieved {
                Image(systemName: "checkmark").font(.system(size: size * 0.5, weight: .bold)).foregroundStyle(color)
            } else {
                SLAWedge(fraction: elapsed).fill(color).padding(size * 0.22)
            }
        }
        .frame(width: size, height: size)
        .accessibilityLabel(status?.title ?? "No SLA")
    }
}

private struct SLAWedge: Shape {
    var fraction: Double
    func path(in r: CGRect) -> Path {
        var p = Path()
        let c = CGPoint(x: r.midX, y: r.midY)
        guard fraction > 0 else { return p }
        p.move(to: c)
        p.addArc(center: c, radius: r.width / 2, startAngle: .degrees(-90), endAngle: .degrees(-90 + 360 * min(1, fraction)), clockwise: false)
        p.closeSubpath()
        return p
    }
}

/// An issue's SLA in its properties: the ring, the time left, and a menu to set one by hand
/// (it replaces the due date) or remove it.
struct SLAChip: View {
    @Environment(AppModel.self) private var app
    let issue: Issue

    var body: some View {
        let ws = app.workspace
        let status = ws.slaStatus(issue)
        Menu {
            ForEach([SLADuration(4, .hours), SLADuration(24, .hours), SLADuration(3, .days), SLADuration(1, .weeks)], id: \.self) { d in
                Button("Deadline in \(d.title)") { ws.setManualSLA(issue.id, breachesAt: Date().addingTimeInterval(Self.seconds(d))) }
            }
            if issue.slaBreachesAt != nil {
                Divider()
                Button("Remove SLA") { ws.removeSLA(issue.id) }
            }
        } label: {
            Chip {
                SLARing(status: status, elapsed: ws.slaElapsed(issue), size: 13)
                Text(status.map { s in s == .lowRisk || s == .mediumRisk || s == .highRisk ? "\(ws.slaShortText(issue) ?? "") left" : s.title } ?? "Set SLA")
                    .foregroundStyle(status.map { Color(hexString: $0.color) } ?? Color.cText2)
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help(ws.slaDescription(issue) ?? "Set a deadline by hand; it replaces the due date")
    }

    static func seconds(_ d: SLADuration) -> TimeInterval {
        switch d.unit {
        case .hours: TimeInterval(d.value) * 3_600
        case .days, .businessDays: TimeInterval(d.value) * 86_400
        case .weeks: TimeInterval(d.value) * 7 * 86_400
        }
    }
}
