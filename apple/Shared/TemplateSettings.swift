import SwiftUI
import TangentKit

/// Settings › Templates (ISS-44 to ISS-50): the workspace's and each team's issue templates,
/// how many issues each made, each team's default templates for members and for everyone
/// else, and an editor for presets, starter text, sub-issues and form inputs.
struct TemplatesSettings: View {
    @Environment(AppModel.self) private var app
    private var ui: TemplateUI { .shared }
    @State private var notice: String?
    private var editing: TemplateForm? {
        get { ui.editing }
        nonmutating set { ui.editing = newValue }
    }

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text("Templates").font(.inter(22, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                BarButton(title: "New template", glyph: "plus") {
                    editing = TemplateForm(teamId: ws.composerTeam(preferring: [app.destination.teamId]))
                }
            }
            .padding(.bottom, 6)
            Text("Templates preset an issue's fields and starter text. Write {{a prompt}} in the text to tell people what to fill in; prompts left untouched are removed when the issue is created. Workspace templates work in every team, so they cannot set a team's status, cycle, estimate or labels.")
                .font(.inter(12.5)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
                .padding(.bottom, 18)

            if let n = notice ?? ws.lastError {
                HStack(spacing: 8) {
                    Glyph(name: "octagon-x", size: 13)
                    Text(n).font(.inter(12.5)).fixedSize(horizontal: false, vertical: true)
                    Spacer()
                    Button { notice = nil; ws.lastError = nil } label: { Image(systemName: "xmark").font(.system(size: 10, weight: .medium)) }.buttonStyle(.plain)
                }
                .foregroundStyle(Color.cText2)
                .padding(.horizontal, 12).padding(.vertical, 8)
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Color.cBorder, lineWidth: 1))
                .padding(.bottom, 12)
            }

            if let form = editing {
                TemplateEditor(form: form, onDone: { editing = nil }, onCancel: { editing = nil }).id(form.id ?? "new")
                    .padding(.bottom, 32)
            }

            let groups: [(String, String?, [IssueTemplate])] = [("Workspace", nil, ws.sortedTemplates.filter { $0.teamId == nil })]
                // Every team, so a retired or deleted team's templates can still be edited or removed.
                + ws.allTeamsSorted.map { team in (team.name, team.id, ws.sortedTemplates.filter { $0.teamId == team.id }) }.filter { !$0.2.isEmpty }
            ForEach(groups, id: \.0) { name, teamId, list in
                // A team that keeps its templates with owners (MEM-11): read-only for everyone else.
                let locked = teamId.flatMap { ws.teams[$0] }.map { !TeamRules.mayEdit(ws, team: $0, area: .templates) } ?? false
                SettingsSection(title: name, detail: teamId == nil ? "Usable in every team." : locked ? "Only this team's owners and workspace admins can change its templates." : nil) {
                    if list.isEmpty {
                        Text("No workspace templates yet").font(.inter(12.5)).foregroundStyle(Color.cText3)
                            .frame(maxWidth: .infinity, alignment: .leading).padding(14)
                    }
                    ForEach(Array(list.enumerated()), id: \.element.id) { i, t in
                        row(t, last: i == list.count - 1)
                    }
                }
                .disabled(locked)
            }

            // Project and page templates (ProjectTemplateViews.swift).
            ProjectTemplatesSection()
            DocumentTemplatesSection()

            SettingsSection(title: "Default templates",
                            detail: "Applied whenever someone starts a new issue in the team: one for its members, one for everyone else (for example, an intake form). New projects in the team start from its project template.") {
                let teams = ws.sortedTeams
                ForEach(Array(teams.enumerated()), id: \.element.id) { i, team in
                    SettingsRow(label: team.name, last: i == teams.count - 1) {
                        HStack(spacing: 10) {
                            defaultMenu(team, nonmembers: false)
                            defaultMenu(team, nonmembers: true)
                            DefaultProjectTemplateMenu(team: team)
                        }
                    }
                }
            }
            .id("default-templates")
        }
        .task { await IntakeEmailUI.shared.load(app) }
    }

    private func row(_ t: IssueTemplate, last: Bool) -> some View {
        let ws = app.workspace
        let used = ws.templateUsage[t.id] ?? 0
        return HStack(alignment: .center, spacing: 12) {
            Glyph(name: t.isForm ? "list" : "copy", size: 14).foregroundStyle(Color.cText2)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(t.name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    if t.isForm { tag("Form") }
                    if !t.children.isEmpty { tag("\(t.children.count) sub-issue\(t.children.count == 1 ? "" : "s")") }
                }
                Text([t.summary ?? "", used == 0 ? "Not used yet" : "\(used) issue\(used == 1 ? "" : "s") made from it"].filter { !$0.isEmpty }.joined(separator: " · "))
                    .font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
                // Its intake address (ISS-05): email there files an issue with this template.
                if let address = IntakeEmailUI.shared.list?.template(t.id) {
                    HStack(spacing: 4) {
                        Text("Email:").font(.inter(12)).foregroundStyle(Color.cText3)
                        IntakeAddressText(address: address)
                    }
                }
            }
            Spacer(minLength: 12)
            Button("Edit") { editing = TemplateForm(t) }.buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            Menu {
                Button("New issue from this template") {
                    app.startNewIssue(teamId: t.teamId ?? app.destination.teamId, resume: false)
                    app.applyComposerTemplate(t.id)
                }
                Button("Copy new-issue link") { if app.copyNewIssueLink(template: t.id) != nil { notice = nil } }
                if !t.isForm { intakeMenu(t) }
                if used > 0, let team = t.teamId ?? ws.issues(fromTemplate: t.id).first?.teamId {
                    Button("Show issues made from it") {
                        app.go(.team(team))
                        app.scope = .all
                        app.applyFilterOption(.template, FilterOption(value: t.id, title: t.name, icon: .glyph("copy")))
                    }
                }
                Divider()
                Button("Delete template", role: .destructive) { ws.deleteTemplate(t.id) }
            } label: {
                Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3).frame(width: 24, height: 24)
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        }
        .padding(.horizontal, 14).padding(.vertical, 6).frame(minHeight: 52)
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }

    /// "Configure email address": turn the template's intake address on or off. A workspace
    /// template asks which team its emailed issues go to.
    @ViewBuilder private func intakeMenu(_ t: IssueTemplate) -> some View {
        let intake = IntakeEmailUI.shared
        if intake.list?.template(t.id) != nil {
            Button("Turn off email address") { Task { notice = await intake.setTemplate(app, template: t.id, on: false) } }
        } else if let team = t.teamId {
            Button("Configure email address") { Task { notice = await intake.setTemplate(app, template: t.id, on: true, team: team) } }
        } else {
            Menu("Configure email address") {
                ForEach(app.workspace.sortedTeams) { team in
                    Button("Issues go to \(team.name)") { Task { notice = await intake.setTemplate(app, template: t.id, on: true, team: team.id) } }
                }
            }
        }
    }

    private func tag(_ s: String) -> some View {
        Text(s).font(.inter(11, .medium)).foregroundStyle(Color.cText2)
            .padding(.horizontal, 6).frame(height: 18)
            .background(Color.cHover, in: RoundedRectangle(cornerRadius: 4))
    }

    private func defaultMenu(_ team: Team, nonmembers: Bool) -> some View {
        let ws = app.workspace
        let current = (nonmembers ? team.nonmemberTemplateId : team.defaultTemplateId).flatMap { ws.templates[$0] }
        return Menu {
            Button("None") { ws.setDefaultTemplate(team: team.id, nil, nonmembers: nonmembers) }
            Divider()
            ForEach(ws.templates(for: team.id)) { t in
                Button(t.name) { ws.setDefaultTemplate(team: team.id, t.id, nonmembers: nonmembers) }
            }
        } label: {
            Chip {
                Text(nonmembers ? "Everyone else:" : "Members:").foregroundStyle(Color.cText3)
                Text(current?.name ?? "None")
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

/// The template being edited, kept outside the view so the editor can be opened from anywhere.
@Observable
@MainActor
final class TemplateUI {
    static let shared = TemplateUI()
    var editing: TemplateForm?
}

// What the editor holds, and its rules for changing team, project, milestone and estimate,
// live in the kit (`TangentKit/TemplateForm.swift`).

struct TemplateEditor: View {
    @Environment(AppModel.self) private var app
    @State var form: TemplateForm
    let onDone: () -> Void
    let onCancel: () -> Void

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(form.id == nil ? "New template" : "Edit template").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                Picker("", selection: $form.isForm) {
                    Text("Standard").tag(false)
                    Text("Form").tag(true)
                }
                .pickerStyle(.segmented).labelsHidden().fixedSize()
            }
            HStack(spacing: 10) {
                field("Name", $form.name, width: 220)
                Menu {
                    Button("Workspace (every team)") { form.setTeam(nil, in: ws) }
                    Divider()
                    ForEach(ws.sortedTeams) { t in Button(t.name) { form.setTeam(t.id, in: ws) } }
                } label: {
                    Chip { Glyph(name: "users", size: 13); Text(form.teamId.flatMap { ws.teams[$0]?.name } ?? "Workspace") }
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            }
            field("Description (shown in the template list)", $form.summary)

            if form.isForm {
                formInputs
            } else {
                field("Issue title it starts with", $form.title)
                VStack(alignment: .leading, spacing: 6) {
                    Text("Starter description").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                    MarkdownEditor(text: $form.body, placeholder: "## What happened\n{{Describe what you saw}}", size: 13.5, name: "template-body", prompts: true)
                        .frame(minHeight: 90, maxHeight: 220, alignment: .top)
                        .clipped()
                        .padding(8)
                        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                }
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Preset fields").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                presets
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Sub-issues created with it").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
                ForEach(form.children.indices, id: \.self) { i in
                    HStack(spacing: 8) {
                        Glyph(name: "corner-down-right", size: 13).foregroundStyle(Color.cText3)
                        TextField("Sub-issue title", text: Binding(get: { form.children[safe: i]?.title ?? "" }, set: { if form.children.indices.contains(i) { form.children[i].title = $0 } }))
                            .textFieldStyle(.plain).font(.inter(13))
                        Button { form.children.remove(at: i) } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
                    }
                    .padding(.horizontal, 9).frame(height: 30)
                    .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
                }
                Button { form.children.append(TemplateChild(title: "")) } label: {
                    HStack(spacing: 5) { Glyph(name: "plus", size: 12); Text("Add sub-issue") }.font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                }
                .buttonStyle(.plain)
            }

            HStack {
                Spacer()
                Button("Cancel", action: onCancel).buttonStyle(.plain).font(.inter(13, .medium)).foregroundStyle(Color.cText2)
                BarButton(title: form.id == nil ? "Create template" : "Save template", prominent: true) { save() }
                    .disabled(form.name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
        .padding(16)
        .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private func save() {
        app.workspace.saveTemplate(form)
        onDone()
    }

    private func field(_ placeholder: String, _ text: Binding<String>, width: CGFloat? = nil) -> some View {
        TextField(placeholder, text: text).textFieldStyle(.plain).font(.inter(13))
            .padding(.horizontal, 9).frame(height: 30).frame(maxWidth: width ?? .infinity)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    private var presets: some View {
        let ws = app.workspace
        let v = form.fields
        // Wraps onto a second line rather than running past the card's edge.
        return FlowLayout(spacing: 6) {
                if let team = form.teamId {
                    StatusMenu(teamId: team, stateId: v.stateId) { form.fields.stateId = $0 }
                }
                PriorityMenu(priority: Priority(rawValue: v.priority ?? 0) ?? .none) { form.fields.priority = $0 == .none ? nil : $0.rawValue }
                AssigneeMenu(assigneeId: v.assigneeId, teamId: form.teamId) { form.fields.assigneeId = $0 }
                // The agent its issues are delegated to (ISS-47); agents that work in the template's team.
                let agents = form.agentOptions(in: ws)
                if !agents.isEmpty || v.delegateId != nil {
                    TemplateDelegateChip(delegateId: v.delegateId, agents: agents, unavailable: form.unavailableAgent(in: ws)) { form.fields.delegateId = $0 }
                }
                LabelsMenu(labelIds: v.labelIds ?? [], teamId: form.teamId) { id in
                    // Workspace templates take workspace labels only.
                    guard form.teamId != nil || ws.labels[id]?.teamId == nil else { return }
                    form.fields.labelIds = ws.labelsAfterToggle(v.labelIds ?? [], id)
                }
                ProjectMenu(teamId: form.teamId ?? "", projectId: v.projectId) { form.setProject($0, in: ws) }
                if v.projectId != nil {
                    MilestoneMenu(projectId: v.projectId, milestoneId: v.milestoneId) { form.setMilestone($0, in: ws) }
                }
                if let team = form.teamId, ws.teams[team]?.cyclesEnabled == true {
                    CycleMenu(teamId: team, cycleId: v.cycleId) { form.fields.cycleId = $0 }
                }
                // Estimates follow the team's scale; workspace templates cannot preset one.
                if let options = form.estimateOptions(in: ws) {
                    Menu {
                        Button("No estimate") { form.setEstimate(nil, in: ws) }
                        Divider()
                        ForEach(options.values, id: \.self) { e in
                            Button(EstimatePalette.title(e, scale: options.scale)) { form.setEstimate(e, in: ws) }
                        }
                    } label: {
                        Chip {
                            Image(systemName: "triangle").font(.system(size: 10))
                            Text(v.estimate.map { EstimatePalette.title($0, scale: options.scale) } ?? "Estimate")
                        }
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                }
                TemplateDueDateChip(dueDate: v.dueDate) { form.setDueDate($0) }
                if !v.isEmpty {
                    Button("Clear") { form.fields = IssuePresets() }.buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText3).frame(height: 24)
                }
        }
    }

    private var formInputs: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Form inputs").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
            Text("Answers mapped to a field fill it; the rest go into the description under their label.")
                .font(.inter(11.5)).foregroundStyle(Color.cText3)
            ForEach(form.form.indices, id: \.self) { i in
                if form.form.indices.contains(i) { inputRow(i) }
            }
            Button {
                form.form.append(FormInput(id: "q" + UUID().uuidString.prefix(6).lowercased(), label: "", kind: .text))
            } label: {
                HStack(spacing: 5) { Glyph(name: "plus", size: 12); Text("Add input") }.font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
            }
            .buttonStyle(.plain)
        }
    }

    private func inputRow(_ i: Int) -> some View {
        let input = form.form[i]
        func bind<T>(_ kp: WritableKeyPath<FormInput, T>) -> Binding<T> {
            Binding(get: { form.form[safe: i]?[keyPath: kp] ?? input[keyPath: kp] }, set: { if form.form.indices.contains(i) { form.form[i][keyPath: kp] = $0 } })
        }
        let choice = input.kind == .dropdown || input.kind == .checkboxes
        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                TextField(input.kind == .instructions ? "Text for the person filing" : "Question", text: bind(\.label))
                    .textFieldStyle(.plain).font(.inter(13))
                Menu {
                    ForEach(FormInput.Kind.allCases, id: \.self) { k in Button(k.title) { form.form[i].kind = k; if k == .instructions { form.form[i].required = false }; if !k.canFillField { form.form[i].mapsTo = nil } } }
                } label: { Chip { Text(input.kind.title) } }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                if input.kind != .instructions {
                    Toggle("Required", isOn: bind(\.required)).toggleStyle(.tangentSwitch).controlSize(.mini).font(.inter(12)).fixedSize()
                    if input.kind.canFillField { Menu {
                        Button("Description section") { form.form[i].mapsTo = nil }
                        ForEach(FormInput.Target.allCases, id: \.self) { t in Button(Self.targetTitle(t)) { form.form[i].mapsTo = t } }
                    } label: { Chip { Text("Fills:").foregroundStyle(Color.cText3); Text(input.mapsTo.map(Self.targetTitle) ?? "Description section") } }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize() }
                }
                Button { form.form.remove(at: i) } label: { Glyph(name: "x", size: 12).foregroundStyle(Color.cText3) }.buttonStyle(.plain)
            }
            if choice {
                TextField("Options, separated by commas", text: Binding(get: { (form.form[safe: i]?.options ?? []).joined(separator: ", ") },
                                                                       set: { v in if form.form.indices.contains(i) { form.form[i].options = v.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty } } }))
                    .textFieldStyle(.plain).font(.inter(12.5)).foregroundStyle(Color.cText2)
            }
        }
        .padding(10)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
    }

    static func targetTitle(_ t: FormInput.Target) -> String {
        switch t {
        case .title: "Title"
        case .description: "Description"
        case .priority: "Priority"
        case .labels: "Labels"
        case .dueDate: "Due date"
        case .estimate: "Estimate"
        case .customer: "Customer"
        }
    }
}

/// The due-date preset: a calendar to pick a day, and a way to remove it.
/// A template's agent preset: issues made from it are delegated to that agent. An agent that
/// can no longer be preset (uninstalled, mention-only, out of reach) shows as unavailable with
/// the reason; saving drops it (`TemplateForm.droppingUnavailableAgents`).
struct TemplateDelegateChip: View {
    @Environment(AppModel.self) private var app
    let delegateId: String?
    let agents: [User]
    var unavailable: TemplateForm.UnavailableAgent? = nil
    let onPick: (String?) -> Void

    var body: some View {
        let agent = delegateId.flatMap { app.workspace.users[$0] }
        Menu {
            Button("No agent") { onPick(nil) }
            Divider()
            ForEach(agents) { a in Button(a.name) { onPick(a.id) } }
        } label: {
            Chip {
                if let unavailable {
                    Image(systemName: "exclamationmark.triangle").font(.system(size: 10)).foregroundStyle(Color.cText3)
                    Text(unavailable.name).strikethrough().foregroundStyle(Color.cText3)
                    Text("Unavailable").foregroundStyle(Color.cText3)
                } else {
                    AgentAvatar(user: agent, size: 16)
                    Text(agent?.name ?? "Agent").foregroundStyle(agent == nil ? Color.cText3 : Color.cText)
                }
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help(unavailable?.reason ?? "Issues made from this template are delegated to this agent. The assignee stays responsible.")
        .accessibilityLabel(unavailable.map { "Agent \($0.name), unavailable" } ?? "Agent \(agent?.name ?? "none")")
        .accessibilityHint(unavailable?.reason ?? "")
    }
}

struct TemplateDueDateChip: View {
    let dueDate: String?
    let onPick: (Date?) -> Void
    @State private var open = false

    var body: some View {
        Button { open.toggle() } label: {
            Chip {
                Glyph(name: "calendar-clock", size: 13).foregroundStyle(Color.cText2)
                Text(dueDate.flatMap { DueBadge.parseDay($0) }.map(DateText.short) ?? "Due date")
            }
        }
        .buttonStyle(.plain)
        .help("Due date the issue starts with")
        .panelPopover(isPresented: $open) {
            VStack(alignment: .leading, spacing: 8) {
                DatePicker("", selection: Binding(get: { dueDate.flatMap { DueBadge.parseDay($0) } ?? Date() }, set: { onPick($0) }),
                           displayedComponents: .date)
                    .datePickerStyle(.graphical).labelsHidden()
                if dueDate != nil {
                    Button("Remove due date") { onPick(nil); open = false }.font(.inter(12.5))
                }
            }
            .padding(12)
        }
    }
}

private extension Array {
    subscript(safe i: Int) -> Element? { indices.contains(i) ? self[i] : nil }
}
