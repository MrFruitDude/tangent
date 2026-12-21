import SwiftUI
import TangentKit

// The composer's template menu, form fields, link notice and draft button, the template and
// source filter options, and the command-menu entries for templates and drafts. The rules
// live in `Composer+Templates.swift` (app) and `Workspace+Templates.swift` (kit).

// MARK: Template menu

/// The composer header's template chip: pick a template, or none; copy a link to this composer.
struct ComposerTemplateMenu: View {
    @Environment(AppModel.self) private var app
    let draft: NewIssueDraft

    var body: some View {
        let ws = app.workspace
        let usable = ws.templates(for: draft.teamId)
        let current = draft.extras.templateId.flatMap { ws.templates[$0] }
        Menu {
            if usable.isEmpty {
                Text("No templates for this team yet")
            }
            let team = usable.filter { $0.teamId != nil }
            let workspace = usable.filter { $0.teamId == nil }
            if !team.isEmpty {
                Section(ws.teams[draft.teamId]?.name ?? "Team") { ForEach(team) { item($0, current) } }
            }
            if !workspace.isEmpty {
                Section("Workspace") { ForEach(workspace) { item($0, current) } }
            }
            if current != nil {
                Divider()
                Button("No template") { app.applyComposerTemplate(nil) }
            }
            Divider()
            Button("Copy link to this new issue") { app.copyComposerLink() }
        } label: {
            HStack(spacing: 5) {
                Glyph(name: "copy", size: 12)
                Text(current?.name ?? "Template").lineLimit(1)
            }
            .font(.inter(12, .medium)).foregroundStyle(current == nil ? Color.cText3 : Color.cText2)
            .padding(.horizontal, 7).frame(height: 22)
            .background(current == nil ? Color.clear : Color.cHover, in: RoundedRectangle(cornerRadius: 5))
            .overlay(RoundedRectangle(cornerRadius: 5).strokeBorder(Color.cBorder, lineWidth: current == nil ? 1 : 0))
        }
        .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
        .help("Start from a template")
    }

    @ViewBuilder private func item(_ t: IssueTemplate, _ current: IssueTemplate?) -> some View {
        Button { app.applyComposerTemplate(t.id) } label: {
            if current?.id == t.id { Label(t.isForm ? "\(t.name) (form)" : t.name, systemImage: "checkmark") }
            else { Text(t.isForm ? "\(t.name) (form)" : t.name) }
        }
    }
}

// MARK: Link and placeholder notices

/// What a new-issue link could not fill in, and how many template prompts are still waiting.
struct ComposerNotices: View {
    @Environment(AppModel.self) private var app
    let draft: NewIssueDraft

    var body: some View {
        let prompts = Placeholders.prompts(in: draft.description).count + Placeholders.prompts(in: draft.title).count
        let unresolved = draft.extras.unresolved
        // TRI-14: who is on triage duty when the issue will land in triage.
        let duty = draft.stateId.flatMap { app.workspace.states[$0] }?.type == .triage ? app.workspace.triageDutyNotice(draft.teamId) : nil
        if !unresolved.isEmpty || (prompts > 0 && !app.composerIsForm) || duty != nil {
            VStack(alignment: .leading, spacing: 4) {
                if let duty { note("users", duty) }
                if !unresolved.isEmpty {
                    note("link", "The link's \(ComposerNotices.list(unresolved)) matched nothing here and \(unresolved.count == 1 ? "was" : "were") left out.")
                }
                if prompts > 0, !app.composerIsForm {
                    note("square-pen", prompts == 1 ? "1 prompt to fill in. Prompts you leave are removed when the issue is created."
                                                    : "\(prompts) prompts to fill in. Prompts you leave are removed when the issue is created.")
                }
            }
            .padding(.horizontal, 18).padding(.top, 10)
        }
    }

    private func note(_ glyph: String, _ text: String) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Glyph(name: glyph, size: 11).foregroundStyle(Color.cText3)
            Text(text).font(.inter(12)).foregroundStyle(Color.cText3).fixedSize(horizontal: false, vertical: true)
        }
    }

    static func list(_ keys: [String]) -> String {
        guard keys.count > 1 else { return keys.first ?? "" }
        return keys.dropLast().joined(separator: ", ") + " and " + keys.last!
    }
}

// MARK: Form templates

/// A form template's inputs, in place of the free title and description.
struct ComposerFormFields: View {
    @Environment(AppModel.self) private var app
    let draft: NewIssueDraft
    let template: IssueTemplate

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(template.name).font(.inter(19, .semibold)).foregroundStyle(Color.cText)
            if let s = template.summary, !s.isEmpty {
                Text(s).font(.inter(12.5)).foregroundStyle(Color.cText3).padding(.top, -10)
            }
            ForEach(template.form) { input in field(input) }
        }
        .padding(.horizontal, 18).padding(.top, 16)
    }

    private func values(_ id: String) -> [String] { app.newIssue?.extras.formValues[id] ?? [] }

    private func set(_ id: String, _ v: [String]) {
        app.newIssue?.extras.formValues[id] = v
        if let label = template.form.first(where: { $0.id == id })?.label, v.contains(where: { !$0.isEmpty }) {
            app.newIssue?.extras.missing.removeAll { $0 == label }
        }
    }

    private func text(_ id: String) -> Binding<String> {
        Binding(get: { values(id).first ?? "" }, set: { set(id, [$0]) })
    }

    @ViewBuilder private func field(_ input: FormInput) -> some View {
        let missing = draft.extras.missing.contains(input.label)
        if input.kind == .instructions {
            Text(input.label).font(.inter(13)).foregroundStyle(Color.cText2).fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 12).padding(.vertical, 10).frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.cHover, in: RoundedRectangle(cornerRadius: 8))
        } else {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 4) {
                    Text(input.label).font(.inter(12.5, .medium)).foregroundStyle(Color.cText)
                    if input.required { Text("Required").font(.inter(11.5)).foregroundStyle(missing ? Color.cText : Color.cText3) }
                    if missing {
                        Glyph(name: "octagon-x", size: 11).foregroundStyle(Color.cText2)
                        Text("Answer this to submit").font(.inter(11.5)).foregroundStyle(Color.cText2)
                    }
                }
                control(input)
                if let help = input.help, !help.isEmpty { Text(help).font(.inter(11.5)).foregroundStyle(Color.cText3) }
            }
        }
    }

    @ViewBuilder private func control(_ input: FormInput) -> some View {
        let box = { (v: AnyView) in
            v.padding(.horizontal, 9).padding(.vertical, 6).frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(draft.extras.missing.contains(input.label) ? Color.cBorderStrong : Color.cBorder, lineWidth: 1))
        }
        switch input.kind {
        case .text:
            box(AnyView(TextField("", text: text(input.id)).textFieldStyle(.plain).font(.inter(13.5))))
        case .textarea:
            box(AnyView(TextField("", text: text(input.id), axis: .vertical).lineLimit(3...8).textFieldStyle(.plain).font(.inter(13.5))))
        case .dropdown:
            Menu {
                ForEach(input.options, id: \.self) { o in Button(o) { set(input.id, [o]) } }
                if !values(input.id).isEmpty { Divider(); Button("Clear") { set(input.id, []) } }
            } label: {
                HStack {
                    Text(values(input.id).first ?? "Choose…").foregroundStyle(values(input.id).isEmpty ? Color.cText3 : Color.cText)
                    Spacer()
                    Glyph(name: "chevron-down", size: 11).foregroundStyle(Color.cText3)
                }
                .font(.inter(13)).contentShape(Rectangle())
            }
            .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
            .modifier(BoxStyle(missing: draft.extras.missing.contains(input.label)))
        case .checkboxes:
            VStack(alignment: .leading, spacing: 6) {
                ForEach(input.options, id: \.self) { o in
                    Toggle(o, isOn: Binding(get: { values(input.id).contains(o) }, set: { on in
                        var v = values(input.id).filter { $0 != o }
                        if on { v = input.options.filter { v.contains($0) || $0 == o } }
                        set(input.id, v)
                    }))
                    .font(.inter(13)).foregroundStyle(Color.cText)
                }
            }
            #if os(macOS)
            .toggleStyle(.checkbox)
            #endif
        case .date:
            HStack(spacing: 8) {
                DatePicker("", selection: Binding(get: { values(input.id).first.flatMap(Self.day.date(from:)) ?? Date() },
                                                  set: { set(input.id, [Self.day.string(from: $0)]) }), displayedComponents: .date)
                    .labelsHidden().fixedSize()
                if values(input.id).isEmpty { Text("Not set").font(.inter(12)).foregroundStyle(Color.cText3) }
                else { Button("Clear") { set(input.id, []) }.buttonStyle(.plain).font(.inter(12)).foregroundStyle(Color.cText3) }
            }
        case .upload:
            Text("Attach files once the issue is created").font(.inter(12.5)).foregroundStyle(Color.cText3)
        case .instructions:
            EmptyView()
        }
    }

    static let day: DateFormatter = {
        let f = DateFormatter()
        f.calendar = Calendar(identifier: .gregorian)
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyy-MM-dd"
        return f
    }()
}

private struct BoxStyle: ViewModifier {
    let missing: Bool
    func body(content: Content) -> some View {
        content.padding(.horizontal, 9).frame(height: 30)
            .background(Color.cPanel, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(missing ? Color.cBorderStrong : Color.cBorder, lineWidth: 1))
    }
}

// MARK: Footer

/// "Save draft": keeps the composer as a draft that follows me to my other devices.
struct ComposerDraftButton: View {
    @Environment(AppModel.self) private var app
    let draft: NewIssueDraft

    var body: some View {
        // The bar buttons' one style: disabled, ink 3 on the raised fill, never dimmed again
        // (the system's disabled dimming over ink 2 left it near-invisible).
        Button { app.saveComposerDraft() } label: {
            Text(draft.extras.draftId == nil ? "Save draft" : "Update draft").font(.inter(13, .medium))
                .padding(.horizontal, 2)
        }
        .buttonStyle(BarButtonStyle(height: 30))
        .keyboardShortcut("s", modifiers: .command)
        .disabled(!draft.fields.hasContent && draft.extras.draftId == nil)
        .help("Save as a draft (⌘S). Drafts sync to your devices and are kept for six months.")
    }
}

// MARK: Comment drafts

/// Keeps the issue's comment box as an unsent comment that follows me to my other devices:
/// it loads when the issue opens and saves a moment after typing stops.
struct CommentDraftSync: ViewModifier {
    @Environment(AppModel.self) private var app
    /// The issue the draft belongs to; nil (a thread on a project update) keeps no draft.
    let issueId: String?
    /// The thread a reply box answers; nil for the issue's own comment box.
    var parentId: String? = nil
    @Binding var comment: String
    /// The body last loaded from or saved to the draft. Only a change away from it is saved, so
    /// an empty box on a device still catching up never deletes the draft another device kept.
    @State private var synced = ""

    func body(content: Content) -> some View {
        let stored = issueId.flatMap { app.workspace.commentDraft(issueId: $0, parentId: parentId)?.body } ?? ""
        return content
            .task(id: (issueId ?? "") + (parentId ?? "")) {
                guard issueId != nil else { return }
                synced = stored
                if comment != stored { comment = stored }
            }
            // A draft that arrives (or changes) later fills the box, unless the box has edits of its own.
            .onChange(of: stored) { _, now in
                guard issueId != nil, comment == synced else { return }
                synced = now
                comment = now
            }
            .task(id: comment) {
                try? await Task.sleep(for: .milliseconds(700))
                guard !Task.isCancelled, let issueId, comment != synced else { return }
                synced = comment
                app.workspace.saveCommentDraft(issueId: issueId, parentId: parentId, body: comment)
            }
    }
}

// MARK: Filter options (ISS-50)

extension AppModel {
    func templateFilterOptions(_ field: FilterCondition.Field) -> [FilterOption] {
        let ws = workspace
        switch field {
        case .template:
            let list = filter.teamId.map { ws.templates(for: $0) } ?? ws.sortedTemplates
            return [FilterOption(value: nil, title: "No template", icon: .glyph("copy"))]
                + list.map { FilterOption(value: $0.id, title: $0.name, icon: .glyph("copy")) }
        case .origin:
            let glyphs: [IssueSource: String] = [.app: "square-pen", .link: "link", .form: "list", .api: "git-branch", .mcp: "git-branch",
                                                 .inbound: "inbox", .email: "inbox", .github: "git-pull-request"]
            return IssueSource.allCases.map { FilterOption(value: $0.rawValue, title: $0.title, icon: .glyph(glyphs[$0] ?? "inbox")) }
        default:
            return []
        }
    }
}

// MARK: Command menu

extension CommandPalette {
    /// Drafts, new issues from a template (the template shortcut), and new-issue links.
    static func composerCommands(_ app: AppModel) -> [Item] {
        let ws = app.workspace
        func glyph(_ g: String) -> AnyView { AnyView(Glyph(name: g, size: 13).foregroundStyle(Color.cText2).frame(width: 16)) }
        var items: [Item] = [
            Item(id: "go-drafts", title: "Go to Drafts", subtitle: ws.myDrafts.isEmpty ? nil : "\(ws.myDrafts.count)", icon: glyph("square-pen")) { app.go(.drafts); return true },
        ]
        let team = ws.composerTeam(preferring: [app.filter.teamId, app.destination.teamId])
        for t in ws.templates(for: team) {
            items.append(Item(id: "new-from-template-\(t.id)", title: "New issue from template: \(t.name)", subtitle: t.teamId.flatMap { ws.teams[$0]?.key }, icon: glyph("copy")) {
                app.startNewIssue(teamId: t.teamId ?? team, resume: false)
                app.applyComposerTemplate(t.id)
                return true
            })
        }
        if app.targetIssueIds.count == 1 {
            let id = app.targetIssueIds[0]
            items.append(Item(id: "copy-new-issue-link", title: "Copy link to a new issue like this", icon: glyph("link")) { app.copyNewIssueLink(like: id); return true })
        }
        return items
    }
}
