import SwiftUI
import TangentKit

// Project templates (PROJ-34 to PROJ-37) and page templates (DOC-11): the New project dialog
// with its template picker, the Project templates and Page templates sections of
// Settings › Templates (edit, rename, duplicate, delete), each team's default project template,
// and the template strip on a new, empty page. The rules live in the kit
// (`TangentKit/ProjectTemplates.swift`); the server makes a template's milestones and issues.

/// State the New project dialog and the template settings share, so the command menu and
/// automation can open them from anywhere.
@Observable
@MainActor
final class ProjectTemplateUI {
    static let shared = ProjectTemplateUI()
    /// The New project dialog is open.
    var creating = false
    var draft = NewProjectDraft()
    /// The team page the dialog was opened from.
    var team: String?
    var editingProject: ProjectTemplateForm?
    var editingDocument: DocumentTemplateForm?
    /// A template row whose name is being edited in place (`kind/id`).
    var renaming: String?
    /// Bumped when automation changes an open editor's form, so the editor reloads it.
    var editorRevision = 0
    /// The template whose Delete waits for confirmation (`p/<id>` or `d/<id>`).
    var deleting: String?

    /// The question for the template waiting to be deleted.
    func deletePrompt(in ws: Workspace) -> TemplateDeletePrompt? {
        guard let key = deleting else { return nil }
        let id = String(key.dropFirst(2))
        if key.hasPrefix("p/") { return ws.projectTemplates[id].map { TemplateDeletePrompt(kind: .project, name: $0.name) } }
        return ws.documentTemplates[id].map { TemplateDeletePrompt(kind: .page, name: $0.name) }
    }

    /// The prompt's Delete.
    func confirmDelete(in ws: Workspace) {
        guard let key = deleting else { return }
        deleting = nil
        let id = String(key.dropFirst(2))
        if key.hasPrefix("p/") { ws.deleteProjectTemplate(id) } else { ws.deleteDocumentTemplate(id) }
    }

    /// An editor's Save.
    func saveProject(_ form: ProjectTemplateForm, in ws: Workspace) {
        var issues = form.issues.filter { !$0.title.trimmingCharacters(in: .whitespaces).isEmpty || $0.templateId != nil }
        for i in issues.indices { issues[i].children = issues[i].children.filter { !$0.title.trimmingCharacters(in: .whitespaces).isEmpty } }
        ws.saveProjectTemplate(id: form.id, name: form.name.trimmingCharacters(in: .whitespaces), summary: form.summary.isEmpty ? nil : form.summary,
                               teamId: form.teamId, project: form.project,
                               milestones: form.milestones.filter { !$0.name.trimmingCharacters(in: .whitespaces).isEmpty }, issues: issues)
        editingProject = nil
    }

    func saveDocument(_ f: DocumentTemplateForm, in ws: Workspace) {
        ws.saveDocumentTemplate(id: f.id, name: f.name.trimmingCharacters(in: .whitespaces), summary: f.summary.isEmpty ? nil : f.summary, teamId: f.teamId,
                                title: f.title.isEmpty ? nil : f.title, icon: f.icon.isEmpty ? nil : f.icon, body: f.body)
        editingDocument = nil
    }

    /// Open the dialog for a project in `team`, starting from `template`, else the team's default.
    func open(team: String?, template: String? = nil, in ws: Workspace) {
        self.team = team
        var d = NewProjectDraft(teamIds: team.map { [$0] } ?? [])
        let start = template.flatMap { ws.projectTemplates[$0] } ?? team.flatMap { ws.defaultProjectTemplate(team: $0) }
        if let start { d = ws.apply(start, to: d) }
        draft = d
        creating = true
    }

    /// "Create project": the project (and with a template, everything the server adds), plus
    /// initiatives picked by hand beyond the template's. Returns the new project's id.
    @discardableResult
    func create(in app: AppModel) -> String? {
        let d = draft
        guard !d.name.trimmingCharacters(in: .whitespaces).isEmpty else { return nil }
        let ws = app.workspace
        let id = ws.createProject(from: d)
        let fromTemplate = Set(d.templateId.flatMap { ws.projectTemplates[$0] }?.project.initiativeIds ?? [])
        for i in d.initiativeIds where !fromTemplate.contains(i) { ws.addProject(id, toInitiative: i) }
        draft = NewProjectDraft()
        team = nil
        creating = false
        app.go(.project(id))
        return id
    }
}

// MARK: New project

struct NewProjectSheet: View {
    @Environment(AppModel.self) private var app
    let teamId: String?
    let done: () -> Void
    private var ui: ProjectTemplateUI { .shared }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            NewProjectHeader(done: done)
            NewProjectText(create: create)
            NewProjectProperties().padding(.top, 18)
            NewProjectContents()
            NewProjectFooter(create: create, withAgent: { done(); Task { await ProjectTemplateUI.shared.handToAgent(app) } }).padding(.top, 18)
        }
        .padding(18)
        .frame(minWidth: 560)
        .background(Color.cPanelRaised)
        .onAppear {
            // Opened by a button without `open` (or a stale draft from another page): start fresh.
            if ui.team != teamId || ui.draft == NewProjectDraft() { ui.open(team: teamId, in: app.workspace) }
        }
    }

    private func create() {
        if ui.create(in: app) != nil { done() }
    }
}

/// Teams › New project, the template chip and the close button.
private struct NewProjectHeader: View {
    @Environment(AppModel.self) private var app
    let done: () -> Void

    var body: some View {
        let ws = app.workspace
        let draft = ProjectTemplateUI.shared.draft
        HStack(spacing: 6) {
            Chip {
                Glyph(name: "users", size: 12)
                Text(draft.teamIds.isEmpty ? "Workspace" : draft.teamIds.compactMap { ws.teams[$0]?.key }.joined(separator: ", "))
            }
            Glyph(name: "chevron-right", size: 11).foregroundStyle(Color.cText3)
            Text("New project").font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
            ProjectTemplatePicker()
            Spacer()
            Button(action: done) { Image(systemName: "xmark").font(.system(size: 12, weight: .medium)).foregroundStyle(Color.cText3) }
                .buttonStyle(.plain).keyboardShortcut(.cancelAction)
        }
    }
}

/// The name and description.
private struct NewProjectText: View {
    let create: () -> Void

    var body: some View {
        @Bindable var ui = ProjectTemplateUI.shared
        VStack(alignment: .leading, spacing: 0) {
            TextField("Project name", text: $ui.draft.name)
                .textFieldStyle(.plain).font(.inter(19, .semibold)).foregroundStyle(Color.cText)
                .padding(.top, 16)
                .onSubmit(create)
            MarkdownEditor(text: $ui.draft.summary, placeholder: "Describe the goal…", size: 14, onSubmit: create)
                .frame(minHeight: 50, maxHeight: 200, alignment: .top)
                .padding(.top, 10)
                .id(ui.draft.templateId ?? "blank")
        }
    }
}

/// Status, priority, lead, members, target date, teams and initiatives.
private struct NewProjectProperties: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        @Bindable var ui = ProjectTemplateUI.shared
        FlowLayout(spacing: 6) {
            ProjectStatusMenu(status: ui.draft.status) { ui.draft.status = $0 }
            ProjectPriorityMenu(priority: ui.draft.priority) { ui.draft.priority = $0 }
            PersonMenu(userId: ui.draft.leadId) { ui.draft.leadId = $0 }
            MultiPickMenu(title: "Members", glyph: "users", options: ws.sortedUsers.filter(\.active).map { ($0.id, $0.name) }, picked: $ui.draft.memberIds)
            FuzzyDateChip(placeholder: "Target date", day: ui.draft.targetDate, resolution: ui.draft.targetResolution) { d, r in
                ui.draft.targetDate = d.map { FuzzyDate.snap($0, r, end: true) }; ui.draft.targetResolution = r
            }
            NewProjectTeamsMenu()
            if !ws.initiatives.isEmpty {
                MultiPickMenu(title: "Initiatives", glyph: "target", options: ws.initiatives.values.sorted { $0.name < $1.name }.map { ($0.id, $0.name) }, picked: $ui.draft.initiativeIds)
            }
        }
    }
}

private struct NewProjectTeamsMenu: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = ProjectTemplateUI.shared
        Menu {
            ForEach(ws.sortedTeams) { t in
                Button { ui.draft.toggleTeam(t.id) } label: {
                    if ui.draft.teamIds.contains(t.id) { Label(t.name, systemImage: "checkmark") } else { Text(t.name) }
                }
            }
        } label: {
            Chip { Glyph(name: "users", size: 13); Text(ui.draft.teamIds.isEmpty ? "Teams" : ui.draft.teamIds.compactMap { ws.teams[$0]?.key }.joined(separator: ", ")) }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

/// What the picked template adds once the project exists.
private struct NewProjectContents: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        if let t = ProjectTemplateUI.shared.draft.templateId.flatMap({ app.workspace.projectTemplates[$0] }), !t.milestones.isEmpty || !t.issues.isEmpty {
            TemplateContents(template: t).padding(.top, 14)
        }
    }
}

private struct NewProjectFooter: View {
    let create: () -> Void
    /// "Create with agent": shape the project in the agent's composer (AgentChatTabs.swift, AI-59).
    var withAgent: () -> Void = {}

    var body: some View {
        let empty = ProjectTemplateUI.shared.draft.name.trimmingCharacters(in: .whitespaces).isEmpty
        HStack {
            #if os(macOS)
            BarButton(title: "Create with agent", action: withAgent)
                .help("Draft the brief and plan with Tangent before the project exists")
            #endif
            Spacer()
            BarButton(title: "Create project", prominent: true, action: create)
                .keyboardShortcut(.return, modifiers: .command)
                .disabled(empty)
                .opacity(empty ? 0.55 : 1)
        }
    }
}

/// The dialog's template chip: none, or a template usable for the project's teams.
struct ProjectTemplatePicker: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = ProjectTemplateUI.shared
        let current = ui.draft.templateId.flatMap { ws.projectTemplates[$0] }
        Menu {
            Button("No template") { ui.draft = ws.apply(nil, to: ui.draft) }
            Divider()
            let list = ws.projectTemplates(forTeams: ui.draft.pickedTeamIds)
            ForEach(list) { t in
                Button { ui.draft = ws.apply(t, to: ui.draft) } label: {
                    if t.id == current?.id { Label(label(t, ws), systemImage: "checkmark") } else { Text(label(t, ws)) }
                }
            }
            if list.isEmpty { Text("No project templates yet") }
        } label: {
            Chip { Glyph(name: "copy", size: 12); Text(current?.name ?? "Template") }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .accessibilityLabel("Project template")
    }

    private func label(_ t: ProjectTemplate, _ ws: Workspace) -> String {
        t.teamId.flatMap { ws.teams[$0]?.key }.map { "\(t.name) · \($0)" } ?? t.name
    }
}

/// What a template will add once the project exists: its milestones and issues, as lines of
/// text (one Text: the dialog stays a shallow view tree).
struct TemplateContents: View {
    @Environment(AppModel.self) private var app
    let template: ProjectTemplate

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Also created from “\(template.name)”").font(.inter(12, .medium)).foregroundStyle(Color.cText3)
            Text(lines.joined(separator: "\n")).font(.inter(12.5)).foregroundStyle(Color.cText2).lineSpacing(3)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 7))
    }

    private var lines: [String] {
        let ws = app.workspace
        var out: [String] = []
        if !template.milestones.isEmpty { out.append("◇ " + template.milestones.map(\.name).joined(separator: " → ")) }
        for i in template.issues {
            let it = i.templateId.flatMap { ws.templates[$0] }
            let subs = i.children.count + (it?.children.count ?? 0)
            var extra: [String] = []
            if let it { extra.append("from \(it.name)") }
            if subs > 0 { extra.append("\(subs) sub-issue\(subs == 1 ? "" : "s")") }
            if let ms = i.milestone { extra.append(ms) }
            out.append("○ " + (i.title.isEmpty ? (it?.name ?? "Issue") : i.title) + (extra.isEmpty ? "" : "  · " + extra.joined(separator: " · ")))
        }
        return out
    }
}

/// A chip that picks several of `options` (id, title).
struct MultiPickMenu: View {
    let title: String
    let glyph: String
    let options: [(String, String)]
    @Binding var picked: [String]

    var body: some View {
        Menu {
            ForEach(options, id: \.0) { id, name in
                Button {
                    if let i = picked.firstIndex(of: id) { picked.remove(at: i) } else { picked.append(id) }
                } label: {
                    if picked.contains(id) { Label(name, systemImage: "checkmark") } else { Text(name) }
                }
            }
        } label: {
            Chip {
                Glyph(name: glyph, size: 13)
                let names = options.filter { picked.contains($0.0) }.map(\.1)
                Text(names.isEmpty ? title : names.count > 2 ? "\(names.count) \(title.lowercased())" : names.joined(separator: ", ")).lineLimit(1)
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

// MARK: Command menu

extension CommandPalette {
    /// "New project", and "New project from template: …" per usable template.
    static func projectTemplateCommands(_ app: AppModel) -> [Item] {
        let ws = app.workspace
        func glyph(_ g: String) -> AnyView { AnyView(Glyph(name: g, size: 13).foregroundStyle(Color.cText2).frame(width: 16)) }
        let team = app.destination.teamId
        return ws.projectTemplates(forTeams: team.map { [$0] } ?? []).map { t in
            Item(id: "new-project-from-template-\(t.id)", title: "New project from template: \(t.name)", subtitle: t.teamId.flatMap { ws.teams[$0]?.key }, icon: glyph("box")) {
                let page = t.teamId ?? team
                app.go(.projects(page))
                ProjectTemplateUI.shared.open(team: page, template: t.id, in: ws)
                return true
            }
        }
    }
}

// MARK: Settings › Templates

/// What the project template editor holds.
struct ProjectTemplateForm: Identifiable, Hashable {
    var id: String?
    var name = ""
    var summary = ""
    var teamId: String?
    var project = ProjectPresets()
    var milestones: [TemplateMilestone] = []
    var issues: [TemplateIssue] = []

    init(teamId: String?) { self.teamId = teamId }

    init(_ t: ProjectTemplate) {
        id = t.id
        name = t.name
        summary = t.summary ?? ""
        teamId = t.teamId
        project = t.project
        milestones = t.milestones
        issues = t.issues
    }
}

/// What the page template editor holds.
struct DocumentTemplateForm: Identifiable, Hashable {
    var id: String?
    var name = ""
    var summary = ""
    var teamId: String?
    var title = ""
    var icon = ""
    var body = ""

    init(teamId: String?) { self.teamId = teamId }

    init(_ t: DocumentTemplate) {
        id = t.id
        name = t.name
        summary = t.summary ?? ""
        teamId = t.teamId
        title = t.title ?? ""
        icon = t.icon ?? ""
        body = t.body
    }
}

/// A section of Settings › Templates with a title and a "New" button.
private struct TemplateSection<Content: View>: View {
    /// Where `settingsScrollTarget` scrolls to.
    let anchor: String
    let title: String
    let detail: String
    let newTitle: String
    let onNew: () -> Void
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .firstTextBaseline) {
                Text(title).font(.inter(15, .semibold)).foregroundStyle(Color.cText)
                Spacer()
                BarButton(title: newTitle, glyph: "plus", action: onNew)
            }
            Text(detail).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, 4).fixedSize(horizontal: false, vertical: true)
            VStack(spacing: 0) { content }
                .background(Color.cPanelRaised, in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color.cBorder, lineWidth: 1))
                .padding(.top, 12)
        }
        .padding(.bottom, 32)
        .id(anchor)
    }
}

/// One template in a list: its name (renamed in place), scope, a summary, and its menu.
private struct TemplateRow: View {
    @Environment(AppModel.self) private var app
    let key: String
    let name: String
    let glyph: String
    let scope: String
    let detail: String
    let last: Bool
    let onEdit: () -> Void
    let onRename: (String) -> Void
    let onDuplicate: () -> Void
    @State private var draftName = ""
    @State private var hovering = false
    @FocusState private var focused: Bool

    var body: some View {
        let ui = ProjectTemplateUI.shared
        HStack(spacing: 12) {
            Glyph(name: glyph, size: 14).foregroundStyle(Color.cText2)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    if ui.renaming == key {
                        TextField("Template name", text: $draftName)
                            .textFieldStyle(.plain).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                            .focused($focused)
                            .onSubmit { onRename(draftName); ui.renaming = nil }
                            .onAppear { draftName = name; focused = true }
                            .onChange(of: focused) { _, now in if !now, ui.renaming == key { onRename(draftName); ui.renaming = nil } }
                            .frame(maxWidth: 260)
                    } else {
                        Text(name).font(.inter(13, .medium)).foregroundStyle(Color.cText)
                    }
                    Text(scope).font(.inter(11, .medium)).foregroundStyle(Color.cText2)
                        .padding(.horizontal, 6).frame(height: 18)
                        .background(Color.cHover, in: RoundedRectangle(cornerRadius: 4))
                }
                Text(detail).font(.inter(12)).foregroundStyle(Color.cText3).lineLimit(1)
            }
            Spacer(minLength: 12)
            Button("Edit", action: onEdit).buttonStyle(.plain).font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
                .opacity(hovering ? 1 : 0.6)
            Menu {
                Button("Edit", action: onEdit)
                Button("Rename") { ui.renaming = key }
                Button("Duplicate", action: onDuplicate)
                Divider()
                Button("Delete…", role: .destructive) { ui.deleting = key }
            } label: {
                Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3).frame(width: 24, height: 24)
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
            .accessibilityLabel("Template actions")
        }
        .padding(.horizontal, 14).frame(minHeight: 52)
        .background(hovering ? Color.cHover.opacity(0.5) : .clear)
        .onHover { hovering = $0 }
        .overlay(alignment: .bottom) { if !last { SettingsDivider() } }
    }
}

/// "Delete project template “…”?" with Delete and Cancel, for the section whose rows' keys
/// start with `kind`.
private struct TemplateDeleteAlert: ViewModifier {
    @Environment(AppModel.self) private var app
    let kind: String

    func body(content: Content) -> some View {
        let ui = ProjectTemplateUI.shared
        let prompt = ui.deleting?.hasPrefix(kind) == true ? ui.deletePrompt(in: app.workspace) : nil
        content.alert(prompt?.title ?? "", isPresented: Binding(get: { prompt != nil }, set: { if !$0 { ui.deleting = nil } })) {
            Button(prompt?.confirm ?? "Delete", role: .destructive) { ui.confirmDelete(in: app.workspace) }
            Button("Cancel", role: .cancel) { ui.deleting = nil }
        } message: {
            Text(prompt?.message ?? "")
        }
    }
}

/// Settings › Templates › Project templates.
struct ProjectTemplatesSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = ProjectTemplateUI.shared
        let list = ws.sortedProjectTemplates
        TemplateSection(anchor: "project-templates", title: "Project templates",
                        detail: "Start recurring projects with their description, status, lead, members, teams, initiatives, milestones and issues already in place. A team's templates are offered only for that team's projects.",
                        newTitle: "New project template") {
            ui.editingProject = ProjectTemplateForm(teamId: nil)
        } content: {
            if let form = ui.editingProject {
                ProjectTemplateEditor(form: form).id("\(form.id ?? "new")-\(ui.editorRevision)")
                    .padding(14)
                    .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
            }
            if list.isEmpty {
                Text("No project templates yet").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity, alignment: .leading).padding(14)
            }
            ForEach(Array(list.enumerated()), id: \.element.id) { i, t in
                let used = ws.projects.values.filter { ws.template(ofProject: $0.id)?.id == t.id }.count
                let parts = ["\(t.milestones.count) milestone\(t.milestones.count == 1 ? "" : "s")", "\(t.issueCount) issue\(t.issueCount == 1 ? "" : "s")",
                             used == 0 ? "Not used yet" : "\(used) project\(used == 1 ? "" : "s") made from it"]
                TemplateRow(key: "p/\(t.id)", name: t.name, glyph: "box", scope: t.teamId.flatMap { ws.teams[$0]?.name } ?? "Workspace",
                            detail: ([t.summary ?? ""].filter { !$0.isEmpty } + parts).joined(separator: " · "), last: i == list.count - 1,
                            onEdit: { ui.editingProject = ProjectTemplateForm(t) },
                            onRename: { ws.renameProjectTemplate(t.id, $0) },
                            onDuplicate: { ws.duplicateProjectTemplate(t.id) })
                    .disabled(TemplateLock.locked(ws, team: t.teamId))  // MEM-11
            }
        }
        .modifier(TemplateDeleteAlert(kind: "p/"))
    }
}

/// Settings › Templates › Page templates.
struct DocumentTemplatesSection: View {
    @Environment(AppModel.self) private var app

    var body: some View {
        let ws = app.workspace
        let ui = ProjectTemplateUI.shared
        let list = ws.sortedDocumentTemplates
        TemplateSection(anchor: "page-templates", title: "Page templates",
                        detail: "Offered on every new, empty page: a title, an icon and starter text. A team's templates are offered on that team's pages, its projects' and its issues'.",
                        newTitle: "New page template") {
            ui.editingDocument = DocumentTemplateForm(teamId: nil)
        } content: {
            if let form = ui.editingDocument {
                DocumentTemplateEditor(form: form).id("\(form.id ?? "new")-\(ui.editorRevision)")
                    .padding(14)
                    .overlay(alignment: .bottom) { Rectangle().fill(Color.cSeparator).frame(height: Tokens.hairline) }
            }
            if list.isEmpty {
                Text("No page templates yet").font(.inter(12.5)).foregroundStyle(Color.cText3).frame(maxWidth: .infinity, alignment: .leading).padding(14)
            }
            ForEach(Array(list.enumerated()), id: \.element.id) { i, t in
                TemplateRow(key: "d/\(t.id)", name: t.name, glyph: "file-text", scope: t.teamId.flatMap { ws.teams[$0]?.name } ?? "Workspace",
                            detail: [t.summary ?? "", t.title.map { "Title “\($0)”" } ?? ""].filter { !$0.isEmpty }.joined(separator: " · "), last: i == list.count - 1,
                            onEdit: { ui.editingDocument = DocumentTemplateForm(t) },
                            onRename: { ws.renameDocumentTemplate(t.id, $0) },
                            onDuplicate: { ws.duplicateDocumentTemplate(t.id) })
                    .disabled(TemplateLock.locked(ws, team: t.teamId))  // MEM-11
            }
        }
        .modifier(TemplateDeleteAlert(kind: "d/"))
    }
}

private func editorField(_ placeholder: String, _ text: Binding<String>, width: CGFloat? = nil) -> some View {
    TextField(placeholder, text: text)
        .textFieldStyle(.plain).font(.inter(13)).foregroundStyle(Color.cText)
        .padding(.horizontal, 9).frame(height: 30)
        .frame(width: width)
        .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
}

private func editorLabel(_ s: String) -> some View {
    Text(s).font(.inter(12, .medium)).foregroundStyle(Color.cText3)
}

private struct ScopeMenu: View {
    @Environment(AppModel.self) private var app
    @Binding var teamId: String?

    var body: some View {
        let ws = app.workspace
        Menu {
            Button("Workspace (every team)") { teamId = nil }
            Divider()
            ForEach(ws.sortedTeams) { t in Button(t.name) { teamId = t.id } }
        } label: {
            Chip { Glyph(name: "users", size: 13); Text(teamId.flatMap { ws.teams[$0]?.name } ?? "Workspace") }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

struct ProjectTemplateEditor: View {
    @Environment(AppModel.self) private var app
    @State var form: ProjectTemplateForm

    var body: some View {
        let ws = app.workspace
        VStack(alignment: .leading, spacing: 12) {
            Text(form.id == nil ? "New project template" : "Edit project template").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            HStack(spacing: 10) {
                editorField("Template name", $form.name, width: 240)
                ScopeMenu(teamId: $form.teamId)
            }
            editorField("Description (shown in the template list)", $form.summary)

            editorLabel("Project")
            editorField("Project name it starts with", Binding(get: { form.project.name ?? "" }, set: { form.project.name = $0 }))
            MarkdownEditor(text: Binding(get: { form.project.description ?? "" }, set: { form.project.description = $0 }), placeholder: "Project description", size: 13.5, name: "project-template-description")
                .frame(minHeight: 60, maxHeight: 160, alignment: .top).clipped()
                .padding(8)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            FlowLayout(spacing: 6) {
                ProjectStatusMenu(status: form.project.status ?? .backlog) { form.project.status = $0 }
                ProjectPriorityMenu(priority: form.project.priority.flatMap(Priority.init(rawValue:)) ?? .none) { form.project.priority = $0 == .none ? nil : $0.rawValue }
                PersonMenu(userId: form.project.leadId) { form.project.leadId = $0 }
                MultiPickMenu(title: "Members", glyph: "users", options: ws.sortedUsers.filter(\.active).map { ($0.id, $0.name) }, picked: $form.project.memberIds)
                MultiPickMenu(title: "Teams", glyph: "users", options: ws.sortedTeams.map { ($0.id, $0.name) }, picked: $form.project.teamIds)
                MultiPickMenu(title: "Initiatives", glyph: "target", options: ws.initiatives.values.sorted { $0.name < $1.name }.map { ($0.id, $0.name) }, picked: $form.project.initiativeIds)
            }

            editorLabel("Milestones")
            ForEach(form.milestones.indices, id: \.self) { i in
                HStack(spacing: 8) {
                    Glyph(name: "diamond", size: 12).foregroundStyle(Color.cText3)
                    editorField("Milestone name", $form.milestones[i].name, width: 220)
                    editorField("Description", $form.milestones[i].description)
                    removeButton { form.milestones.remove(at: i) }
                }
            }
            addButton("Add milestone") { form.milestones.append(TemplateMilestone(name: "")) }

            editorLabel("Issues")
            ForEach(form.issues.indices, id: \.self) { i in issueRow(i) }
            addButton("Add issue") { form.issues.append(TemplateIssue()) }

            HStack {
                Spacer()
                BarButton(title: "Cancel") { ProjectTemplateUI.shared.editingProject = nil }
                BarButton(title: form.id == nil ? "Create template" : "Save", prominent: true, action: save)
                    .disabled(form.name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
    }

    private func issueRow(_ i: Int) -> some View {
        let ws = app.workspace
        let issue = form.issues[i]
        let issueTemplates = ws.templates(for: form.teamId ?? form.project.teamIds.first).filter { !$0.isForm }
        return VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Glyph(name: "circle-dot-dashed", size: 12).foregroundStyle(Color.cText3)
                editorField(issue.templateId == nil ? "Issue title" : "Title (the issue template's when empty)", $form.issues[i].title)
                Menu {
                    Button("No issue template") { form.issues[i].templateId = nil }
                    Divider()
                    ForEach(issueTemplates) { t in Button(t.name) { form.issues[i].templateId = t.id } }
                } label: {
                    Chip { Glyph(name: "copy", size: 12); Text(issue.templateId.flatMap { ws.templates[$0]?.name } ?? "Issue template") }
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                Menu {
                    Button("No milestone") { form.issues[i].milestone = nil }
                    Divider()
                    ForEach(form.milestones.map(\.name).filter { !$0.isEmpty }, id: \.self) { n in Button(n) { form.issues[i].milestone = n } }
                } label: {
                    Chip { Glyph(name: "diamond", size: 12); Text(issue.milestone ?? "Milestone") }
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                Menu {
                    Button("Add sub-issue") { form.issues[i].children.append(TemplateChild(title: "")) }
                    Divider()
                    Button("Remove issue", role: .destructive) { form.issues.remove(at: i) }
                } label: {
                    Glyph(name: "ellipsis", size: 14).foregroundStyle(Color.cText3).frame(width: 24, height: 24)
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                .accessibilityLabel("Issue actions")
            }
            ForEach(issue.children.indices, id: \.self) { j in
                HStack(spacing: 8) {
                    Glyph(name: "corner-down-right", size: 12).foregroundStyle(Color.cText3)
                    editorField("Sub-issue title", $form.issues[i].children[j].title)
                    removeButton { form.issues[i].children.remove(at: j) }
                }
                .padding(.leading, 20)
            }
        }
    }

    private func removeButton(_ action: @escaping () -> Void) -> some View {
        Button(action: action) { Image(systemName: "xmark").font(.system(size: 10, weight: .medium)).foregroundStyle(Color.cText3) }
            .buttonStyle(.plain).accessibilityLabel("Remove")
    }

    private func addButton(_ title: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 5) { Glyph(name: "plus", size: 12); Text(title) }.font(.inter(12.5, .medium)).foregroundStyle(Color.cText2)
        }
        .buttonStyle(.plain)
    }

    private func save() {
        ProjectTemplateUI.shared.saveProject(form, in: app.workspace)
    }
}

struct DocumentTemplateEditor: View {
    @Environment(AppModel.self) private var app
    @State var form: DocumentTemplateForm

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(form.id == nil ? "New page template" : "Edit page template").font(.inter(15, .semibold)).foregroundStyle(Color.cText)
            HStack(spacing: 10) {
                editorField("Template name", $form.name, width: 240)
                ScopeMenu(teamId: $form.teamId)
            }
            editorField("Description (shown in the template list)", $form.summary)
            HStack(spacing: 10) {
                editorField("Icon", $form.icon, width: 60)
                editorField("Page title it starts with", $form.title)
            }
            MarkdownEditor(text: $form.body, placeholder: "Starter text for the page", size: 13.5, name: "document-template-body")
                .frame(minHeight: 90, maxHeight: 240, alignment: .top).clipped()
                .padding(8)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Color.cBorder, lineWidth: 1))
            HStack {
                Spacer()
                BarButton(title: "Cancel") { ProjectTemplateUI.shared.editingDocument = nil }
                BarButton(title: form.id == nil ? "Create template" : "Save", prominent: true) {
                    ProjectTemplateUI.shared.saveDocument(form, in: app.workspace)
                }
                .disabled(form.name.trimmingCharacters(in: .whitespaces).isEmpty)
            }
        }
    }
}

/// Default templates › a team's project template chip.
struct DefaultProjectTemplateMenu: View {
    @Environment(AppModel.self) private var app
    let team: Team

    var body: some View {
        let ws = app.workspace
        let current = ws.defaultProjectTemplate(team: team.id)
        Menu {
            Button("None") { ws.setDefaultProjectTemplate(team: team.id, nil) }
            Divider()
            ForEach(ws.projectTemplates(forTeams: [team.id])) { t in Button(t.name) { ws.setDefaultProjectTemplate(team: team.id, t.id) } }
        } label: {
            Chip {
                Text("Projects:").foregroundStyle(Color.cText3)
                Text(current?.name ?? "None")
            }
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
    }
}

// MARK: A new page

/// On a new, empty page: start it from one of the page templates offered here.
struct DocumentTemplateStrip: View {
    @Environment(AppModel.self) private var app
    let documentId: String
    let onApply: () -> Void

    var body: some View {
        let ws = app.workspace
        HStack(spacing: 6) {
            Text("Start from a template").font(.inter(12.5)).foregroundStyle(Color.cText3)
            ForEach(ws.documentTemplates(forDocument: documentId)) { t in
                Button {
                    ws.apply(documentTemplate: t.id, to: documentId)
                    onApply()
                } label: {
                    Chip {
                        if let icon = t.icon, !icon.isEmpty { Text(icon) } else { Glyph(name: "file-text", size: 12) }
                        Text(t.name)
                    }
                }
                .buttonStyle(.plain)
                .help(t.summary ?? t.name)
            }
        }
    }
}
